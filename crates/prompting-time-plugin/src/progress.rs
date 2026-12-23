//! The step an action is on, such as "Committing fix 2 of 4", which Prompting Time shows while the
//! action runs.

use std::path::Path;
use std::{env, io};

/// The variable naming the file an action writes its step to.
pub const VARIABLE: &str = "PROMPTING_TIME_PROGRESS";

/// Writes `step` to the file `PROMPTING_TIME_PROGRESS` names, whole, through a temporary file;
/// nothing without the variable.
pub fn report(step: &str) -> io::Result<()> {
    write(env::var_os(VARIABLE).as_deref().map(Path::new), step)
}

fn write(file: Option<&Path>, step: &str) -> io::Result<()> {
    match file {
        Some(file) => eevee_os::fs::write_atomic(file, format!("{step}\n").as_bytes(), 0o644),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_step_replaces_the_file_whole_and_leaves_no_temporary_file() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("progress");
        write(Some(&file), "Fetching").unwrap();
        write(Some(&file), "Committing fix 2 of 4").unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "Committing fix 2 of 4\n"
        );
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn without_the_variable_nothing_is_written() {
        write(None, "Fetching").unwrap();
    }
}
