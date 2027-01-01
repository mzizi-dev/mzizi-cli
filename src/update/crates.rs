//! Mzizi's crates in a project's `Cargo.toml`: a requirement that stops short of the newest
//! version, and a `Cargo.lock` that is behind.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::add::registry::{CrateLookup, Fetch, crate_lookup};
use crate::add::styles;

static INLINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^\s*(mzizi-[\w-]+)\s*=\s*(?:"([^"]+)"|\{[^}\n]*\bversion\s*=\s*"([^"]+)")"#)
        .expect("static pattern")
});
static TABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)dependencies\.(mzizi-[\w-]+)\](.*?)(?:\n\[|\z)"#).expect("static pattern")
});
static VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?m)^\s*version\s*=\s*"([^"]+)""#).expect("static pattern"));
static LOCKED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"name = "(mzizi-[\w-]+)"\r?\nversion = "([^"]+)""#).expect("static pattern")
});

/// A crate that is not the newest, and the command that brings it.
#[derive(Debug, PartialEq, Eq)]
pub struct Behind {
    /// The crate.
    pub name: String,
    /// The version here.
    pub here: String,
    /// The newest.
    pub newest: String,
    /// What to run.
    pub command: String,
}

/// The numbers of a version, as far as they are given: `0.20` is `[0, 20]`.
fn numbers(version: &str) -> Vec<u64> {
    let core = version.split(['-', '+']).next().unwrap_or_default();
    core.split('.')
        .map_while(|n| n.trim().parse().ok())
        .collect()
}

/// Whether Cargo would take `newest` for the requirement `wanted`.
fn takes(wanted: &str, newest: &str) -> bool {
    let new = numbers(newest);
    wanted.split(',').all(|part| {
        let part = part.trim();
        let (sign, version) = part.split_at(
            part.find(|c: char| c.is_ascii_digit())
                .unwrap_or(part.len()),
        );
        let old = numbers(version);
        match sign.trim() {
            ">=" | ">" => new >= old,
            "<=" => new <= old,
            "<" => new < old,
            // `=1.2` and `~1.2` hold every number that is given; `~1.2.3` lets the last one grow.
            "=" => new.starts_with(&old),
            "~" => new.starts_with(&old[..old.len().min(2)]) && new >= old,
            // A caret, written or not: the first number that is not zero holds.
            _ => {
                let held = old
                    .iter()
                    .position(|n| *n != 0)
                    .map_or(old.len(), |i| i + 1);
                new.starts_with(&old[..held]) && new >= old
            }
        }
    })
}

/// Each Mzizi crate the project's `Cargo.toml` files name, with what they ask for.
fn wanted(root: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for path in styles::sources(root, &["toml"]) {
        if path.rsplit('/').next() != Some("Cargo.toml") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(&path)) else {
            continue;
        };
        for m in INLINE.captures_iter(&text) {
            if let Some(v) = m.get(2).or(m.get(3)) {
                out.insert(m[1].to_string(), v.as_str().to_string());
            }
        }
        for m in TABLE.captures_iter(&text) {
            if let Some(v) = VERSION.captures(&m[2]) {
                out.insert(m[1].to_string(), v[1].to_string());
            }
        }
    }
    out
}

/// The crates that are behind, and those crates.io could not be asked about.
pub fn behind(root: &Path, fetch: &dyn Fetch) -> (Vec<Behind>, BTreeSet<String>) {
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap_or_default();
    let (mut out, mut unknown) = (Vec::new(), BTreeSet::new());
    for (name, asks) in wanted(root) {
        let newest = match crate_lookup(fetch, &name) {
            CrateLookup::Found(info) => info.version,
            // Not on crates.io: the project's own, or one from git.
            CrateLookup::Missing => continue,
            CrateLookup::Unknown => None,
        };
        let Some(newest) = newest else {
            unknown.insert(name);
            continue;
        };
        if !takes(&asks, &newest) {
            out.push(Behind {
                command: format!("cargo add {name}@{newest}"),
                here: asks,
                name,
                newest,
            });
            continue;
        }
        let locked = LOCKED
            .captures_iter(&lock)
            .filter(|m| m[1] == name)
            .map(|m| m[2].to_string())
            .max_by_key(|v| numbers(v));
        if let Some(here) = locked.filter(|l| numbers(l) < numbers(&newest)) {
            out.push(Behind {
                command: format!("cargo update -p {name}"),
                here,
                name,
                newest,
            });
        }
    }
    (out, unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_requirement_takes_what_cargo_would() {
        for (wanted, newest, yes) in [
            ("0.20", "0.29.0", false),
            ("0.29", "0.29.3", true),
            ("^0.29.1", "0.29.0", false),
            ("1.2", "1.9.0", true),
            ("1.2", "2.0.0", false),
            (">=0.20", "0.29.0", true),
            (">=0.20, <0.29", "0.29.0", false),
            ("=0.29.0", "0.29.0", true),
            ("=0.28.0", "0.29.0", false),
            ("~0.29.0", "0.29.4", true),
            ("~0.28.0", "0.29.4", false),
            ("0", "0.29.0", true),
            ("*", "0.29.0", true),
        ] {
            assert_eq!(takes(wanted, newest), yes, "{wanted} {newest}");
        }
    }

    #[test]
    fn finds_a_crate_however_the_file_writes_it() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("Cargo.toml"),
            "[dependencies]\nmzizi-roots = \"0.20\"\nmzizi-ui = { version = \"0.21\", features = [\"a\"] }\nmzizi-own = { path = \"x\" }\n\n[dependencies.mzizi-tokens]\nfeatures = []\nversion = \"0.22\"\n",
        )
        .unwrap();
        let found: Vec<(String, String)> = wanted(d.path()).into_iter().collect();
        let want = [
            ("mzizi-roots", "0.20"),
            ("mzizi-tokens", "0.22"),
            ("mzizi-ui", "0.21"),
        ];
        assert_eq!(found, want.map(|(a, b)| (a.to_string(), b.to_string())));
    }
}
