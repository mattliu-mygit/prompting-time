//! The paths Prompting Time's Settings screen finds from the environment, as eevee's products find
//! them. This file holds one test because it sets HOME for its whole process.

use std::fs;

use prompting_time_core::execution::{Execution, ExecutionError, ExecutionPaths, ExecutionProduct};

#[test]
fn a_config_eevee_refuses_shows_eevees_own_refusal() {
    let home = tempfile::tempdir().unwrap();
    // SAFETY: this test is alone in its process and sets the variables before starting a thread.
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::remove_var("EEVEE_CONFIG");
        std::env::remove_var("EEVEE_PROVIDERS_HOME");
    }
    let folder = home.path().join(".config/eevee");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("config.toml"),
        "[providers.local]\ncommand = [\"/bin/true\"]\n",
    )
    .unwrap();
    let paths = ExecutionPaths::from_environment().unwrap();
    assert_eq!(paths.config, folder.join("config.toml"));
    let products = [ExecutionProduct::prompting_time()];
    let execution = Execution::new(paths);

    let error = execution.load_settings(&products).unwrap_err();

    let expected = eevee_sandbox::config::Config::load().unwrap_err().message;
    assert!(matches!(error, ExecutionError::Config(_)), "{error:?}");
    assert_eq!(error.to_string(), expected);
    assert!(expected.contains("reserved"), "{expected}");

    // Once the file is fixed, the screen reads it.
    fs::write(folder.join("config.toml"), "").unwrap();
    execution.load_settings(&products).unwrap();
}
