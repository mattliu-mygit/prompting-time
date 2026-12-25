fn main() {
    // An app opened from the Finder starts with a bare PATH (/usr/bin:/bin:/usr/sbin:/sbin).
    // Providers already run their CLIs on `child_path()`, which adds ~/.local/bin, Homebrew's, and
    // the other places CLIs install to; eevee-chat's model lists find the CLI on this process's own
    // PATH, so making it the same PATH lets them find exactly the CLIs the chats run.
    let path = prompting_time_core::providers::child_path();
    // SAFETY: this is the first thing the process does, before `run` builds Tauri or any runtime,
    // so no other thread exists to read or write the environment at the same time.
    unsafe { std::env::set_var("PATH", path) };
    prompting_time_lib::run();
}
