//! `mz.lock`: what `mz` wrote, and a fingerprint of each file as it wrote it. With it an update
//! can tell a file nobody touched from one the project has made its own.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The record's file name, at the project root. Commit it.
pub const PATH: &str = "mz.lock";

/// One file `mz` wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The registry item it came from.
    pub part: String,
    /// The type it was installed as (`tsx`, `astro` ...).
    #[serde(rename = "type")]
    pub kind: String,
    /// [`fingerprint`] of the file as it was written.
    pub fingerprint: String,
}

/// The whole record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    /// The format, so a later `mz` can tell.
    pub version: u32,
    /// Every file, by its path in the project.
    #[serde(default)]
    pub files: BTreeMap<String, Entry>,
}

impl Default for Lock {
    fn default() -> Self {
        Lock {
            version: 1,
            files: BTreeMap::new(),
        }
    }
}

impl Lock {
    /// Read the record. No file is an empty record; a broken one is an error, because treating
    /// it as empty would forget every edit it protects.
    pub fn read(root: &Path) -> Result<Lock, String> {
        let text = match std::fs::read_to_string(root.join(PATH)) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Lock::default()),
            Err(e) => return Err(format!("could not read {PATH}: {e}")),
        };
        let lock: Lock = serde_json::from_str(&text).map_err(|e| {
            format!(
                "{PATH} is not readable: {e}. Restore it from git, or delete it to start a new one."
            )
        })?;
        if lock.version != 1 {
            return Err(format!(
                "{PATH} was written by a newer mz (format {}). Update mz and try again.",
                lock.version
            ));
        }
        Ok(lock)
    }

    /// Write the record.
    pub fn write(&self, root: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::pathsafe::safe_write(root, PATH, format!("{text}\n").as_bytes())
    }
}

static GENERATED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/\* GENERATED from [^*]*\*/").expect("static pattern"));

/// A file's fingerprint: the same for two copies that differ only in what a formatter changes
/// (spaces, line ends, quotes, semicolons, trailing commas, wrapping brackets), or in the line that
/// says a stylesheet was generated. The registry
/// computes it the same way for every version it has published (`scripts/generate-updates.mjs`).
pub fn fingerprint(bytes: &[u8]) -> String {
    let digest = match std::str::from_utf8(bytes) {
        Ok(text) => {
            let text = GENERATED.replace(text, "");
            let kept: String = text
                .chars()
                .filter(|c| !c.is_whitespace() && !";,()'\"`".contains(*c))
                .collect();
            Sha256::digest(kept.as_bytes())
        }
        Err(_) => Sha256::digest(bytes),
    };
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_formatter_does_not_change_the_fingerprint_and_an_edit_does() {
        let a = fingerprint(b"export const a = ('x');\n");
        assert_eq!(a, fingerprint(b"export const a = \"x\"\r\n"));
        assert_ne!(a, fingerprint(b"export const a = 'y'"));
        // A stylesheet arrives with a line that says it was generated.
        assert_eq!(
            fingerprint(b"a{b:c}"),
            fingerprint(
                b"/* GENERATED from styles/pattern/a.css by `x`. Edit that file. */\na{b:c}"
            )
        );
        // The registry's `__tests__/sets/updates.test.ts` has the same pair.
        assert_eq!(a, "0d3d9996593600ff");
    }

    #[test]
    fn the_record_survives_a_round_trip_and_a_broken_one_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(Lock::read(d.path()).unwrap(), Lock::default());
        let mut l = Lock::default();
        l.files.insert(
            "components/ui/button.tsx".into(),
            Entry {
                part: "button".into(),
                kind: "tsx".into(),
                fingerprint: "00".into(),
            },
        );
        l.write(d.path()).unwrap();
        assert_eq!(Lock::read(d.path()).unwrap(), l);
        std::fs::write(d.path().join(PATH), "{").unwrap();
        assert!(Lock::read(d.path()).unwrap_err().contains("not readable"));
    }
}
