//! tokio's [`Command`] started under eevee-os's spawn lock, as [`eevee_os::spawn::Spawn`] starts
//! std's. tokio starts its child with std's `Command`, so on macOS a child another thread starts
//! at the same moment can inherit its pipes and keep a reader of its output waiting until that
//! other child exits ([`eevee_os::spawn`] says why). Every child in Prompting Time's processes
//! starts under the lock, which eevee takes for the agents it starts too; `clippy.toml` refuses
//! std's and tokio's own `spawn`, `output`, and `status`.

use std::future::Future;
use std::io;
use std::process::{ExitStatus, Output, Stdio};

use tokio::process::{Child, Command};

/// tokio's [`Command::spawn`], [`Command::output`], and [`Command::status`], each starting the
/// child under [`eevee_os::spawn::lock`] and otherwise doing what tokio's does: each starts the
/// child when called, not when its future is first polled.
pub trait TokioSpawn {
    /// [`Command::spawn`] under the lock.
    fn spawn_locked(&mut self) -> io::Result<Child>;
    /// [`Command::output`] under the lock: stdout and stderr piped, whatever was set before.
    fn output_locked(&mut self) -> impl Future<Output = io::Result<Output>> + Send + use<Self>;
    /// [`Command::status`] under the lock.
    fn status_locked(&mut self) -> impl Future<Output = io::Result<ExitStatus>> + Send + use<Self>;
}

impl TokioSpawn for Command {
    #[allow(clippy::disallowed_methods)]
    fn spawn_locked(&mut self) -> io::Result<Child> {
        let _spawning = eevee_os::spawn::lock();
        self.spawn()
    }

    fn output_locked(&mut self) -> impl Future<Output = io::Result<Output>> + Send + use<> {
        self.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = self.spawn_locked();
        async move { child?.wait_with_output().await }
    }

    fn status_locked(&mut self) -> impl Future<Output = io::Result<ExitStatus>> + Send + use<> {
        let child = self.spawn_locked();
        async move {
            let mut child = child?;
            // Closes the pipes it holds, as tokio's does, so a child waiting on one can't wait
            // for ever.
            child.stdin.take();
            child.stdout.take();
            child.stderr.take();
            child.wait().await
        }
    }
}
