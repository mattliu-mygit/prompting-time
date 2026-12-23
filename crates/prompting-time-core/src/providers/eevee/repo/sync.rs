//! The Mac's environment files, synced to the cloud instance ([`Repos::sync`]). Each is written
//! where eevee reads it once eevee-env reads it, and once its setup secrets are all Forge secrets
//! named: the setup runs in a sandbox, which gets no other. A file whose other setup secrets only
//! the Mac makes is written without them once Matt confirms it, and reads the same from then on
//! when the instance's file is it without them. The Mac's copy wins, but a copy that
//! differs from the instance's file replaces it only when it names that file's hash, as the report
//! showed it Matt. A file synced answers the repo's proposal, whose waiting tasks start with it.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use eevee_env::{EnvironmentFile, Format};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{ProposalImages, Repos};

/// One of the Mac's environment files, sent to the instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileCopy {
    pub repository: String,
    pub text: String,
    /// The SHA-256 of the instance's file this copy replaces; None replaces none.
    pub replaces: Option<String>,
    /// The setup secrets only the Mac makes that Matt confirmed the instance's file goes without.
    pub without: Vec<String>,
}

/// A setup secret only the Mac makes, which the instance's file goes without, and how to mend its
/// source, as the file says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacSecret {
    pub name: String,
    pub fix: Option<String>,
}

/// What a sync did with a file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Synced {
    /// Written where the instance had none, `without` the Mac's secrets.
    Added { without: Vec<MacSecret> },
    /// Written over the instance's file the copy named.
    Replaced { without: Vec<MacSecret> },
    /// The instance's file reads the same, once `without` the Mac's secrets.
    Unchanged { without: Vec<MacSecret> },
    /// Not written: why, and the setup secrets that must become Forge secrets first, or that the
    /// file may go `without` once Matt confirms it; none when eevee can't read it without them.
    Refused {
        reason: String,
        forge_secrets: Vec<String>,
        without: Vec<MacSecret>,
    },
    /// Not written: the instance's file differs, and the copy doesn't name its hash, `replaces`,
    /// which a copy names to replace it; and what replacing it changes.
    Differs {
        replaces: String,
        changes: Vec<KeyChange>,
    },
}

/// A key of an environment file that a sync changes: its JSON before and after, None where the
/// file has no such key. A file that isn't JSON is one change, keyed `file`, of its text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyChange {
    pub key: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

impl Repos {
    /// Writes `copy` where eevee reads it, under the name the instance knows its repo by
    /// ([`Repos::named`]), without the Mac's secrets Matt confirmed, unless it's refused, the
    /// same, or it would replace a file it doesn't name; then a proposal for the repo is answered
    /// by it.
    pub async fn sync(&self, copy: &FileCopy) -> Synced {
        let refused = |reason: String| Synced::Refused {
            reason,
            forge_secrets: Vec::new(),
            without: Vec::new(),
        };
        let repository = self.named(&copy.repository);
        let path = match self.stores.environment_path(&repository) {
            Ok(path) => path,
            Err(why) => return refused(why),
        };
        let Checked {
            after,
            without,
            unconfirmed,
        } = match checked(copy) {
            Ok(checked) => checked,
            Err(refusal) => return refusal,
        };
        let _answering = self.answering.lock().await;
        let kept = match self.told.get() {
            Some(store) => match store.environment_proposal(&repository).await {
                Ok(kept) => kept,
                Err(error) => return refused(format!("the cloud's store can't be read: {error}")),
            },
            None => None,
        };
        let text = match fs::read_to_string(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return refused(format!("the cloud's file can't be read: {error}")),
            Ok(text) => Some(text),
        };
        let before = (text.as_deref()).and_then(|text| serde_json::from_str::<Value>(text).ok());
        if before.as_ref() == Some(&after) {
            return Synced::Unchanged { without };
        }
        if let Some(refusal) = unconfirmed {
            return refusal;
        }
        let stripped = !without.is_empty();
        let synced = match text {
            None => Synced::Added { without },
            Some(text) => {
                let sha256 = format!("{:x}", Sha256::digest(&text));
                if copy.replaces.as_ref() != Some(&sha256) {
                    let changes = changes(before.as_ref(), &text, &after);
                    return Synced::Differs {
                        replaces: sha256,
                        changes,
                    };
                }
                Synced::Replaced { without }
            }
        };
        if kept.is_some() {
            self.owe_first_build(&repository);
        }
        let written = if stripped {
            write(
                &path,
                serde_json::to_string_pretty(&after).expect("JSON encodes"),
            )
        } else {
            write(&path, &copy.text)
        };
        if let Err(error) = written {
            return refused(format!("the cloud couldn't write it: {error}"));
        }
        if let (Some(store), Some(kept)) = (self.told.get(), kept)
            && let Err(error) = self.settle(store, &repository, &kept.sha256).await
        {
            eprintln!("prompting-time: {repository}: couldn't forget its proposal: {error}");
        }
        synced
    }

    /// The images proposed files name.
    pub fn images(&self) -> ProposalImages {
        self.images.lock().unwrap().clone()
    }

    /// Keeps `images` as those proposed files name from now on, refused unless each image and
    /// owner is one word.
    pub fn set_images(&self, images: ProposalImages) -> Result<(), String> {
        let word = |text: &str| {
            !text.is_empty() && text.len() <= 512 && !text.contains(char::is_whitespace)
        };
        let named = images
            .default_image
            .iter()
            .chain(images.images_by_owner.values());
        if let Some(bad) = named.into_iter().find(|image| !word(image)) {
            return Err(format!("\"{bad}\" isn't an image's reference."));
        }
        if let Some(bad) = (images.images_by_owner.keys()).find(|o| !word(o) || o.contains('/')) {
            return Err(format!("\"{bad}\" isn't a GitHub owner's name."));
        }
        let text = serde_json::to_vec_pretty(&images).expect("images encode as JSON");
        write(&self.images_file, &text)
            .map_err(|error| format!("{} can't be written: {error}", self.images_file.display()))?;
        *self.images.lock().unwrap() = images;
        Ok(())
    }
}

/// A file eevee-env reads.
struct Checked {
    /// Its JSON, without the setup secrets only the Mac makes.
    after: Value,
    /// Those secrets.
    without: Vec<MacSecret>,
    /// Why it's refused, unless the instance's file reads as `after` already: it goes without
    /// secrets Matt didn't confirm.
    unconfirmed: Option<Synced>,
}

/// The file, once eevee-env reads it as eevee would, taking out the `generated` notes a tool left,
/// both as it is and without the setup secrets only the Mac makes; else why it's refused.
fn checked(copy: &FileCopy) -> Result<Checked, Synced> {
    let refused = |reason: String, forge_secrets, without| Synced::Refused {
        reason,
        forge_secrets,
        without,
    };
    let mut after: Value = serde_json::from_str(&copy.text).map_err(|error| {
        refused(
            format!("eevee can't read it: it is not JSON: {error}"),
            vec![],
            vec![],
        )
    })?;
    let read = |value: &Value| {
        let mut read = value.clone();
        if let Some(object) = read.as_object_mut() {
            object.remove("generated");
        }
        EnvironmentFile::parse(&read.to_string(), &Format::default())
    };
    let file = read(&after)
        .map_err(|error| refused(format!("eevee can't read it: {error}"), vec![], vec![]))?;
    let local = file.local_secrets();
    if local.is_empty() {
        return Ok(Checked {
            after,
            without: Vec::new(),
            unconfirmed: None,
        });
    }
    let sources = local.iter().map(|secret| {
        let source = secret.source.describe();
        format!("{} ({source})", secret.name)
    });
    let mut reason = format!(
        "its setup secrets {} come from this Mac, and a cloud setup gets only Forge secrets, by name. Save each as a Forge secret, and list it by name in setup_secrets.",
        sources.collect::<Vec<_>>().join(", ")
    );
    let names: Vec<String> = local.iter().map(|secret| secret.name.clone()).collect();
    let without: Vec<MacSecret> = (local.iter())
        .map(|secret| MacSecret {
            name: secret.name.clone(),
            fix: secret.fix.clone(),
        })
        .collect();
    if let Some(Value::Array(entries)) = after.get_mut("setup_secrets") {
        entries.retain(|entry| {
            let name = entry.get("name").and_then(Value::as_str);
            name.is_none_or(|name| !names.iter().any(|local| local == name))
        });
    }
    if let Err(error) = read(&after) {
        reason.push_str(&format!(" eevee can't read it without them: {error}"));
        return Err(refused(reason, names, vec![]));
    }
    let confirmed = names.iter().all(|name| copy.without.contains(name));
    let unconfirmed = (!confirmed).then(|| refused(reason, names, without.clone()));
    Ok(Checked {
        after,
        without,
        unconfirmed,
    })
}

/// The keys whose JSON differs between `before`, the file `text` holds, and `after`.
fn changes(before: Option<&Value>, text: &str, after: &Value) -> Vec<KeyChange> {
    let (Some(Value::Object(before)), Value::Object(after)) = (before, after) else {
        return vec![KeyChange {
            key: "file".to_owned(),
            before: Some(text.to_owned()),
            after: Some(after.to_string()),
        }];
    };
    let keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    let changed = keys
        .into_iter()
        .filter(|key| before.get(*key) != after.get(*key));
    changed
        .map(|key| KeyChange {
            key: key.clone(),
            before: before.get(key).map(Value::to_string),
            after: after.get(key).map(Value::to_string),
        })
        .collect()
}

/// Writes `bytes` to `path` whole or not at all, making its folder.
fn write(path: &Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let partial = path.with_file_name(format!(".{name}.partial"));
    fs::write(&partial, bytes)?;
    fs::rename(partial, path)
}
