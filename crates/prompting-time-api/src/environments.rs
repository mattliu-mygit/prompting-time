//! "Sync environment files": the Mac sends the environment files eevee reads on it, those in its
//! config's folder (`$EEVEE_CONFIG`'s, else `~/.config/eevee`) under `environments/<owner>/`, and
//! the images config.json names for proposed files, to the cloud instance, which writes each file
//! where its own eevee reads it (`Repos::sync`) and reports what it did. A file that differs from
//! the cloud's is replaced only once Matt confirms what changes: the Mac sends it again naming the
//! cloud's file it replaces. A file whose setup secrets the cloud can't have is refused, and goes
//! without them once Matt confirms it: the Mac sends it again naming them. Or Matt manages them
//! there (`managed_here`): each becomes a cloud secret the Mac makes, and the cloud's copy names it.

use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::path::Path;

use prompting_time_core::ai_config::AiConfig;
use prompting_time_core::providers::eevee::{
    FileCopy, KeyChange, MacSecret, ProposalImages, Synced,
};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{CommandError, Handler, Request, Response, SecretSource};

/// The Mac's environment files for the cloud instance to write where eevee reads them.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SyncEnvironmentsRequest {
    pub files: Vec<EnvironmentFileCopy>,
    /// The images the instance's proposed files name from now on; null leaves them.
    #[serde(default)]
    pub images: Option<EnvironmentImages>,
}

/// One of the Mac's environment files, for `repository`, `owner/name`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentFileCopy {
    pub repository: String,
    pub text: String,
    /// The SHA-256 of the cloud's file this copy replaces, as a report named it; a copy that
    /// differs from the cloud's file is written only when this names it.
    #[serde(default)]
    pub replaces: Option<String>,
    /// The setup secrets only the Mac makes that Matt confirmed the cloud's file goes without, as
    /// a report named them; a copy with such secrets is written only without them.
    #[serde(default)]
    pub without: Vec<String>,
}

/// The images a proposed environment file starts from: its repo owner's, else the default, else
/// the cloud instance's own.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentImages {
    pub default_image: Option<String>,
    pub images_by_owner: BTreeMap<String, String>,
}

/// What the cloud instance did with each file, and the images its proposed files name now.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentSyncReport {
    pub files: Vec<EnvironmentSyncResult>,
    pub images: EnvironmentImages,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentSyncResult {
    pub repository: String,
    pub outcome: EnvironmentSyncOutcome,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum EnvironmentSyncOutcome {
    /// Written, over the cloud's file when `replaced`, `without` the Mac's secrets.
    Synced {
        replaced: bool,
        #[serde(default)]
        without: Vec<EnvironmentMacSecret>,
    },
    /// The cloud's file reads the same, once `without` the Mac's secrets.
    Unchanged {
        #[serde(default)]
        without: Vec<EnvironmentMacSecret>,
    },
    /// Not written: why, and the setup secrets to save as Forge secrets first. Or, once Matt
    /// confirms it, the Mac sends `text` again `without` them; none when eevee can't read it so.
    Refused {
        reason: String,
        forge_secrets: Vec<String>,
        #[serde(default)]
        without: Vec<EnvironmentMacSecret>,
        #[serde(default)]
        text: Option<String>,
    },
    /// Not written: the cloud's file differs. Replacing it changes `changes`; the Mac sends `text`
    /// again with `replaces`, and `without` as it sent it, to do so.
    Differs {
        text: String,
        replaces: String,
        changes: Vec<EnvironmentKeyChange>,
        #[serde(default)]
        without: Vec<String>,
    },
}

/// A setup secret only the Mac makes, which the cloud's file goes without, and how to mend its
/// source, as the file says.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentMacSecret {
    pub name: String,
    pub fix: Option<String>,
}

/// A key the sync changes, as JSON before and after; null where the file lacks it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentKeyChange {
    pub key: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

impl From<EnvironmentImages> for ProposalImages {
    fn from(value: EnvironmentImages) -> Self {
        ProposalImages {
            default_image: value.default_image,
            images_by_owner: value.images_by_owner,
        }
    }
}

impl From<ProposalImages> for EnvironmentImages {
    fn from(value: ProposalImages) -> Self {
        EnvironmentImages {
            default_image: value.default_image,
            images_by_owner: value.images_by_owner,
        }
    }
}

impl From<MacSecret> for EnvironmentMacSecret {
    fn from(value: MacSecret) -> Self {
        EnvironmentMacSecret {
            name: value.name,
            fix: value.fix,
        }
    }
}

impl From<KeyChange> for EnvironmentKeyChange {
    fn from(value: KeyChange) -> Self {
        EnvironmentKeyChange {
            key: value.key,
            before: value.before,
            after: value.after,
        }
    }
}

/// The cloud instance's side: writes each file it may, as `Repos::sync` says.
pub(crate) async fn sync(
    local: &Handler,
    request: SyncEnvironmentsRequest,
) -> Result<EnvironmentSyncReport, CommandError> {
    let copies: Vec<FileCopy> = (request.files.iter())
        .map(|file| FileCopy {
            repository: file.repository.clone(),
            text: file.text.clone(),
            replaces: file.replaces.clone(),
            without: file.without.clone(),
        })
        .collect();
    let (synced, images) = local
        .core()?
        .sync_environments(&copies, request.images.map(Into::into))
        .await?;
    let files = request.files.into_iter().zip(synced);
    let files = files.map(|(file, synced)| EnvironmentSyncResult {
        repository: file.repository,
        outcome: match synced {
            Synced::Added { without } => EnvironmentSyncOutcome::Synced {
                replaced: false,
                without: without.into_iter().map(Into::into).collect(),
            },
            Synced::Replaced { without } => EnvironmentSyncOutcome::Synced {
                replaced: true,
                without: without.into_iter().map(Into::into).collect(),
            },
            Synced::Unchanged { without } => EnvironmentSyncOutcome::Unchanged {
                without: without.into_iter().map(Into::into).collect(),
            },
            Synced::Refused {
                reason,
                forge_secrets,
                without,
            } => EnvironmentSyncOutcome::Refused {
                reason,
                forge_secrets,
                text: (!without.is_empty()).then_some(file.text),
                without: without.into_iter().map(Into::into).collect(),
            },
            Synced::Differs { replaces, changes } => EnvironmentSyncOutcome::Differs {
                text: file.text,
                replaces,
                changes: changes.into_iter().map(Into::into).collect(),
                without: file.without,
            },
        },
    });
    Ok(EnvironmentSyncReport {
        files: files.collect(),
        images: images.into(),
    })
}

/// The Mac's side of "Sync environment files": sends `cloud` each environment file in the folder
/// of eevee's config at `eevee_config`, and the images the config.json in `app_data` names for
/// proposed files, read now. A file that differs from the cloud's comes back as such, unwritten;
/// sending it again with `replaces` (`Request::SyncEnvironments`) replaces the cloud's.
pub async fn sync_environment_files<F, Fut>(
    eevee_config: &Path,
    app_data: &Path,
    cloud: F,
) -> Result<EnvironmentSyncReport, CommandError>
where
    F: FnOnce(Request) -> Fut,
    Fut: Future<Output = Result<Response, CommandError>>,
{
    let files = environment_files(eevee_config).map_err(|error| CommandError {
        code: "environment-sync".into(),
        message: format!("Prompting Time couldn't read the environment files: {error}"),
        action: None,
    })?;
    let images = AiConfig::load(app_data).map_err(|message| CommandError {
        code: "environment-sync".into(),
        message,
        action: Some("Fix config.json, then sync again.".to_owned()),
    })?;
    let images = Some(images.proposal_images().clone().into());
    let request = SyncEnvironmentsRequest { files, images };
    cloud(Request::SyncEnvironments(request)).await?.try_into()
}

/// The environment files in the folder of eevee's config at `eevee_config`, in order.
pub(crate) fn environment_files(eevee_config: &Path) -> std::io::Result<Vec<EnvironmentFileCopy>> {
    let folder = (eevee_config.parent()).unwrap_or(Path::new("."));
    read_environments(&folder.join("environments"))
}

/// The secrets an environment file's setup names, by name: each entry of `setup_secrets`, a name
/// alone or an object's `name`; none when it isn't JSON.
pub(crate) fn setup_secret_names(text: &str) -> Vec<String> {
    let file: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    let entries = file["setup_secrets"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    (entries.iter())
        .filter_map(|entry| entry.as_str().or_else(|| entry["name"].as_str()))
        .map(str::to_owned)
        .collect()
}

/// "Manage it here": the setup secrets of `text` named in `names` as the sources a cloud secret
/// made on a Mac keeps, a command or a Keychain item, and `text` with each named by its Forge name
/// instead, as a cloud setup reads it; refused for a secret that comes from anything else, or that
/// the file doesn't list.
pub fn managed_here(
    text: &str,
    names: &[String],
) -> Result<(String, Vec<(String, SecretSource)>), String> {
    let mut file: serde_json::Value =
        serde_json::from_str(text).map_err(|_| "the environment file isn't JSON".to_owned())?;
    let entries = (file
        .get_mut("setup_secrets")
        .and_then(serde_json::Value::as_array_mut))
    .ok_or("the environment file lists no setup secrets")?;
    let mut sources = Vec::new();
    for name in names {
        let entry = (entries.iter_mut())
            .find(|entry| entry["name"].as_str() == Some(name))
            .ok_or_else(|| format!("the environment file has no setup secret {name}"))?;
        let text = |key: &str| entry[key].as_str().map(str::to_owned);
        let from = text("from").or_else(|| entry.get("command").map(|_| "command".to_owned()));
        let source = match from.as_deref() {
            Some("command") => SecretSource::MacCommand {
                argv: (entry["command"].as_array().into_iter().flatten())
                    .filter_map(|arg| arg.as_str().map(str::to_owned))
                    .collect(),
                json_field: text("json_field"),
            },
            Some("keychain") => SecretSource::MacKeychain {
                service: text("service").unwrap_or_default(),
                account: text("account").unwrap_or_default(),
            },
            _ => {
                return Err(format!(
                    "{name} comes from a variable or a file on this Mac; only a command or a Keychain item can be managed here"
                ));
            }
        };
        *entry = serde_json::Value::String(name.clone());
        sources.push((name.clone(), source));
    }
    let named = serde_json::to_string_pretty(&file).expect("JSON encodes");
    Ok((format!("{named}\n"), sources))
}

/// The files `<folder>/<owner>/<name>.json`, as eevee names a repo's, in order; none when there's
/// no folder.
fn read_environments(folder: &Path) -> std::io::Result<Vec<EnvironmentFileCopy>> {
    let listed = |folder: &Path| -> std::io::Result<Vec<_>> {
        let mut paths = Vec::new();
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if !name.starts_with('.') {
                paths.push((name.into_owned(), path));
            }
        }
        paths.sort();
        Ok(paths)
    };
    let owners = match listed(folder) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        owners => owners?,
    };
    let mut files = Vec::new();
    for (owner, path) in owners.into_iter().filter(|(_, path)| path.is_dir()) {
        for (name, path) in listed(&path)? {
            if let Some(name) = name.strip_suffix(".json") {
                files.push(EnvironmentFileCopy {
                    repository: format!("{owner}/{name}"),
                    text: fs::read_to_string(&path)?,
                    replaces: None,
                    without: Vec::new(),
                });
            }
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_mac_sends_each_environment_file_eevee_names_and_the_images_config_json_names() {
        let folder = tempfile::tempdir().unwrap();
        let eevee = folder.path().join("eevee");
        let file = |path: &str, text: &str| {
            let path = eevee.join("environments").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        file("example-org/widgets.json", "{\"image\": \"invented\"}");
        file("example-org/gizmos.json", "not JSON");
        file("example-org/notes.txt", "not a repo's");
        file("example-org/.widgets.json.partial", "half");
        file("someone/doohickeys.json", "{}");
        let config = r#"{"cloud": {"defaultImage": "registry.example.com/invented:1", "imagesByOwner": {"example-org": "registry.example.com/invented-org:2"}}}"#;
        fs::write(folder.path().join("config.json"), config).unwrap();
        let sent = std::sync::Mutex::new(None);
        let report = EnvironmentSyncReport {
            files: Vec::new(),
            images: EnvironmentImages::default(),
        };
        let answered =
            sync_environment_files(&eevee.join("config.toml"), folder.path(), |request| {
                *sent.lock().unwrap() = Some(request);
                std::future::ready(Ok(Response::EnvironmentSync(report.clone())))
            })
            .await;
        assert_eq!(answered, Ok(report));
        let Some(Request::SyncEnvironments(request)) = sent.into_inner().unwrap() else {
            panic!("no sync was sent");
        };
        let files: Vec<_> = (request.files.iter())
            .map(|file| {
                (
                    file.repository.as_str(),
                    file.text.as_str(),
                    file.replaces.clone(),
                )
            })
            .collect();
        assert_eq!(
            files,
            [
                ("example-org/gizmos", "not JSON", None),
                ("example-org/widgets", "{\"image\": \"invented\"}", None),
                ("someone/doohickeys", "{}", None),
            ]
        );
        let images = request.images.unwrap();
        assert_eq!(
            images.default_image.as_deref(),
            Some("registry.example.com/invented:1")
        );
        assert_eq!(
            images.images_by_owner["example-org"],
            "registry.example.com/invented-org:2"
        );
    }

    #[test]
    fn managing_a_secret_here_names_it_by_forge_name_and_keeps_its_source() {
        let text = r#"{"image": "invented", "setup_secrets": ["READ_TOKEN",
            {"name": "NPM_TOKEN", "command": ["example-cli", "token"], "fix": "sign in"},
            {"name": "AZURE_TOKEN", "from": "command", "command": ["az", "token"], "json_field": "accessToken"},
            {"name": "REGISTRY_TOKEN", "from": "keychain", "service": "example-registry", "account": "ci"},
            {"name": "PIP_TOKEN", "from": "env", "variable": "PIP_TOKEN"}]}"#;
        let names = ["NPM_TOKEN", "AZURE_TOKEN", "REGISTRY_TOKEN"].map(str::to_owned);
        let (named, sources) = managed_here(text, &names).unwrap();
        let named: serde_json::Value = serde_json::from_str(&named).unwrap();
        assert_eq!(
            named["setup_secrets"],
            serde_json::json!([
                "READ_TOKEN",
                "NPM_TOKEN",
                "AZURE_TOKEN",
                "REGISTRY_TOKEN",
                {"name": "PIP_TOKEN", "from": "env", "variable": "PIP_TOKEN"}
            ])
        );
        assert_eq!(
            sources,
            [
                (
                    "NPM_TOKEN".to_owned(),
                    SecretSource::MacCommand {
                        argv: vec!["example-cli".to_owned(), "token".to_owned()],
                        json_field: None
                    }
                ),
                (
                    "AZURE_TOKEN".to_owned(),
                    SecretSource::MacCommand {
                        argv: vec!["az".to_owned(), "token".to_owned()],
                        json_field: Some("accessToken".to_owned())
                    }
                ),
                (
                    "REGISTRY_TOKEN".to_owned(),
                    SecretSource::MacKeychain {
                        service: "example-registry".to_owned(),
                        account: "ci".to_owned()
                    }
                ),
            ]
        );
        let refused = managed_here(text, &["PIP_TOKEN".to_owned()]).unwrap_err();
        assert!(
            refused.starts_with("PIP_TOKEN comes from a variable or a file"),
            "{refused}"
        );
        assert!(managed_here(text, &["MISSING".to_owned()]).is_err());
    }

    #[tokio::test]
    async fn a_mac_with_no_environments_folder_sends_none() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("eevee/config.toml");
        let sent = std::sync::Mutex::new(None);
        let _ = sync_environment_files(&config, folder.path(), |request| {
            *sent.lock().unwrap() = Some(request);
            std::future::ready(Err::<Response, _>(CommandError {
                code: "invented".into(),
                message: String::new(),
                action: None,
            }))
        })
        .await;
        let Some(Request::SyncEnvironments(request)) = sent.into_inner().unwrap() else {
            panic!("no sync was sent");
        };
        assert!(request.files.is_empty());
        assert_eq!(request.images, Some(EnvironmentImages::default()));
    }
}
