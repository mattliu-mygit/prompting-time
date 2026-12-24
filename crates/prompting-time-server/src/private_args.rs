//! The hosts the cloud instance reaches that are the user's own, such as a Slack workspace, kept out
//! of this public repository and its public image: `deploy/sandbox.private.args` on the Mac, which
//! git and Docker ignore, holds `--egress <host>` lines and comments. deploy/deploy.sh passes it to
//! the first deploy and uploads it to the instance, which keeps it in its data folder; a
//! replacement adds the instance's copy to the image's `sandbox.args`, so that copy is the one in
//! effect.

use std::fs::DirBuilder;
use std::io::{self, ErrorKind};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

/// Where, under the data folder, the instance keeps its copy: the server's alone (0600, in a 0700
/// folder).
pub const FILE: &str = "deploy/sandbox.private.args";
/// The largest file the instance takes: a few dozen hosts need a few kilobytes.
pub const MAX_BYTES: usize = 64 * 1024;

/// The hosts `text` names, one `--egress <host>` per line besides blank and `#` comment lines, as
/// in `sandbox.args`; anything else is refused, naming its line.
pub fn parse(text: &str) -> Result<Vec<String>, String> {
    let mut hosts = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match line.split_whitespace().collect::<Vec<_>>()[..] {
            ["--egress", host] if is_host(host) => hosts.push(host.to_owned()),
            ["--egress", host] => {
                return Err(format!("line {}: {host} isn't a host name", number + 1));
            }
            _ => {
                return Err(format!(
                    "line {}: only `--egress <host>` lines and # comments may be here",
                    number + 1
                ));
            }
        }
    }
    Ok(hosts)
}

/// `pt-cloud`'s options for `hosts`.
pub fn options(hosts: &[String]) -> Vec<String> {
    hosts
        .iter()
        .flat_map(|host| ["--egress".to_owned(), host.clone()])
        .collect()
}

/// The hosts in the instance's copy under `data`, none without one.
pub fn read(data: &Path) -> Result<Vec<String>, String> {
    match std::fs::read_to_string(data.join(FILE)) {
        Ok(text) => parse(&text).map_err(|error| format!("{FILE}: {error}")),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("can't read {FILE}: {error}")),
    }
}

/// Replaces the instance's copy under `data` with `text`, which `parse` took, whole.
pub fn write(data: &Path, text: &str) -> io::Result<()> {
    let file = data.join(FILE);
    if let Some(folder) = file.parent() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    eevee_os::fs::write_atomic(&file, text.as_bytes(), 0o600)
}

/// Whether `host` is a host name as `pt-cloud` takes one for `--egress`: two or more labels of
/// letters, digits, and inner hyphens, after an optional `*.`.
fn is_host(host: &str) -> bool {
    let labels: Vec<&str> = host.strip_prefix("*.").unwrap_or(host).split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    #[test]
    fn the_example_file_parses() {
        let text = include_str!("../../../deploy/sandbox.private.args.example");
        assert_eq!(parse(text).unwrap(), ["example.slack.com"]);
    }

    #[test]
    fn only_egress_lines_with_a_host_name_and_comments_are_taken() {
        let text =
            "# The user's own hosts.\n\n--egress example.slack.com\n  --egress *.example.com  \n";
        assert_eq!(parse(text).unwrap(), ["example.slack.com", "*.example.com"]);
        assert_eq!(
            options(&parse(text).unwrap()),
            ["--egress", "example.slack.com", "--egress", "*.example.com"]
        );
        for (line, refused) in [
            ("--secret EXAMPLE_TOKEN", "line 2: only"),
            ("--egress", "line 2: only"),
            ("--egress example.com example.org", "line 2: only"),
            ("--egress=example.com", "line 2: only"),
            ("--egress localhost", "line 2: localhost isn't"),
            ("--egress -example.com", "line 2: -example.com isn't"),
            (
                "--egress example.com/path",
                "line 2: example.com/path isn't",
            ),
            ("--egress example..com", "line 2: example..com isn't"),
            ("--egress example.com:443", "line 2: example.com:443 isn't"),
        ] {
            let error = parse(&format!("# fine\n{line}\n")).unwrap_err();
            assert!(error.starts_with(refused), "{line}: {error}");
        }
    }

    #[test]
    fn the_copy_is_written_whole_for_the_server_alone() {
        let data = tempfile::tempdir().unwrap();
        assert_eq!(read(data.path()).unwrap(), Vec::<String>::new());
        write(data.path(), "--egress example.slack.com\n").unwrap();
        write(data.path(), "--egress chat.example.org\n").unwrap();
        assert_eq!(read(data.path()).unwrap(), ["chat.example.org"]);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().mode() & 0o7777;
        let file = data.path().join(FILE);
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
        std::fs::write(&file, "--secret EXAMPLE\n").unwrap();
        assert!(read(data.path()).unwrap_err().starts_with(FILE));
    }
}
