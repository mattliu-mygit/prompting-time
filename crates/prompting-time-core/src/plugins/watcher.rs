//! Watching a plugin's state folder, so PT can tell the UI which of the plugin's files changed.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use notify::event::ModifyKind;
use notify::{EventKind, RecursiveMode, Watcher};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use super::PluginChange;

/// Changes that arrive within this long of the first one go out as one event. A review appends to
/// its transcript many times a second, and the UI needs to hear about that at most a few times.
const DEBOUNCE: Duration = Duration::from_millis(250);
/// The most files one event lists; past it, the event says that anything may have changed.
const MAX_CHANGED_FILES: usize = 100;
/// The most paths waiting for the forwarding task. A burst past it, such as a plugin rewriting
/// thousands of files at once, goes out as "anything may have changed" instead of using more memory.
const QUEUE_CAPACITY: usize = 1024;

/// Watches one state folder while it lives. Dropping it stops the watch.
pub(crate) struct StateWatcher {
    _watcher: notify::RecommendedWatcher,
    forward: JoinHandle<()>,
}

impl StateWatcher {
    /// Starts watching `state_dir`, creating it when the plugin has not yet, and sends one
    /// `PluginChange` per burst of changes.
    pub(crate) fn start(
        plugin: String,
        state_dir: &Path,
        changes: broadcast::Sender<PluginChange>,
    ) -> notify::Result<Self> {
        fs::create_dir_all(state_dir)?;
        // FSEvents reports resolved paths, such as /private/var for /var.
        let root = state_dir.canonicalize()?;
        let (queue, received) = Queue::new(QUEUE_CAPACITY);
        // notify calls this on its own thread, so it only hands paths over. None stands for "anything
        // may have changed": a watch error, or FSEvents dropping events and asking for a rescan.
        // A link in the folder isn't followed, so a plugin can't have PT watch, as root, a folder
        // of the server's and hear its files' names (inotify; FSEvents never follows one).
        let mut watcher = notify::RecommendedWatcher::new(
            move |event| hand_over(event, &queue),
            notify::Config::default().with_follow_symlinks(false),
        )?;
        watcher.watch(&root, RecursiveMode::Recursive)?;
        let forward = tokio::spawn(forward(plugin, root, received, changes));
        Ok(Self {
            _watcher: watcher,
            forward,
        })
    }
}

/// Queues the paths of an event that can change what the plugin reads from its files, or None for
/// "anything may have changed". Reading a file, or changing only its metadata (mode, owner, times,
/// extended attributes), changes nothing a plugin reads: eevee-chat setting its chat folder's mode
/// each time it opened its store would otherwise have every page and status read again. notify
/// reports each FSEvents flag as an event of its own, so a write that also changes metadata still
/// comes as a content change (`ItemModified`), and inotify reports a write as `IN_MODIFY`, apart
/// from `IN_ATTRIB`. For about 30 seconds after a path is made, FSEvents repeats its creation with
/// the path's later events, so a mode change then still counts; that costs a read, not a change.
fn hand_over(event: notify::Result<notify::Event>, queue: &Queue) {
    match event {
        Ok(event) if event.need_rescan() => queue.push(None),
        Ok(event)
            if !matches!(
                event.kind,
                EventKind::Access(_) | EventKind::Modify(ModifyKind::Metadata(_))
            ) =>
        {
            for path in event.paths {
                queue.push(Some(path));
            }
        }
        Ok(_) => {}
        Err(_) => queue.push(None),
    }
}

impl Drop for StateWatcher {
    fn drop(&mut self) {
        self.forward.abort();
    }
}

/// The watch's side of a bounded queue of changed paths. A path that does not fit marks the queue
/// overflowed, which the forwarding task reads as "anything may have changed".
struct Queue {
    paths: mpsc::Sender<Option<PathBuf>>,
    overflowed: Arc<AtomicBool>,
}

/// The forwarding task's side of the queue.
struct Received {
    paths: mpsc::Receiver<Option<PathBuf>>,
    overflowed: Arc<AtomicBool>,
}

impl Queue {
    fn new(capacity: usize) -> (Self, Received) {
        let (paths, received) = mpsc::channel(capacity);
        let overflowed = Arc::new(AtomicBool::new(false));
        (
            Self {
                paths,
                overflowed: Arc::clone(&overflowed),
            },
            Received {
                paths: received,
                overflowed,
            },
        )
    }

    fn push(&self, path: Option<PathBuf>) {
        if self.paths.try_send(path).is_err() {
            self.overflowed.store(true, Ordering::Release);
            // The forwarding task reads the mark with the next path it takes. A queue that is still
            // full holds one; a queue the task emptied since gets a None, so it reads the mark now.
            let _ = self.paths.try_send(None);
        }
    }
}

impl Received {
    /// The next path, or None for "anything may have changed"; the outer None once the watch ends.
    async fn recv(&mut self) -> Option<Option<PathBuf>> {
        let path = self.paths.recv().await?;
        Some(if self.overflowed.swap(false, Ordering::AcqRel) {
            None
        } else {
            path
        })
    }
}

async fn forward(
    plugin: String,
    root: PathBuf,
    mut paths: Received,
    changes: broadcast::Sender<PluginChange>,
) {
    while let Some(first) = paths.recv().await {
        let mut files = BTreeSet::new();
        let mut anything = false;
        collect(&root, first, &mut files, &mut anything);
        let deadline = tokio::time::Instant::now() + DEBOUNCE;
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                next = paths.recv() => match next {
                    Some(path) => collect(&root, path, &mut files, &mut anything),
                    None => break,
                },
            }
        }
        if files.is_empty() && !anything {
            continue;
        }
        let files =
            (!anything && files.len() <= MAX_CHANGED_FILES).then(|| files.into_iter().collect());
        let _ = changes.send(PluginChange {
            plugin: plugin.clone(),
            files,
        });
    }
}

fn collect(root: &Path, path: Option<PathBuf>, files: &mut BTreeSet<String>, anything: &mut bool) {
    if *anything {
        return;
    }
    let Some(path) = path else {
        *anything = true;
        files.clear();
        return;
    };
    if let Ok(relative) = path.strip_prefix(root)
        && !relative.as_os_str().is_empty()
    {
        files.insert(relative.to_string_lossy().into_owned());
        // Past the most one event lists, the event says anything changed, so stop keeping names.
        if files.len() > MAX_CHANGED_FILES {
            *anything = true;
            files.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn forwarded(push: impl FnOnce(&Queue), capacity: usize) -> PluginChange {
        let root = PathBuf::from("/state/fake-agent");
        let (queue, received) = Queue::new(capacity);
        let (changes, mut heard) = broadcast::channel(4);
        push(&queue);
        drop(queue);
        forward("fake-agent".to_owned(), root, received, changes).await;
        heard.try_recv().unwrap()
    }

    #[tokio::test]
    async fn a_change_to_metadata_alone_is_not_handed_over() {
        use notify::event::{
            AccessKind, CreateKind, DataChange, MetadataKind, RemoveKind, RenameMode,
        };

        let change = forwarded(
            |queue| {
                let event = |kind, name: &str| {
                    Ok(notify::Event::new(kind)
                        .add_path(PathBuf::from(format!("/state/fake-agent/{name}"))))
                };
                // What FSEvents reports for chmod on a folder made long ago, and inotify's IN_ATTRIB.
                for kind in [
                    MetadataKind::Ownership,
                    MetadataKind::Any,
                    MetadataKind::Extended,
                    // FSEvents' Finder information change.
                    MetadataKind::Other,
                    MetadataKind::Permissions,
                    MetadataKind::WriteTime,
                ] {
                    hand_over(
                        event(EventKind::Modify(ModifyKind::Metadata(kind)), "chats"),
                        queue,
                    );
                }
                hand_over(
                    event(EventKind::Access(AccessKind::Any), "read.json"),
                    queue,
                );
                hand_over(
                    event(
                        EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                        "written",
                    ),
                    queue,
                );
                hand_over(event(EventKind::Create(CreateKind::File), "made"), queue);
                hand_over(event(EventKind::Remove(RemoveKind::File), "removed"), queue);
                hand_over(
                    event(
                        EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
                        "renamed",
                    ),
                    queue,
                );
            },
            16,
        )
        .await;
        assert_eq!(
            change.files,
            Some(
                ["made", "removed", "renamed", "written"]
                    .map(str::to_owned)
                    .to_vec()
            )
        );
    }

    /// The next change the watch sends, failing the test after 10 seconds.
    #[cfg(target_os = "linux")]
    async fn next_change(heard: &mut broadcast::Receiver<PluginChange>) -> PluginChange {
        tokio::time::timeout(Duration::from_secs(10), heard.recv())
            .await
            .expect("a change within 10 seconds")
            .unwrap()
    }

    /// inotify, unlike FSEvents, reports a change to a path made a moment ago as only that change,
    /// so the folder's real watch can show it here.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_watched_mode_change_is_not_a_change_and_a_write_is() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("fake-agent");
        fs::create_dir_all(state.join("chats")).unwrap();
        fs::write(state.join("chats/a.json"), "{}").unwrap();
        let (changes, mut heard) = broadcast::channel(16);
        let _watch = StateWatcher::start("fake-agent".to_owned(), &state, changes).unwrap();

        // What eevee-chat did each time it opened its store: set the modes the folder and its
        // files already had.
        fs::set_permissions(state.join("chats"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(
            state.join("chats/a.json"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        // Then a write, which the watch sends. Had it sent the mode changes, they would come first,
        // in this change or one before it.
        fs::write(state.join("chats/b.json"), "{}").unwrap();
        assert_eq!(
            next_change(&mut heard).await.files,
            Some(vec!["chats/b.json".to_owned()])
        );
    }

    #[tokio::test]
    async fn paths_that_fit_the_queue_go_out_by_name() {
        let change = forwarded(
            |queue| {
                queue.push(Some(PathBuf::from("/state/fake-agent/runs/a.json")));
                queue.push(Some(PathBuf::from("/state/fake-agent/runs/a.json")));
                queue.push(Some(PathBuf::from("/state/fake-agent/status.json")));
            },
            3,
        )
        .await;
        assert_eq!(
            change.files,
            Some(vec!["runs/a.json".to_owned(), "status.json".to_owned()])
        );
    }

    #[tokio::test]
    async fn a_path_that_does_not_fit_the_queue_means_anything_may_have_changed() {
        let change = forwarded(
            |queue| {
                for index in 0..3 {
                    queue.push(Some(PathBuf::from(format!("/state/fake-agent/{index}"))));
                }
            },
            2,
        )
        .await;
        assert_eq!(change.files, None);
    }

    #[tokio::test]
    async fn more_files_than_one_event_lists_mean_anything_may_have_changed() {
        let change = forwarded(
            |queue| {
                for index in 0..=MAX_CHANGED_FILES {
                    queue.push(Some(PathBuf::from(format!("/state/fake-agent/{index}"))));
                }
            },
            MAX_CHANGED_FILES + 1,
        )
        .await;
        assert_eq!(change.files, None);
    }
}
