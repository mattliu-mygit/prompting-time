//! The paths Prompting Time's Settings screen finds from the environment, as eevee's products find
//! them. This file holds one test because it sets HOME for its whole process.

use std::fs;

use prompting_time_core::execution::{Execution, ExecutionError, ExecutionPaths, ExecutionProduct};

#[test]
fn a_config_left_only_at_its_old_path_shows_eevees_own_refusal() {
    let home = tempfile::tempdir().unwrap();
    // SAFETY: this test is alone in its process and sets the variables before starting a thread.
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::remove_var("EEVEE_CONFIG");
        std::env::remove_var("EXECUTION_PROVIDERS_CONFIG");
        std::env::remove_var("EEVEE_PROVIDERS_HOME");
    }
    let old = home.path().join(".config/execution-providers");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("config.toml"), "[whooper]\nreview = \"local\"\n").unwrap();
    let paths = ExecutionPaths::from_environment().unwrap();
    assert_eq!(paths.config, home.path().join(".config/eevee/config.toml"));
    let products = [ExecutionProduct::prompting_time()];
    let execution = Execution::new(paths);

    let error = execution.load_settings(&products).unwrap_err();

    let expected = eevee_sandbox::config::Config::load().unwrap_err().message;
    assert!(matches!(error, ExecutionError::Config(_)), "{error:?}");
    assert_eq!(error.to_string(), expected);
    assert!(
        expected.contains("execution-providers/config.toml"),
        "{expected}"
    );
    // The screen starts no file at the new path.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let saved = runtime.block_on(execution.save_settings(&products, &Default::default()));
    assert!(matches!(saved, Err(ExecutionError::Config(_))), "{saved:?}");
    assert!(!home.path().join(".config/eevee").exists());

    // Once the file is moved, the screen reads it.
    fs::create_dir_all(home.path().join(".config/eevee")).unwrap();
    fs::rename(
        old.join("config.toml"),
        home.path().join(".config/eevee/config.toml"),
    )
    .unwrap();
    execution.load_settings(&products).unwrap();
}
