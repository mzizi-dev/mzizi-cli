//! The styles of the utility classes that Mzizi's parts carry, for a project with no Tailwind. The
//! registry compiles every class its parts use to a plain rule; `mz` writes the rules for the
//! classes the parts in this project use, and no others, to `styles/mzizi/classes.css`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

use super::lock::Lock;
use super::registry::{Fetch, find_item, item_url_for};
use super::styles;
use super::target::Target;

/// The registry item with the compiled classes (`scripts/generate-classes.mjs` there).
const DATA: &str = "mzizi-classes";
/// The stylesheet's name in `styles/mzizi/`.
pub const SHEET: &str = "classes.css";

#[derive(Debug, Deserialize)]
struct Data {
    format: u32,
    /// What a part expects of the browser before any class applies.
    reset: String,
    /// Theme values that only classes read.
    values: BTreeMap<String, String>,
    /// `@property` blocks by name.
    properties: BTreeMap<String, String>,
    keyframes: BTreeMap<String, String>,
    /// Class and rule, in the order they have to stand in.
    rules: Vec<(String, String)>,
}

/// The words of a source file that could be classes. A class can hold a quote of the other kind
/// (`[&_svg:not([class*='size-'])]:size-4`), so the text is also split with one kind left whole. The
/// registry splits the same way.
fn words(text: &str) -> impl Iterator<Item = &str> {
    ["\"'`", "\"`", "'`"]
        .into_iter()
        .flat_map(move |quotes| text.split(move |c: char| c.is_whitespace() || quotes.contains(c)))
}

static NAMES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"--[\w-]+").expect("static pattern"));
static WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\w-]+").expect("static pattern"));

impl Data {
    /// The stylesheet for these classes, or `None` when none of them has a rule.
    fn sheet(&self, used: &BTreeSet<&str>) -> Option<String> {
        let rules: Vec<&str> = self
            .rules
            .iter()
            .filter(|(name, _)| used.contains(name.as_str()))
            .map(|(_, css)| css.as_str())
            .collect();
        if rules.is_empty() {
            return None;
        }
        // What the rules name, and what those name in turn.
        let (mut values, mut properties, mut frames) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let mut queue: Vec<&str> = rules.clone();
        while let Some(css) = queue.pop() {
            for name in NAMES.find_iter(css).map(|m| m.as_str()) {
                if let Some(v) = self.values.get(name)
                    && values.insert(name, v).is_none()
                {
                    queue.push(v);
                }
                if let Some(p) = self.properties.get(name) {
                    properties.insert(name, p);
                }
            }
            if css.contains("animation") || !css.contains('{') {
                for word in WORDS.find_iter(css).map(|m| m.as_str()) {
                    if let Some((name, css)) = self.keyframes.get_key_value(word)
                        && frames.insert(name, css).is_none()
                    {
                        queue.push(css);
                    }
                }
            }
        }
        let mut out = String::from(
            "/* Kept by `mz`: the styles of the classes that the Mzizi parts in this project use. Do not edit. */\n@layer mzizi-reset, mzizi-classes;\n",
        );
        for p in properties.values() {
            out.push_str(p.trim_end());
            out.push('\n');
        }
        if !values.is_empty() {
            out.push_str(":root {\n");
            for (name, v) in values {
                out.push_str(&format!("  {name}: {v};\n"));
            }
            out.push_str("}\n");
        }
        for f in frames.values() {
            out.push_str(f.trim_end());
            out.push('\n');
        }
        out.push_str(&format!(
            "@layer mzizi-reset {{\n{}\n}}\n",
            self.reset.trim()
        ));
        out.push_str("@layer mzizi-classes {\n");
        for r in rules {
            out.push_str(r.trim_end());
            out.push('\n');
        }
        out.push_str("}\n");
        Some(out)
    }
}

/// The classes sheet for the parts `mz.lock` names, or `None` when there is nothing to hold. A
/// project that builds with Tailwind has no use for it, and a registry from before it has none.
pub fn sheet_for(root: &Path, target: Target, fetch: &dyn Fetch) -> Result<Option<String>, String> {
    if styles::uses_tailwind(root) {
        return Ok(None);
    }
    let sources: Vec<String> = Lock::read(root)?
        .files
        .iter()
        .filter(|(path, e)| {
            e.kind == target.as_str() && [".tsx", ".ts", ".astro"].iter().any(|x| path.ends_with(x))
        })
        .filter_map(|(path, _)| std::fs::read_to_string(root.join(path)).ok())
        .collect();
    let Some(text) = find_item(fetch, &item_url_for(DATA, Target::Tsx))?
        .and_then(|i| i.files.into_iter().next()?.content)
    else {
        return Ok(None);
    };
    let data: Data =
        serde_json::from_str(&text).map_err(|e| format!("{DATA} is not readable: {e}"))?;
    if data.format != 1 {
        return Err("the registry's classes are for a newer mz. Update mz and try again.".into());
    }
    let used: BTreeSet<&str> = sources.iter().flat_map(|s| words(s)).collect();
    Ok(data.sheet(&used))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_has_the_classes_used_in_order_and_what_they_name() {
        let data: Data = serde_json::from_value(serde_json::json!({
            "format": 1, "reset": "a{}",
            "values": {"--animate-spin": "spin 1s", "--other": "1"},
            "properties": {"--tw-ring": "@property --tw-ring{}", "--tw-x": "@property --tw-x{}"},
            "keyframes": {"spin": "@keyframes spin{}", "ping": "@keyframes ping{}"},
            "rules": [["flex", ".flex{}"], ["[&_b:not([class*='x'])]:p-1", ".quoted{}"], ["spin", ".spin{animation:var(--animate-spin)}"],
                      ["ring", ".ring{--tw-ring:1}"], ["grid", ".grid{}"]]
        }))
        .unwrap();
        let source = "<p className={cn(\"ring [&_b:not([class*='x'])]:p-1 flex\", x && 'spin')} />";
        let css = data.sheet(&words(source).collect()).unwrap();
        for part in [
            "--animate-spin: spin 1s;",
            ".quoted{}",
            "@keyframes spin{}",
            "@property --tw-ring{}",
        ] {
            assert!(css.contains(part), "{part}: {css}");
        }
        for part in ["--other", "ping", "--tw-x", ".grid"] {
            assert!(!css.contains(part), "{part}: {css}");
        }
        assert!(css.find(".flex{}").unwrap() < css.find(".ring{").unwrap());
        assert!(data.sheet(&BTreeSet::from(["nothing"])).is_none());
    }
}
