//! `prompting-time-fake-provider serve`: eevee's fake provider, which makes each sandbox a folder
//! on this machine, with its state in `$FAKE_PROVIDER_STATE`. Only tests run it, in place of
//! eevee's CoreWeave provider.

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(state) = std::env::var_os("FAKE_PROVIDER_STATE").filter(|_| args == ["serve"]) else {
        eprintln!("usage: FAKE_PROVIDER_STATE=<folder> prompting-time-fake-provider serve");
        return ExitCode::from(2);
    };
    match eevee_sandbox::fake::serve(Path::new(&state)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("prompting-time-fake-provider: {error}");
            ExitCode::FAILURE
        }
    }
}
