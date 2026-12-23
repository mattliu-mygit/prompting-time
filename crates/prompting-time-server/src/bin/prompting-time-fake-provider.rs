//! `prompting-time-fake-provider serve`: eevee's fake provider, which makes each sandbox a folder
//! on this machine, with its state in `$FAKE_PROVIDER_STATE`. Only tests run it, in place of
//! eevee's CoreWeave provider.

fn main() -> std::process::ExitCode {
    eevee_sandbox::fake::serve_main("prompting-time-fake-provider")
}
