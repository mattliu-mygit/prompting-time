//! A cloud task on a repo: its sandbox starts from the repo's dependency store, which eevee keeps
//! (`eevee_env::shared::Stores`), with the task's branch checked out at `/workspace/head`, where
//! the store's dependencies are, and the CLI started there.
//!
//! - The instance keeps a blob-less clone of each repo under `Repos::clones`, fetched from eevee's
//!   `[stores] remote` with `GH_TOKEN`, which git's credential helper reads from the instance's
//!   environment; the token never goes on a command line or into a file.
//! - A hit or a near miss (`Stores::find`) starts the sandbox from that store's snapshot. A near
//!   miss isn't topped up: the agent installs what its branch changed itself. A miss fails the
//!   turn; the next `eevee-env store sync` builds the store.
//! - A store stays held (`Stores::hold`) and reported in use (`Stores::report`) while a task not
//!   archived uses it, an idle-paused one included: eevee resumes a paused session from the same
//!   snapshot. Archiving a task lets go of its store ([`Repos::release`]); the store sync reports
//!   again before each run, so the report doesn't lapse; and a restart, which ends the holds,
//!   holds again the stores the tasks not archived used, as their carry folders record
//!   ([`Repos::hold_again`]).
//! - eevee places the session on the store (`eevee_env::shared::session_from`): the store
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

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use eevee::spec::Mount;
use eevee_env::Format;
use eevee_env::runner::PUT_PART;
use eevee_env::shared::{self, FromStore, Report, Stores};
use eevee_env::stores::{Git, Lookup, Target};
use uuid::Uuid;

use crate::domain::{ConversationId, RemoteRepo};

/// The product name eevee's stores know Prompting Time's use by.
const PRODUCT: &str = "prompting-time";
/// The most a store checkout's pack may take: eevee puts it into the sandbox with the task's
/// bundle in one put of at most 64 MiB, so the rest is the bundle's.
const PACK_MOST: usize = 32 * 1024 * 1024;
/// Where the store's checkout, the task's folder, is in the sandbox.
pub(super) const TASK_FOLDER: &str = "/workspace/head";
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
/// its last commit, and its uncommitted files; or, the first time, the branch at the start.
const RESTORE: &str = r#"git update-ref refs/prompting-time/start "$1"
git remote set-url origin "$3" 2>/dev/null || git remote add origin "$3"
git config credential.helper "$4"
if [ -s ../.prompting-time/task.bundle ]; then
  git fetch -q ../.prompting-time/task.bundle +refs/prompting-time/wip:refs/prompting-time/wip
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
    /// The store each session uses, by its carry folder; clones share it.
    uses: Arc<Mutex<HashMap<PathBuf, Use>>>,
}

/// The store a task's session uses.
struct Use {
    conversation: ConversationId,
    snapshot: String,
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
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NoStores => f.write_str("eevee's config names no provider for stores"),
            Refusal::NoEnvironment => f.write_str("it has no environment file"),
            Refusal::Unreadable(why) => f.write_str(why),
            Refusal::NoStore(why) => write!(f, "no store fits: {why}"),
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
        }
    }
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

impl Repos {
    pub fn new(stores: Stores, clones: PathBuf) -> Repos {
        Repos {
            stores,
            clones,
            uses: Arc::default(),
        }
    }

    /// Places a session of `remote`'s task, `conversation`, whose carry folder is `carry`: the
    /// store it starts from, and what puts the task's branch, and its work since, over the
    /// store's checkout. The commit the task started from and the store are kept in the carry
    /// folder, so a session opened again, as after the instance restarted, goes on from the same
    /// commit. Blocks on git.
    pub(super) fn place(
        &self,
        remote: &RemoteRepo,
        carry: &Path,
        conversation: ConversationId,
    ) -> Result<Placed, Refusal> {
        let _git = GIT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let repo = &remote.repository;
        let environment = (self.stores.environment(repo, &Format::default()))
            .ok()
            .flatten()
            .ok_or(Refusal::NoEnvironment)?;
        let provider = (self.stores.provider().ok().flatten()).ok_or(Refusal::NoStores)?;
        let url = self.url(repo)?;
        let git = self.clone(repo, &url).map_err(Refusal::Unreadable)?;
        let recorded = |name: &str| fs::read_to_string(carry.join(name)).ok();
        let (head, branch) = match (recorded("head"), recorded("branch")) {
            (Some(head), Some(branch)) => {
                (git.run(&["cat-file", "-e", &format!("{head}^{{commit}}")], None))
                    .map_err(Refusal::Unreadable)?;
                (head, branch)
            }
            _ => resolve(&git, remote.git_ref.as_deref()).map_err(Refusal::Unreadable)?,
        };
        let default = git.default_head().map_err(Refusal::Unreadable)?;
        let base = git
            .run(&["merge-base", &head, &default], None)
            .map(|base| String::from_utf8_lossy(&base).trim().to_owned())
            .unwrap_or_else(|_| head.clone());
        let target = Target {
            provider: &provider.name,
            repo,
            file: &environment.file,
        };
        let (store, pack) = match self
            .stores
            .find(PRODUCT, target, &git, &head, &base, PACK_MOST)
        {
            Some(Lookup::Hit(store, pack)) => (store, pack),
            Some(Lookup::Near(store, pack, why)) if pack.len() <= PACK_MOST => {
                eprintln!(
                    "prompting-time: {repo}: store near miss ({why}), so the task starts from the newest store as it is"
                );
                (store, pack)
            }
            Some(Lookup::Near(_, pack, why)) => {
                return Err(Refusal::NoStore(format!(
                    "{why}, and its checkout takes {} bytes",
                    pack.len()
                )));
            }
            Some(Lookup::Miss(why)) => return Err(Refusal::NoStore(why)),
            None => {
                return Err(Refusal::NoStore(
                    "its environment file names no store".into(),
                ));
            }
        };
        let file_name = carry.file_name().unwrap_or_default().to_string_lossy();
        let placement = shared::session_from(
            FromStore {
                store: &store,
                pack,
                head: &head,
                second: None,
            },
            &carry.with_file_name(format!("{file_name}.store-pack")),
            PUT_PART,
        )
        .map_err(Refusal::NoStore)?;
        let written = (|| {
            fs::create_dir_all(carry)?;
            fs::write(carry.join("head"), &head)?;
            fs::write(carry.join("branch"), &branch)?;
            fs::write(carry.join("store"), &store.snapshot)?;
            fs::write(carry.join("conversation"), conversation.to_string())
        })();
        written.map_err(|error| {
            Refusal::Unreadable(format!("can't keep the task's start: {error}"))
        })?;
        self.hold(carry.to_owned(), conversation, store.snapshot.clone());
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

    /// Records that the session whose carry folder is `carry`, `conversation`'s, uses the store
    /// `snapshot`: holds it unless another session's use already does, lets go of the one the
    /// session used before when no other uses it, and reports.
    fn hold(&self, carry: PathBuf, conversation: ConversationId, snapshot: String) {
        let mut uses = self.uses.lock().unwrap();
        if !used(&uses, &snapshot)
            && let Err(error) = self.stores.hold(PRODUCT, &snapshot)
        {
            eprintln!("prompting-time: couldn't hold the store {snapshot}: {error}");
        }
        let before = uses.insert(
            carry,
            Use {
                conversation,
                snapshot,
            },
        );
        if let Some(before) = before {
            self.release_unused(&uses, [before]);
        }
        self.report_uses(&uses);
    }

    /// Lets go of the stores `conversation`'s sessions use, as its task was archived: each is
    /// released once no other task's session uses it, and the report says so.
    pub fn release(&self, conversation: ConversationId) {
        let mut uses = self.uses.lock().unwrap();
        let gone: Vec<Use> = (uses.extract_if(|_, session| session.conversation == conversation))
            .map(|(_, gone)| gone)
            .collect();
        if !gone.is_empty() {
            self.release_unused(&uses, gone);
            self.report_uses(&uses);
        }
    }

    /// Lets go of every store, as the instance stops, which would end the holds anyway; the last
    /// report stands until it lapses or the next start reports.
    pub fn release_all(&self) {
        let mut uses = self.uses.lock().unwrap();
        let gone = std::mem::take(&mut *uses).into_values();
        self.release_unused(&uses, gone);
    }

    /// After a restart, which ended this process's holds: holds again the stores that the
    /// sessions of `open`, the tasks not archived, used, as their carry folders under `sessions`
    /// record them, and reports.
    pub fn hold_again(&self, sessions: &Path, open: &HashSet<ConversationId>) {
        for carry in fs::read_dir(sessions).into_iter().flatten().flatten() {
            let carry = carry.path();
            let recorded = |name: &str| fs::read_to_string(carry.join(name)).ok();
            if let (Some(conversation), Some(snapshot)) =
                (recorded("conversation"), recorded("store"))
                && let Ok(conversation) = Uuid::parse_str(&conversation).map(ConversationId::from)
                && open.contains(&conversation)
            {
                self.hold(carry, conversation, snapshot);
            }
        }
    }

    /// Says again which stores the tasks use, which eevee counts for an hour (`shared::FRESH`).
    pub fn report(&self) {
        self.report_uses(&self.uses.lock().unwrap());
    }

    /// Releases each store of `gone` that none of `uses` uses.
    fn release_unused(&self, uses: &HashMap<PathBuf, Use>, gone: impl IntoIterator<Item = Use>) {
        let gone: BTreeSet<String> = gone.into_iter().map(|gone| gone.snapshot).collect();
        for snapshot in gone.iter().filter(|snapshot| !used(uses, snapshot)) {
            if let Err(error) = self.stores.release(PRODUCT, snapshot) {
                eprintln!("prompting-time: couldn't release the store {snapshot}: {error}");
            }
        }
    }

    /// Tells eevee the stores `uses` use, and that Prompting Time keeps no snapshot of its own
    /// there: its sessions' archives are on the instance.
    fn report_uses(&self, uses: &HashMap<PathBuf, Use>) {
        let in_use: BTreeSet<&str> = uses
            .values()
            .map(|session| session.snapshot.as_str())
            .collect();
        let report = Report {
            in_use: in_use.into_iter().map(str::to_owned).collect(),
            kept: Vec::new(),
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

    /// The instance's blob-less clone of `repo` from `url`, made the first time.
    fn clone(&self, repo: &str, url: &str) -> Result<Git, String> {
        let path = self.clones.join(format!("{}.git", repo.replace('/', "-")));
        if !path.join("HEAD").is_file() {
            fs::create_dir_all(&self.clones).map_err(|error| error.to_string())?;
            let _ = fs::remove_dir_all(&path);
            let cloned = Command::new("git")
                .args(["-c", &format!("credential.helper={CREDENTIAL_HELPER}")])
                .args(["clone", "--quiet", "--bare", "--filter=blob:none", url])
                .arg(&path)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .map_err(|error| format!("can't run git: {error}"))?;
            if !cloned.status.success() {
                let _ = fs::remove_dir_all(&path);
                let said = String::from_utf8_lossy(&cloned.stderr);
                return Err(format!("couldn't clone {repo}: {}", said.trim()));
            }
        }
        let git = Git::new(path);
        git.run(&["config", "credential.helper", CREDENTIAL_HELPER], None)?;
        Ok(git)
    }
}

/// Whether a session of `uses` uses the store `snapshot`.
fn used(uses: &HashMap<PathBuf, Use>, snapshot: &str) -> bool {
    uses.values().any(|session| session.snapshot == snapshot)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_words_quote_each_word_whole() {
        let words = ["sh", "it's", "$HOME", ""].map(str::to_owned);
        assert_eq!(shell_words(&words), r"'sh' 'it'\''s' '$HOME' ''");
    }
}
