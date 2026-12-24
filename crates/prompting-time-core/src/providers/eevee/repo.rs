//! A cloud task on a repo: its sandbox starts from the repo's dependency store, which eevee keeps
//! (`eevee_env::shared::Stores`), with the task's branch checked out at `/workspace/head`, where
//! the store's dependencies are, and the CLI started there.
//!
//! - The instance keeps a blob-less clone of each repo under `Repos::clones`, fetched from eevee's
//!   `[stores] remote` with `GH_TOKEN`, which git's credential helper reads from the instance's
//!   environment; the token never goes on a command line or into a file.
//! - A repo with no environment file gets one proposed (`eevee_env::starter`, from the lockfiles on
//!   its default branch, naming the image [`ProposalImages`] gives its owner, else the instance's
//!   own), which the task shows Matt, and its session waits: nothing runs from the file, whose
//!   setup gets the repo's setup secrets, until he approves it ([`Repos::answer`]), which writes it
//!   where eevee reads it. The tasks on the repo meanwhile share the one proposal, which the
//!   instance's store keeps until he answers it, so a restart shows the same file and the answer
//!   naming its hash still takes. Then the repo's first store is built, as `eevee-env store build`
//!   does, one build per repo at a time, and the session starts from it. Cancelling writes nothing
//!   and fails the waiting turns. A file the Mac syncs ([`Repos::sync`]) answers the proposal too.
//! - A hit (`Stores::find`) starts the sandbox from the store's snapshot. A near miss is topped
//!   up first (`Stores::prepare`): a setup environment from the store installs what the task's
//!   branch changed, minutes meanwhile, which the task's status says, and the session starts
//!   from its snapshot, which Prompting Time keeps for the task. A repo whose file names a store
//!   but has none yet, as after an approval, a synced file, or a restart, gets its first store
//!   from the task that finds it so, as above; after one that failed, eevee-env holds off the
//!   tasks on the same file for as long as the store sync waits to build again. A miss fails the
//!   turn; the next `eevee-env store sync` builds the store.
//! - A store stays held (`Stores::hold`) and reported in use (`Stores::report`), and a topped-up
//!   snapshot reported as kept and in use, while a task not archived uses it, an idle-paused one
//!   included: eevee resumes a paused session from the same snapshot. Archiving a task lets go
//!   of its store and deletes its topped-up snapshot ([`Repos::release`]), and with them those
//!   eviction asked for that no task uses; the store sync reports again before each run, so the
//!   report doesn't lapse; and a restart, which ends the holds, holds again the stores the tasks
//!   not archived used, and reports their snapshots again, as their carry folders record
//!   ([`Repos::hold_again`]).
//! - eevee places the session on the store (`eevee_env::from_store::session_from`): the store
//!   checkout's pack, kept in `<sessions>/<session>.store-pack/`, is put in each sandbox the
//!   session opens, idle resumes included, and a before command, as root, checks the commit the
//!   task started from out over the store. The session's carry folder (`<sessions>/<session>/`)
//!   is put at `/workspace/.prompting-time`, with the task's work from the last save, which a
//!   second before command puts on top; an after command, as the agent's user at each save,
//!   bundles the branch's
//!   commits and the uncommitted files since that commit (`refs/prompting-time/wip`, whose
//!   message names the branch) into the output eevee brings back into the carry folder. So a
//!   pause, which deletes the sandbox, keeps the task's commits and edits.
//! - The sandbox gets `GH_TOKEN` by name ([`PUSH_SECRET`]), the Forge secret "sign in to github"
//!   saved, which the provider resolves, so the instance's own value never reaches it; its hosts
//!   add `github.com` and `api.github.com` ([`PUSH_HOSTS`]), so `gh` can open a pull request too.
//!   The checkout's `origin` is the repo on GitHub with the same credential
//!   helper, which reads the variable of the git that asks, so the agent's `git push origin
//!   <branch>` signs in with the token in no file or command line. The bundle stays: a pause
//!   still keeps the commits the agent didn't push.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eevee::spec::Mount;
use eevee_env::from_store::{self, FromStore, Report, SessionPlacement, TopUp, Topped};
use eevee_env::runner::{Hooks, Labels, PUT_PART, Role, Runner};
use eevee_env::shared::{self, Environment, Stores};
use eevee_env::starter;
use eevee_env::stores::{CLONE_LIMIT, Git, Kept, Lookup, PACK_MOST, ROOT, Target};
use eevee_env::{Format, Minted};
use eevee_sandbox::client::Provider;
use eevee_sandbox::error::Error as SandboxError;
use eevee_sandbox::types::{EnvironmentId, SnapshotId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::domain::{ConversationId, RemoteRepo};
use crate::store::{Store, StoredProposal};

mod sync;
pub use sync::{FileCopy, KeyChange, MacSecret, Synced};

/// The product name eevee's stores know Prompting Time's use by.
const PRODUCT: &str = "prompting-time";
/// How long a near miss's top-up may take, as long as a store's build, and how much longer its
/// setup environment may live, to be torn down.
const TOP_UP_LIMIT: Duration = shared::BUILD_LIMIT;
const TOP_UP_MARGIN: Duration = Duration::from_secs(10 * 60);
/// Where the store's checkout, the task's folder, is in the sandbox.
pub const TASK_FOLDER: &str = "/workspace/head";
/// Where the carry folder is put in the sandbox.
const CARRY_AT: &str = "/workspace/.prompting-time";
/// The output the after command writes, which eevee brings back into the carry folder.
const BUNDLE_OUTPUT: &str = "/workspace/.prompting-time-out/task.bundle";
/// The Forge secret a task's sandbox gets by name, which the credential helper reads to push.
pub(super) const PUSH_SECRET: &str = "GH_TOKEN";
/// The hosts git reaches over HTTPS to fetch and push, and `gh` reaches to open a pull request
/// (Matt, 2026-12-22); `gh` takes `GH_TOKEN` from the environment.
pub(super) const PUSH_HOSTS: [&str; 2] = ["github.com", "api.github.com"];
/// git's credential helper that answers with `GH_TOKEN` from the environment of the git that
/// asks, when set; the instance's clones and eevee's stores' sync fetch with it, and a task's
/// sandbox pushes with it.
pub const CREDENTIAL_HELPER: &str = "!f() { test \"$1\" = get && test -n \"$GH_TOKEN\" && echo username=x-access-token && echo \"password=$GH_TOKEN\"; }; f";

/// Bundles the task's commits since it started and its uncommitted files, as the agent's user in
/// the task's folder at each save, into [`BUNDLE_OUTPUT`].
const AFTER: &str = r#"set -e
out=../.prompting-time-out
mkdir -p "$out"
index=$(mktemp)
trap 'rm -f "$index"' EXIT
cp .git/index "$index"
GIT_INDEX_FILE=$index git add -A
tree=$(GIT_INDEX_FILE=$index git write-tree)
wip=$(git -c user.name='Prompting Time' -c user.email=prompting-time@localhost commit-tree "$tree" -p HEAD -m "$(git symbolic-ref -q --short HEAD || true)")
git update-ref refs/prompting-time/wip "$wip"
git bundle create -q "$out/task.bundle" refs/prompting-time/wip ^refs/prompting-time/start"#;

/// Puts the task's saved work back over the checkout, as root in the task's folder: its branch at
/// its last commit, and its uncommitted files; or, the first time, the branch at the start. A step
/// that fails fails it, keeping the bundle, rather than start the task without its work. The
/// bundle's objects are checked as they arrive, as the Mac's are.
const RESTORE: &str = r#"set -e
git update-ref refs/prompting-time/start "$1"
git remote set-url origin "$3" 2>/dev/null || git remote add origin "$3"
git config credential.helper "$4"
if [ -s ../.prompting-time/task.bundle ]; then
  git -c fetch.fsckObjects=true fetch -q ../.prompting-time/task.bundle +refs/prompting-time/wip:refs/prompting-time/wip
  branch=$(git log -1 --format=%s refs/prompting-time/wip)
  if [ -n "$branch" ]; then
    git checkout -q -f -B "$branch" 'refs/prompting-time/wip^1'
  else
    git checkout -q -f --detach 'refs/prompting-time/wip^1'
  fi
  git restore --source=refs/prompting-time/wip --worktree -- :/
else
  git checkout -q -B "$2"
fi
rm -rf ../.prompting-time"#;

/// The cloud instance's dependency stores, and its clones of the repos they're built from.
#[derive(Clone)]
pub struct Repos {
    pub stores: Stores,
    /// Where the instance keeps its clone of each repo.
    pub clones: PathBuf,
    /// The snapshot each session starts from, by its carry folder; clones share it.
    uses: Arc<Mutex<HashMap<PathBuf, Use>>>,
    /// The tasks whose session waits while a near miss's dependencies are topped up.
    preparing: Arc<Mutex<HashSet<ConversationId>>>,
    /// The store a task's status is read from, told when it changes (`Repos::tell`).
    told: Arc<OnceLock<Store>>,
    /// The environment files proposed for repos with none, and the condition their answers wake
    /// the waiting sessions with.
    proposals: Arc<(Mutex<Proposals>, Condvar)>,
    /// Taken by an answer, by a sync while it writes a file, and by a proposal while it reads or
    /// keeps the file in the store and shares it with its task, so an answer never misses a task
    /// about to wait on the file.
    answering: Arc<tokio::sync::Mutex<()>>,
    /// Builds a repo's first store when its file names one and it has none; None leaves it to
    /// the next sync.
    build: Option<Builder>,
    /// The first build of each repo whose first store a task built, so the tasks on one repo
    /// build its store once, those started meanwhile included, while other repos' build
    /// meanwhile.
    first_builds: Arc<Mutex<HashMap<String, FirstBuild>>>,
    /// The images proposed files name, and the file the Mac's last sync kept them in.
    images: Arc<Mutex<ProposalImages>>,
    images_file: PathBuf,
    /// The variables of this process its git doesn't get, nor the credential helper and hooks
    /// git runs ([`Repos::git`]).
    git_without: &'static [&'static str],
}

/// The images files proposed for repos name, as the Mac's config.json says (`cloud.defaultImage`
/// and `cloud.imagesByOwner`) and its environment sync sends: an owner's image, else the default,
/// else the instance's own.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalImages {
    #[serde(default)]
    pub default_image: Option<String>,
    #[serde(default)]
    pub images_by_owner: BTreeMap<String, String>,
}

impl ProposalImages {
    /// The image a file proposed for `repo` names: its owner's, else the default, else `own`.
    pub fn for_repo<'a>(&'a self, repo: &str, own: &'a str) -> &'a str {
        let owner = repo.split_once('/').map_or(repo, |(owner, _)| owner);
        (self.images_by_owner.get(owner))
            .or(self.default_image.as_ref())
            .map_or(own, String::as_str)
    }
}

/// The snapshot a task's session starts from.
struct Use {
    conversation: ConversationId,
    start: Start,
}

/// A store, which Prompting Time holds while a task uses it, or a snapshot topped up from one
/// for the task, which Prompting Time keeps until the task is archived.
#[derive(Clone)]
enum Start {
    Store(String),
    Topped(Kept),
}

/// A topped-up snapshot as the carry folder records it (`topped.json`): what eevee is told
/// Prompting Time keeps, and the before commands of a session placed on it again.
#[derive(Deserialize, Serialize)]
struct ToppedRecord {
    provider: String,
    snapshot: String,
    bytes: Option<u64>,
    before: Vec<String>,
}

/// Why a task's sandbox can't start on its repo.
pub(super) enum Refusal {
    /// eevee's config names no provider for stores (`[stores] build`).
    NoStores,
    /// The repo has no environment file.
    NoEnvironment,
    /// Its clone, or the branch, couldn't be read.
    Unreadable(String),
    /// No store fits the task, and why.
    NoStore(String),
    /// Topping up a near miss's dependencies failed, and why.
    TopUpFailed(String),
    /// The repo has no environment file, and its default branch no lockfile to propose one from.
    NoLockfile,
    /// Matt cancelled the environment file proposed for the repo.
    Cancelled,
    /// The task's start was given up while it waited on Matt's answer or its repo's first build.
    GivenUp,
    /// The repo's first store's build failed, and why.
    BuildFailed(String),
    /// eevee-env held off the repo's first store's build after a recent failure, in its words.
    HeldOff(String),
    /// eevee can't read the index of stores, and why.
    NoIndex(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NoStores => f.write_str("eevee's config names no provider for stores"),
            Refusal::NoEnvironment => f.write_str("it has no environment file"),
            Refusal::Unreadable(why) => f.write_str(why),
            Refusal::NoStore(why) => write!(f, "no store fits: {why}"),
            Refusal::TopUpFailed(why) => write!(f, "topping up its store failed: {why}"),
            Refusal::NoLockfile => {
                f.write_str("it has no environment file, nor a lockfile to propose one from")
            }
            Refusal::Cancelled => f.write_str("its proposed environment file was cancelled"),
            Refusal::GivenUp => f.write_str("the start was given up"),
            Refusal::BuildFailed(why) => write!(f, "building its first store failed: {why}"),
            Refusal::HeldOff(why) => f.write_str(why),
            Refusal::NoIndex(why) => write!(f, "eevee can't read the index of stores: {why}"),
        }
    }
}

impl Refusal {
    /// The code a chat shows (`SANDBOX_CODES`), after the CLI's name.
    pub(super) fn code(&self) -> &'static str {
        match self {
            Refusal::NoStores => "sandbox-no-stores",
            Refusal::NoEnvironment => "sandbox-no-environment",
            Refusal::Unreadable(_) => "sandbox-repo-unreadable",
            Refusal::NoStore(_) => "sandbox-no-store",
            Refusal::TopUpFailed(_) => "sandbox-top-up-failed",
            Refusal::NoLockfile => "sandbox-no-lockfile",
            Refusal::Cancelled => "sandbox-environment-cancelled",
            Refusal::GivenUp => "session-start-stopped",
            Refusal::BuildFailed(_) => "sandbox-build-failed",
            Refusal::HeldOff(_) => "sandbox-build-held-off",
            Refusal::NoIndex(_) => "sandbox-no-index",
        }
    }
}

/// A repo's proposed environment file, as the tasks waiting on it show it: its text, and the
/// hash an answer names, so only the file Matt saw is written.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnvironmentProposal {
    pub repository: String,
    pub text: String,
    pub sha256: String,
    /// The image the file names, which must hold the agent CLIs and git.
    pub image: String,
}

/// Builds a repo's store now, waiting for it, as `eevee-env store build <repo>` does, until the
/// flag says every task waiting on it stopped, which stops it.
pub type Builder = Arc<dyn Fn(&str, &AtomicBool) -> Result<(), NotBuilt> + Send + Sync>;

/// Why a [`Builder`] built no store, as `eevee-env store build`'s exit code says.
#[derive(Clone, Debug)]
pub enum NotBuilt {
    /// The repo's last build, from the same environment file, failed recently, so eevee-env built
    /// nothing; in its words, which say when it builds again and how to build now.
    HeldOff(String),
    /// A signal stopped it, as once no task waits on it; it holds no build off.
    Stopped,
    /// It failed, and why.
    Failed(String),
}

impl From<String> for NotBuilt {
    fn from(why: String) -> NotBuilt {
        NotBuilt::Failed(why)
    }
}

impl From<NotBuilt> for Refusal {
    fn from(not_built: NotBuilt) -> Refusal {
        match not_built {
            NotBuilt::HeldOff(why) => Refusal::HeldOff(why),
            NotBuilt::Stopped => Refusal::GivenUp,
            NotBuilt::Failed(why) => Refusal::BuildFailed(why),
        }
    }
}

/// A repo's first build that runs, and the condition its end wakes its tasks with.
type FirstBuild = Arc<(Mutex<Option<Running>>, Condvar)>;

/// A build that runs, or ended and is not yet read by each task that waited on it.
struct Running {
    waiting: usize,
    /// Set once no task waits on it, which stops it.
    stop: Arc<AtomicBool>,
    built: Option<Result<(), NotBuilt>>,
}

/// Runs `build` of `repo`, `one`'s build that runs, until `stop` says, and leaves what it did to
/// the tasks waiting on it.
fn run_build(one: &FirstBuild, build: &Builder, repo: &str, stop: &AtomicBool) {
    let built = catch_unwind(AssertUnwindSafe(|| build(repo, stop)))
        .unwrap_or_else(|_| Err(NotBuilt::Failed("the build panicked".into())));
    let (lock, ended) = &**one;
    let mut running = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let one = running.as_mut().expect("it runs");
    match one.waiting {
        0 => *running = None,
        _ => one.built = Some(built),
    }
    ended.notify_all();
}

/// The environment files proposed and not answered yet, by repo.
#[derive(Default)]
struct Proposals {
    pending: HashMap<String, Pending>,
    /// The number the next proposal gets, so a task waiting on one that was answered tells it
    /// from a new one of the same repo.
    next: u64,
}

/// A proposed environment file, and the tasks whose sessions wait on Matt's answer.
struct Pending {
    number: u64,
    text: String,
    image: String,
    sha256: String,
    waiting: HashSet<ConversationId>,
}

/// What a task's sandbox on a repo starts with.
pub(super) struct Placed {
    pub snapshot: String,
    pub mounts: Vec<Mount>,
    pub outputs: Vec<PathBuf>,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

/// One clone, fetch, or lookup at a time, so two tasks on one repo don't make its clone at once.
/// Each takes seconds; key it by repo if tasks wait on each other.
static GIT: Mutex<()> = Mutex::new(());
/// How often a session waiting on Matt's answer checks whether its start was given up.
const ANSWER_POLL: Duration = Duration::from_millis(250);

impl Repos {
    /// The repos of `stores`, cloned under `clones`, with the images proposed files name
    /// kept in `<data>/proposal-images.json`; `build` builds a repo's first store when a task
    /// finds its environment file names one and it has none. Its git runs without the variables
    /// `git_without` names, such as the server's secrets.
    pub fn new(
        stores: Stores,
        data: &Path,
        clones: PathBuf,
        build: Option<Builder>,
        git_without: &'static [&'static str],
    ) -> Repos {
        let images_file = data.join("proposal-images.json");
        let images = match fs::read(&images_file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                eprintln!("prompting-time: {}: {error}", images_file.display());
                ProposalImages::default()
            }),
            Err(_) => ProposalImages::default(),
        };
        Repos {
            stores,
            clones,
            uses: Arc::default(),
            preparing: Arc::default(),
            told: Arc::default(),
            proposals: Arc::default(),
            answering: Arc::default(),
            build,
            first_builds: Arc::default(),
            images: Arc::new(Mutex::new(images)),
            images_file,
            git_without,
        }
    }

    /// The environment file proposed for `conversation`'s repo, while its session waits on it.
    pub fn proposal(&self, conversation: ConversationId) -> Option<EnvironmentProposal> {
        let proposals = self.proposals.0.lock().unwrap();
        let (repository, pending) = (proposals.pending.iter())
            .find(|(_, pending)| pending.waiting.contains(&conversation))?;
        Some(EnvironmentProposal {
            repository: repository.clone(),
            text: pending.text.clone(),
            sha256: pending.sha256.clone(),
            image: pending.image.clone(),
        })
    }

    /// Matt's answer to the environment file proposed for `repository`, whose hash is `sha256`:
    /// approved, it's written where eevee reads it, never over another file there; either way the
    /// sessions waiting on it go on and the store forgets it ([`Repos::settle`]). Refused when no
    /// such proposal waits, as when it was answered already or a new one replaced it.
    pub async fn answer(
        &self,
        repository: &str,
        sha256: &str,
        approve: bool,
    ) -> Result<(), String> {
        let store = self.told.get().ok_or("The instance's store isn't open.")?;
        let repository = &self.named(repository);
        let _answering = self.answering.lock().await;
        let kept = (store.environment_proposal(repository).await).map_err(|e| e.to_string())?;
        let Some(kept) = kept.filter(|kept| kept.sha256 == sha256) else {
            return Err(format!(
                "No environment file proposed for {repository} waits on an answer: it was answered, or another was proposed since."
            ));
        };
        if approve {
            write_new(&self.stores.environment_path(repository)?, &kept.text)?;
        }
        self.settle(store, repository, sha256).await
    }

    /// Answers `repository`'s proposal whose hash is `sha256`, under `answering`, once its file
    /// is written or Matt cancelled it: the sessions waiting on it go on, then the store forgets
    /// it, which an answer naming it again does when that fails.
    async fn settle(&self, store: &Store, repository: &str, sha256: &str) -> Result<(), String> {
        let (lock, answered) = &*self.proposals;
        let pending = lock.lock().unwrap().pending.remove(repository);
        answered.notify_all();
        for conversation in pending.into_iter().flat_map(|pending| pending.waiting) {
            self.changed(conversation);
        }
        (store.forget_environment_proposal(repository, sha256).await).map_err(|e| e.to_string())
    }

    /// `repo` as the instance names it, as GitHub's names ignore case and the instance's disk
    /// doesn't: as its environment file's path does, else as a proposal waiting for it does.
    fn named(&self, repo: &str) -> String {
        let pending = || {
            let proposals = self.proposals.0.lock().unwrap();
            (proposals.pending.keys())
                .find(|name| name.eq_ignore_ascii_case(repo))
                .cloned()
        };
        (self.stores.repos().into_iter())
            .filter(|name| name.eq_ignore_ascii_case(repo))
            .max_by_key(|name| name == repo)
            .or_else(pending)
            .unwrap_or_else(|| repo.to_owned())
    }

    /// Tells `store` of each change to a task's status here, so the app and Slack read it again.
    pub(crate) fn tell(&self, store: Store) {
        let _ = self.told.set(store);
    }

    /// Whether `conversation`'s session waits while its dependencies are topped up.
    pub fn preparing(&self, conversation: ConversationId) -> bool {
        self.preparing.lock().unwrap().contains(&conversation)
    }

    /// Places a session of `remote`'s task, `conversation`, whose carry folder is `carry`, on
    /// `provider`: the snapshot it starts from, and what puts the task's branch, and its work
    /// since, over the store's checkout. A hit starts from the store; a near miss from a snapshot
    /// of it topped up for the task, which takes minutes and stops when `stopped` says. The
    /// commit the task started from, and the store or the topped-up snapshot, are kept in the
    /// carry folder, so a session opened again, as after the instance restarted, goes on from the
    /// same commit, and from the same topped-up snapshot. Blocks on git and the top-up.
    pub(super) fn place(
        &self,
        remote: &RemoteRepo,
        carry: &Path,
        conversation: ConversationId,
        provider: &Arc<Provider>,
        image: &str,
        stopped: &Arc<AtomicBool>,
    ) -> Result<Placed, Refusal> {
        let repo = &self.named(&remote.repository);
        let named = (self.stores.provider().ok().flatten()).ok_or(Refusal::NoStores)?;
        let url = self.url(repo)?;
        let environment = match self.environment(repo) {
            Some(environment) => environment,
            None => {
                let image = self.images.lock().unwrap().for_repo(repo, image).to_owned();
                self.propose(repo, &url, &image, conversation, stopped)?;
                self.environment(repo).ok_or(Refusal::NoEnvironment)?
            }
        };
        let recorded = |name: &str| fs::read_to_string(carry.join(name)).ok();
        let topped: Option<ToppedRecord> =
            recorded("topped.json").and_then(|text| serde_json::from_str(&text).ok());
        // A task that resumes from its own topped-up snapshot needs no store.
        if topped.is_none() && environment.file.store.is_some() {
            self.first_build(repo, conversation, stopped)?;
        }
        let git_lock = GIT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let git = self.clone(repo, &url).map_err(Refusal::Unreadable)?;
        let (head, branch) = match (recorded("head"), recorded("branch")) {
            (Some(head), Some(branch)) => {
                // A task moved from the Mac starts from a commit of origin's the clone may lack.
                let commit = format!("{head}^{{commit}}");
                if git.run(&["cat-file", "-e", &commit], None).is_err() {
                    let fetch = ["fetch", "--quiet", "--filter=blob:none", "origin", &head];
                    git.run(&fetch, None).map_err(Refusal::Unreadable)?;
                    git.run(&["cat-file", "-e", &commit], None)
                        .map_err(Refusal::Unreadable)?;
                }
                (head, branch)
            }
            _ => resolve(&git, remote.git_ref.as_deref()).map_err(Refusal::Unreadable)?,
        };
        let (start, placement) = match topped {
            Some(ToppedRecord {
                provider,
                snapshot,
                bytes,
                before,
            }) => {
                let kept = Kept {
                    provider,
                    snapshot: snapshot.clone(),
                    bytes,
                    used: now(),
                    in_use: true,
                    counts: true,
                };
                let placement = SessionPlacement {
                    snapshot,
                    mounts: Vec::new(),
                    before,
                };
                (Start::Topped(kept), placement)
            }
            None => {
                let default = git.default_head().map_err(Refusal::Unreadable)?;
                let base = git
                    .run(&["merge-base", &head, &default], None)
                    .map(|base| String::from_utf8_lossy(&base).trim().to_owned())
                    .unwrap_or_else(|_| head.clone());
                let target = Target {
                    provider: &named.name,
                    repo,
                    file: &environment.file,
                };
                let found = self
                    .stores
                    .find(PRODUCT, target, &git, &head, &base, PACK_MOST);
                drop(git_lock);
                let (store, pack, near) = match found {
                    Some(Lookup::Hit(store, pack)) => (store, pack, false),
                    Some(Lookup::Near(store, pack, why)) => {
                        eprintln!(
                            "prompting-time: {repo}: store near miss ({why}), so it's topped up"
                        );
                        (store, pack, true)
                    }
                    Some(Lookup::Miss(why)) => return Err(Refusal::NoStore(why)),
                    None => {
                        return Err(Refusal::NoStore(
                            "its environment file names no store".into(),
                        ));
                    }
                };
                let from = FromStore {
                    store: &store,
                    pack,
                    head: &head,
                    second: None,
                };
                if near {
                    let runner = Runner::new(
                        Arc::clone(provider),
                        named.name.clone(),
                        environment.file.clone(),
                        ROOT,
                        Arc::new(TopUpHooks {
                            repo: repo.clone(),
                            stopped: Arc::clone(stopped),
                        }),
                    );
                    let topped = self.top_up(&runner, conversation, from, &base, &git)?;
                    let kept = topped.kept(now(), true);
                    (Start::Topped(kept), topped.session())
                } else {
                    let file_name = carry.file_name().unwrap_or_default().to_string_lossy();
                    let folder = carry.with_file_name(format!("{file_name}.store-pack"));
                    let placement = from_store::session_from(from, &folder, PUT_PART)
                        .map_err(Refusal::NoStore)?;
                    (Start::Store(store.snapshot.clone()), placement)
                }
            }
        };
        let written = (|| {
            fs::create_dir_all(carry)?;
            fs::write(carry.join("head"), &head)?;
            fs::write(carry.join("branch"), &branch)?;
            match &start {
                Start::Store(snapshot) => fs::write(carry.join("store"), snapshot)?,
                Start::Topped(kept) => {
                    let record = ToppedRecord {
                        provider: kept.provider.clone(),
                        snapshot: kept.snapshot.clone(),
                        bytes: kept.bytes,
                        before: placement.before.clone(),
                    };
                    let _ = fs::remove_file(carry.join("store"));
                    let record = serde_json::to_vec(&record).expect("a record encodes");
                    fs::write(carry.join("topped.json"), record)?;
                }
            }
            fs::write(carry.join("conversation"), conversation.to_string())
        })();
        written.map_err(|error| {
            Refusal::Unreadable(format!("can't keep the task's start: {error}"))
        })?;
        self.hold(carry.to_owned(), conversation, start);
        let restore = shell_words(&[
            "sh".into(),
            "-c".into(),
            RESTORE.into(),
            "sh".into(),
            head,
            branch,
            url,
            CREDENTIAL_HELPER.into(),
        ]);
        // As root, in the task's folder, after the store's checkout.
        let restore = format!(
            "set -e\nexport GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=safe.directory GIT_CONFIG_VALUE_0='*'\n{restore}"
        );
        let mounts = placement.mounts.into_iter().map(|mount| Mount {
            local: mount.local,
            at: mount.at,
            read_only: false,
        });
        let carried = Mount {
            local: carry.to_owned(),
            at: CARRY_AT.into(),
            read_only: false,
        };
        Ok(Placed {
            snapshot: placement.snapshot,
            mounts: mounts.chain([carried]).collect(),
            outputs: vec![BUNDLE_OUTPUT.into()],
            before: placement.before.into_iter().chain([restore]).collect(),
            after: vec![AFTER.to_owned()],
        })
    }

    /// `repo`'s environment file, when it has one eevee reads.
    fn environment(&self, repo: &str) -> Option<Environment> {
        self.stores
            .environment(repo, &Format::default())
            .ok()
            .flatten()
    }

    /// Proposes an environment file for `repo`, fetched from `url`, unless one is proposed
    /// already, which `conversation`'s task then shares: the one the store keeps, else a starter
    /// from the lockfiles on the default branch, naming `image`, which the store then keeps. Waits
    /// until Matt answers it, or until `stopped` says the start was given up. Ok once he approved
    /// it, which wrote it.
    fn propose(
        &self,
        repo: &str,
        url: &str,
        image: &str,
        conversation: ConversationId,
        stopped: &AtomicBool,
    ) -> Result<(), Refusal> {
        let (lock, answered) = &*self.proposals;
        let mut proposals = lock.lock().unwrap();
        let mut answering = None;
        if !proposals.pending.contains_key(repo) {
            drop(proposals);
            let store = (self.told.get()).ok_or(Refusal::Unreadable("no store is open".into()))?;
            let runtime = tokio::runtime::Handle::current();
            let unreadable =
                |error: crate::store::StoreError| Refusal::Unreadable(error.to_string());
            answering = Some(self.answering.blocking_lock());
            let proposal = match runtime
                .block_on(store.environment_proposal(repo))
                .map_err(unreadable)?
            {
                Some(proposal) => proposal,
                None => {
                    drop(answering.take());
                    let starter = {
                        let _git = GIT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        let git = self.clone(repo, url).map_err(Refusal::Unreadable)?;
                        let head = git.default_head().map_err(Refusal::Unreadable)?;
                        let mut files =
                            starter::files_at(&git, &head).map_err(Refusal::Unreadable)?;
                        // No file a store keeps may have a control character in its path.
                        files.retain(|file| !file.contains(char::is_control));
                        starter::starter(&files, image, repo, "Prompting Time")
                    };
                    if starter.tools.is_empty() {
                        return Err(Refusal::NoLockfile);
                    }
                    let text = starter.text();
                    let sha256 = format!("{:x}", Sha256::digest(&text));
                    answering = Some(self.answering.blocking_lock());
                    // The Mac synced the repo's file meanwhile, as it writes under `answering`.
                    if self.environment(repo).is_some() {
                        return Ok(());
                    }
                    let kept = store.propose_environment(repo, &text, &sha256);
                    runtime.block_on(kept).map_err(unreadable)?
                }
            };
            let StoredProposal { text, sha256 } = proposal;
            proposals = lock.lock().unwrap();
            // The file was written since the proposal was kept, which the store failed to forget.
            if self.environment(repo).is_some() {
                return Ok(());
            }
            let number = proposals.next;
            proposals.next += 1;
            (proposals.pending.entry(repo.to_owned())).or_insert(Pending {
                number,
                image: image_of(&text).unwrap_or_else(|| image.to_owned()),
                text,
                sha256,
                waiting: HashSet::new(),
            });
        }
        let pending = proposals.pending.get_mut(repo).expect("it was proposed");
        let number = pending.number;
        pending.waiting.insert(conversation);
        drop((proposals, answering));
        self.changed(conversation);
        let mut proposals = lock.lock().unwrap();
        loop {
            match proposals.pending.get_mut(repo) {
                Some(pending) if pending.number == number => {
                    if stopped.load(Ordering::Acquire) {
                        pending.waiting.remove(&conversation);
                        // Shown by no task now, so it goes; the store keeps it for the next task.
                        if pending.waiting.is_empty() {
                            proposals.pending.remove(repo);
                        }
                        drop(proposals);
                        self.changed(conversation);
                        return Err(Refusal::GivenUp);
                    }
                }
                _ => break,
            }
            proposals = answered.wait_timeout(proposals, ANSWER_POLL).unwrap().0;
        }
        match self.environment(repo) {
            Some(_) => Ok(()),
            None => Err(Refusal::Cancelled),
        }
    }

    /// Builds `repo`'s first store when it has none, unless it has one by then, as when another
    /// task on the repo or the store sync built it; eevee's build waits for one that runs and
    /// takes its result, and holds off after a recent failure from the same file. An index eevee
    /// can't read fails it, as eevee would record no store built. `conversation`'s task says its
    /// dependencies are prepared meanwhile. Gives up once `stopped` says, which stops the build
    /// when no other task waits on it; a stopped build is no failure.
    fn first_build(
        &self,
        repo: &str,
        conversation: ConversationId,
        stopped: &AtomicBool,
    ) -> Result<(), Refusal> {
        let stored = || -> Result<bool, Refusal> {
            let stores = self.stores.read().map_err(Refusal::NoIndex)?;
            Ok(stores.iter().any(|store| store.repo == repo))
        };
        let Some(build) = self.build.as_ref() else {
            return Ok(());
        };
        if stored()? {
            return Ok(());
        }
        let one = Arc::clone(
            self.first_builds
                .lock()
                .unwrap()
                .entry(repo.into())
                .or_default(),
        );
        self.set_preparing(conversation, true);
        let built = self.join_build(repo, build, &one, stopped, stored);
        self.set_preparing(conversation, false);
        built
    }

    /// Waits on the build of `repo` that runs, starting one with `build` when none does, as
    /// [`Repos::first_build`] says, until it ends or `stopped` says.
    fn join_build(
        &self,
        repo: &str,
        build: &Builder,
        one: &FirstBuild,
        stopped: &AtomicBool,
        stored: impl Fn() -> Result<bool, Refusal>,
    ) -> Result<(), Refusal> {
        let (lock, ended) = &**one;
        let mut builds = lock.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            match &mut *builds {
                Some(running) if !running.stop.load(Ordering::Acquire) => {
                    running.waiting += 1;
                    break;
                }
                // A stopped build ends before the next starts.
                Some(_) => {}
                None => {
                    if stored()? {
                        return Ok(());
                    }
                    let stop = Arc::<AtomicBool>::default();
                    *builds = Some(Running {
                        waiting: 1,
                        stop: Arc::clone(&stop),
                        built: None,
                    });
                    let (one, build, repo) = (Arc::clone(one), Arc::clone(build), repo.to_owned());
                    std::thread::spawn(move || run_build(&one, &build, &repo, &stop));
                    break;
                }
            }
            if stopped.load(Ordering::Acquire) {
                return Err(Refusal::GivenUp);
            }
            builds = (ended.wait_timeout(builds, ANSWER_POLL))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        loop {
            let running = builds.as_mut().expect("it waits for this task");
            if let Some(built) = running.built.clone() {
                running.waiting -= 1;
                if running.waiting == 0 {
                    *builds = None;
                }
                return built.map_err(Refusal::from);
            }
            if stopped.load(Ordering::Acquire) {
                running.waiting -= 1;
                if running.waiting == 0 {
                    running.stop.store(true, Ordering::Release);
                }
                return Err(Refusal::GivenUp);
            }
            builds = (ended.wait_timeout(builds, ANSWER_POLL))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Tops up `from`, a near miss of `conversation`'s task branched from `base` in `git`, with
    /// `runner`, the session's own provider: the task's status says its dependencies are being
    /// prepared meanwhile. The setup's secrets are the provider's, which the environment file
    /// names and the setup environment resolves; the instance makes none (`mint`), as it holds
    /// no secret of a repo's.
    fn top_up(
        &self,
        runner: &Runner,
        conversation: ConversationId,
        from: FromStore,
        base: &str,
        git: &Git,
    ) -> Result<Topped, Refusal> {
        self.set_preparing(conversation, true);
        let topped = self.stores.prepare(
            PRODUCT,
            runner,
            TopUp {
                from,
                base,
                git,
                key: format!("{PRODUCT}-{}", Uuid::new_v4()),
                lifetime: TOP_UP_LIMIT + TOP_UP_MARGIN,
                deadline: Instant::now() + TOP_UP_LIMIT,
                mint: &|| Minted(Vec::new()),
                noted: &|_| {},
                logged: &|_| {},
            },
        );
        self.set_preparing(conversation, false);
        topped.map_err(|failed| Refusal::TopUpFailed(failed.to_string()))
    }

    /// Records whether `conversation`'s session waits on its dependencies, and says so.
    fn set_preparing(&self, conversation: ConversationId, preparing: bool) {
        let mut waiting = self.preparing.lock().unwrap();
        match preparing {
            true => waiting.insert(conversation),
            false => waiting.remove(&conversation),
        };
        drop(waiting);
        self.changed(conversation);
    }

    /// Tells the store `conversation`'s status changed, so the app and Slack read it again.
    fn changed(&self, conversation: ConversationId) {
        if let Some(store) = self.told.get() {
            store.notify_conversation_change(conversation);
        }
    }

    /// Records that the session whose carry folder is `carry`, `conversation`'s, starts from
    /// `start`: holds a store unless another session's use already does, lets go of the store the
    /// session used before when no other uses it, and reports.
    fn hold(&self, carry: PathBuf, conversation: ConversationId, start: Start) {
        let mut uses = self.uses.lock().unwrap();
        if let Start::Store(snapshot) = &start
            && !used(&uses, snapshot)
            && let Err(error) = self.stores.hold(PRODUCT, snapshot)
        {
            eprintln!("prompting-time: couldn't hold the store {snapshot}: {error}");
        }
        let before = uses.insert(
            carry,
            Use {
                conversation,
                start,
            },
        );
        if let Some(before) = before {
            self.release_unused(&uses, [before]);
        }
        self.report_uses(&uses);
    }

    /// Lets go of what `conversation`'s sessions start from, as its task was archived: each store
    /// is released once no other task's session uses it, each snapshot topped up for the task is
    /// deleted on the provider `provider` gives, started only then, and the report says so. Then
    /// deletes the snapshots eevee's eviction asked for that no task uses (`Stores::requests`).
    pub fn release(
        &self,
        conversation: ConversationId,
        provider_of: impl Fn() -> Option<Arc<Provider>>,
    ) {
        let provider = std::cell::OnceCell::new();
        let delete = |snapshot: &str| match provider.get_or_init(&provider_of) {
            Some(provider) => delete_snapshot(provider, snapshot),
            None => eprintln!(
                "prompting-time: couldn't delete the topped-up snapshot {snapshot}: no provider runs"
            ),
        };
        let mut uses = self.uses.lock().unwrap();
        let gone: Vec<(PathBuf, Use)> =
            (uses.extract_if(|_, session| session.conversation == conversation)).collect();
        for (carry, gone) in &gone {
            if let Start::Topped(kept) = &gone.start {
                delete(&kept.snapshot);
                let _ = fs::remove_file(carry.join("topped.json"));
            }
        }
        if !gone.is_empty() {
            self.release_unused(&uses, gone.into_iter().map(|(_, gone)| gone));
            self.report_uses(&uses);
        }
        let ours = |snapshot: &str| {
            (uses.values()).any(
                |session| matches!(&session.start, Start::Topped(kept) if kept.snapshot == snapshot),
            )
        };
        for asked in self.stores.requests(PRODUCT) {
            if !ours(&asked.snapshot) {
                delete(&asked.snapshot);
            }
        }
    }

    /// Lets go of every store, as the instance stops, which would end the holds anyway; the last
    /// report stands until it lapses or the next start reports. Topped-up snapshots stay, for the
    /// tasks not archived.
    pub fn release_all(&self) {
        let mut uses = self.uses.lock().unwrap();
        let gone = std::mem::take(&mut *uses).into_values();
        self.release_unused(&uses, gone);
    }

    /// After a restart, which ended this process's holds: holds again the stores that the
    /// sessions of `open`, the tasks not archived, used, and keeps the snapshots topped up for
    /// them, as their carry folders under `sessions` record them, and reports.
    pub fn hold_again(&self, sessions: &Path, open: &HashSet<ConversationId>) {
        for carry in fs::read_dir(sessions).into_iter().flatten().flatten() {
            let carry = carry.path();
            let recorded = |name: &str| fs::read_to_string(carry.join(name)).ok();
            let topped = recorded("topped.json")
                .and_then(|text| serde_json::from_str::<ToppedRecord>(&text).ok())
                .map(|topped| {
                    Start::Topped(Kept {
                        provider: topped.provider,
                        snapshot: topped.snapshot,
                        bytes: topped.bytes,
                        used: now(),
                        in_use: true,
                        counts: true,
                    })
                });
            if let (Some(conversation), Some(start)) = (
                recorded("conversation"),
                topped.or_else(|| recorded("store").map(Start::Store)),
            ) && let Ok(conversation) = Uuid::parse_str(&conversation).map(ConversationId::from)
                && open.contains(&conversation)
            {
                self.hold(carry, conversation, start);
            }
        }
    }

    /// Says again which stores the tasks use, which eevee counts for an hour (`shared::FRESH`).
    pub fn report(&self) {
        self.report_uses(&self.uses.lock().unwrap());
    }

    /// Releases each store of `gone` that none of `uses` uses.
    fn release_unused(&self, uses: &HashMap<PathBuf, Use>, gone: impl IntoIterator<Item = Use>) {
        let gone: BTreeSet<String> = (gone.into_iter())
            .filter_map(|gone| match gone.start {
                Start::Store(snapshot) => Some(snapshot),
                Start::Topped(_) => None,
            })
            .collect();
        for snapshot in gone.iter().filter(|snapshot| !used(uses, snapshot)) {
            if let Err(error) = self.stores.release(PRODUCT, snapshot) {
                eprintln!("prompting-time: couldn't release the store {snapshot}: {error}");
            }
        }
    }

    /// Tells eevee the stores `uses` use, and the snapshots topped up for them, which Prompting
    /// Time keeps; its sessions' archives are on the instance.
    fn report_uses(&self, uses: &HashMap<PathBuf, Use>) {
        let mut in_use = BTreeSet::new();
        let mut kept = Vec::new();
        for session in uses.values() {
            match &session.start {
                Start::Store(snapshot) => {
                    in_use.insert(snapshot.clone());
                }
                Start::Topped(topped) => kept.push(topped.clone()),
            }
        }
        let report = Report {
            in_use: in_use.into_iter().collect(),
            kept,
        };
        if let Err(error) = self.stores.report(PRODUCT, &report) {
            eprintln!("prompting-time: couldn't report the stores its tasks use: {error}");
        }
    }

    /// Where the repo is fetched from: eevee's `[stores] remote`, as eevee's own clone is.
    fn url(&self, repo: &str) -> Result<String, Refusal> {
        let template = (self.stores.config().setting(shared::SECTION, "remote"))
            .map_err(|error| Refusal::Unreadable(error.to_string()))?
            .unwrap_or_else(|| shared::REMOTE.to_owned());
        Ok(template.replace("{repo}", repo))
    }

    /// The instance's blob-less clone of `repo` from `url`, made the first time, at
    /// `<clones>/<owner>/<name>.git`, once `repo` is checked to be `owner/name`.
    fn clone(&self, repo: &str, url: &str) -> Result<Git, String> {
        self.stores.environment_path(repo)?;
        let path = self.clones.join(format!("{repo}.git"));
        if !path.join("HEAD").is_file() {
            let owner = path.parent().unwrap_or(&self.clones);
            fs::create_dir_all(owner).map_err(|error| error.to_string())?;
            let _ = fs::remove_dir_all(&path);
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let helper = format!("credential.helper={CREDENTIAL_HELPER}");
            let clone = [
                "clone",
                "--quiet",
                "--bare",
                "--filter=blob:none",
                url,
                &name,
            ];
            // In `owner`, within eevee's limit on a first clone, as eevee-env's own clone is: the
            // clone holds `GIT`, so one that stalled would hold up every task on a repo.
            let cloned = self
                .git(owner)
                .limit(CLONE_LIMIT)
                .run(&[&["-c", &helper][..], &clone].concat(), None);
            if let Err(why) = cloned {
                let _ = fs::remove_dir_all(&path);
                return Err(format!("couldn't clone {repo}: {why}"));
            }
        }
        let git = self.git(path);
        git.run(&["config", "credential.helper", CREDENTIAL_HELPER], None)?;
        Ok(git)
    }

    /// git in `at`, without the variables `git_without` names.
    fn git(&self, at: impl Into<PathBuf>) -> Git {
        Git::new(at).without(self.git_without)
    }
}

/// Writes `text` at `path` whole or not at all, making its folder, but never over a file there,
/// even one that appeared meanwhile, as `Starter::write_new` does; one that holds `text` already
/// counts as written.
fn write_new(path: &Path, text: &str) -> Result<(), String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let partial = path.with_file_name(format!(".{name}.{}.partial", Uuid::new_v4()));
    let linked = (fs::create_dir_all(path.parent().unwrap_or(Path::new("."))))
        .and_then(|()| fs::write(&partial, text))
        .and_then(|()| fs::hard_link(&partial, path));
    let _ = fs::remove_file(&partial);
    let kept = || fs::read_to_string(path).is_ok_and(|kept| kept == text);
    match linked {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && kept() => Ok(()),
        linked => linked.map_err(|error| format!("couldn't write {}: {error}", path.display())),
    }
}

/// Whether a session of `uses` starts from the store `snapshot`.
fn used(uses: &HashMap<PathBuf, Use>, snapshot: &str) -> bool {
    (uses.values())
        .any(|session| matches!(&session.start, Start::Store(store) if store == snapshot))
}

/// Deletes the snapshot `snapshot`, one topped up for a task, on `provider`.
fn delete_snapshot(provider: &Provider, snapshot: &str) {
    if let Err(error) = provider.delete_snapshot(&SnapshotId(snapshot.to_owned())) {
        eprintln!("prompting-time: couldn't delete the topped-up snapshot {snapshot}: {error}");
    }
}

/// Now, in Unix seconds.
fn now() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    since.as_secs() as i64
}

/// What a top-up's setup environment tells Prompting Time, and hears from it: its labels, and
/// whether the task's start was given up, which stops it.
struct TopUpHooks {
    repo: String,
    stopped: Arc<AtomicBool>,
}

impl Hooks for TopUpHooks {
    fn labels(&self, _role: Role) -> Labels {
        Labels::from([("product".to_owned(), PRODUCT.to_owned())])
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn created(&self, _id: &EnvironmentId, _role: Role) {}

    fn deleted(&self, id: &EnvironmentId, result: Result<(), &SandboxError>) {
        if let Err(error) = result {
            eprintln!(
                "prompting-time: couldn't delete the setup environment {}: {error}",
                id.0
            );
        }
    }

    fn say(&self, line: &str) {
        eprintln!("prompting-time: {}: {line}", self.repo);
    }
}

/// The commit `branch`, or the default branch when None, is at on origin, fetched into `git`, and
/// the branch's name.
fn resolve(git: &Git, branch: Option<&str>) -> Result<(String, String), String> {
    let asked = branch.map_or_else(|| "HEAD".to_owned(), |name| format!("refs/heads/{name}"));
    let listed = git.run(&["ls-remote", "--symref", "origin", &asked], None)?;
    let listed = String::from_utf8_lossy(&listed);
    let mut head = None;
    let mut name = branch.map(str::to_owned);
    for line in listed.lines() {
        match line.strip_prefix("ref: refs/heads/") {
            Some(symref) => name = name.or_else(|| symref.split('\t').next().map(str::to_owned)),
            None => head = head.or_else(|| line.split('\t').next().map(str::to_owned)),
        }
    }
    let (Some(head), Some(name)) = (head, name) else {
        return Err(match branch {
            Some(branch) => format!("origin has no branch {branch}"),
            None => "origin names no default branch".into(),
        });
    };
    git.run(
        &[
            "fetch",
            "--quiet",
            "--filter=blob:none",
            "origin",
            &format!("+refs/heads/{name}:refs/heads/{name}"),
        ],
        None,
    )?;
    Ok((head, name))
}

/// `words` as one shell command line, each word single-quoted.
fn shell_words(words: &[String]) -> String {
    let quoted = words
        .iter()
        .map(|word| format!("'{}'", word.replace('\'', r"'\''")));
    quoted.collect::<Vec<_>>().join(" ")
}

/// The image an environment file's text names, which a proposal kept from before shows.
fn image_of(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    value.get("image")?.as_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use eevee_os::spawn::Spawn;
    use std::process::Command;

    use super::*;

    /// Where [`writes_cut_off_past_16_bytes`] writes, as the test that runs it says.
    const CUT_OFF: &str = "PT_TEST_CUT_OFF_WRITE";

    /// Run alone by [`a_new_file_cut_off_partway_leaves_none_so_it_writes_again`], in a process
    /// of its own: a write past 16 bytes fails, as on a full disk.
    #[test]
    fn writes_cut_off_past_16_bytes() {
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        let Some(path) = std::env::var_os(CUT_OFF) else {
            return;
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        // Handled, SIGXFSZ fails the write instead of ending the process.
        let xfsz = tokio::signal::unix::SignalKind::from_raw(25);
        let _handled = runtime.block_on(async { tokio::signal::unix::signal(xfsz) });
        let maximum = getrlimit(Resource::Fsize).maximum;
        let current = Some(16);
        setrlimit(Resource::Fsize, Rlimit { current, maximum }).unwrap();
        assert!(write_new(Path::new(&path), &"x".repeat(64)).is_err());
    }

    #[test]
    fn a_new_file_cut_off_partway_leaves_none_so_it_writes_again() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("example-org/gadgets.json");
        let name = "providers::eevee::repo::tests::writes_cut_off_past_16_bytes";
        let cut_off = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--test-threads=1"])
            .env(CUT_OFF, &path)
            .output_locked()
            .unwrap();
        let ran = String::from_utf8_lossy(&cut_off.stdout).contains("1 passed");
        assert!(cut_off.status.success() && ran, "{cut_off:?}");
        let left = fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(left, 0, "a cut-off write left a file");
        let text = "x".repeat(64);
        write_new(&path, &text).unwrap();
        // One holding the text already counts as written; another isn't written over.
        write_new(&path, &text).unwrap();
        assert!(write_new(&path, "other").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    /// A secret [`the_repos_git_gets_github_token_but_no_secret_it_is_kept_from`] keeps from
    /// git, set by the test that runs it.
    const GIT_SECRET: &str = "PT_TEST_GIT_SECRET";

    /// Run alone by [`a_repos_git_runs_without_the_variables_named`], in a process of its own
    /// holding [`GIT_SECRET`] and `GH_TOKEN`: git in the clone the repos make (made by the same
    /// `Repos::git`) sees `GH_TOKEN`, which the credential helper fetches with, and not the secret.
    #[test]
    fn the_repos_git_gets_github_token_but_no_secret_it_is_kept_from() {
        if std::env::var_os(GIT_SECRET).is_none() {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let origin = folder.path().join("origin");
        let init = Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(&origin)
            .output_locked()
            .unwrap();
        assert!(init.status.success(), "{init:?}");
        let config = eevee_sandbox::config::Config::load_from(&folder.path().join("config.toml"));
        let stores = Stores::new(folder.path(), config.unwrap());
        let clones = folder.path().join("clones");
        let repos = Repos::new(stores, folder.path(), clones, None, &[GIT_SECRET]);
        let url = format!("file://{}", origin.display());
        let git = repos.clone("example-org/gadgets", &url).unwrap();
        let env = git.run(&["-c", "alias.probe=!env", "probe"], None).unwrap();
        let env = String::from_utf8(env).unwrap();
        let named =
            |line: &&str| [GIT_SECRET, "GH_TOKEN"].contains(&line.split('=').next().unwrap());
        let seen: Vec<&str> = env.lines().filter(named).collect();
        assert_eq!(seen, ["GH_TOKEN=invented-token"]);
    }

    #[test]
    fn a_repos_git_runs_without_the_variables_named() {
        let name = "providers::eevee::repo::tests::the_repos_git_gets_github_token_but_no_secret_it_is_kept_from";
        let probed = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--test-threads=1"])
            .env(GIT_SECRET, "invented-secret")
            .env("GH_TOKEN", "invented-token")
            .output_locked()
            .unwrap();
        let ran = String::from_utf8_lossy(&probed.stdout).contains("1 passed");
        assert!(probed.status.success() && ran, "{probed:?}");
    }

    #[test]
    fn a_damaged_task_bundle_fails_the_restore_rather_than_drop_the_tasks_work() {
        let folder = tempfile::tempdir().unwrap();
        let head = folder.path().join("head");
        fs::create_dir_all(&head).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&head)
                .args(args)
                .output_locked()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-q", "--initial-branch=main"]);
        let author = [
            "-c",
            "user.name=Invented",
            "-c",
            "user.email=invented@example.com",
        ];
        git(&[
            &author[..],
            &["commit", "-q", "--allow-empty", "-m", "start"],
        ]
        .concat());
        let start = git(&["rev-parse", "HEAD"]);
        let bundle = folder.path().join(".prompting-time/task.bundle");
        fs::create_dir_all(bundle.parent().unwrap()).unwrap();
        fs::write(&bundle, "# v2 git bundle\ninvented damage\n").unwrap();
        let url = "https://example.com/example-org/invented.git";
        let restored = Command::new("sh")
            .current_dir(&head)
            .args(["-c", RESTORE, "sh", &start, "main", url, "invented-helper"])
            .output_locked()
            .unwrap();
        assert!(!restored.status.success(), "{restored:?}");
        assert!(bundle.is_file());
    }

    #[test]
    fn shell_words_quote_each_word_whole() {
        let words = ["sh", "it's", "$HOME", ""].map(str::to_owned);
        assert_eq!(shell_words(&words), r"'sh' 'it'\''s' '$HOME' ''");
    }
}
