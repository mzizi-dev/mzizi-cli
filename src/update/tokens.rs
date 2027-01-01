//! Token values in a project's own stylesheet: which are an older Mzizi's, and what they are now.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

/// A token: its value now, and the values it had in earlier releases.
#[derive(Debug, Clone, Deserialize)]
pub struct Token {
    /// The value now.
    pub now: String,
    /// Each value it had before.
    pub was: Vec<String>,
}

/// Every token by theme: `light`, `dark` and `theme` (Tailwind's `@theme`).
pub type Themes = BTreeMap<String, BTreeMap<String, Token>>;

/// One declaration to change, or to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The line it is on, from 1.
    pub line: usize,
    /// The token.
    pub name: String,
    /// The old value; `None` for a token the new values need and the project does not have.
    pub from: Option<String>,
    /// The value now.
    pub to: String,
    at: std::ops::Range<usize>,
}

/// A custom property as it stands in a stylesheet.
struct Declaration {
    theme: &'static str,
    name: String,
    value: std::ops::Range<usize>,
    start: usize,
}

/// A value as the registry compares it: one space for any, none inside brackets, lower case.
fn plain(value: &str) -> String {
    let one = value.split_whitespace().collect::<Vec<_>>().join(" ");
    one.replace("( ", "(").replace(" )", ")").to_lowercase()
}

/// The theme a rule's selector sets, or `None` for a brand, a part or anything else.
fn theme_of(selectors: &[String]) -> Option<&'static str> {
    let all = selectors.join(" ");
    if all.contains("@theme") {
        return Some("theme");
    }
    if all.contains("dark") {
        return Some("dark");
    }
    let last = selectors.last()?;
    [":root", "html", ":host", ".light", "[data-theme=\"light\"]"]
        .iter()
        .any(|s| last.split(',').any(|l| l.trim() == *s))
        .then_some("light")
}

/// Every custom property in `css`, with the theme it is set for. Comments are skipped.
fn declarations(css: &str) -> Vec<Declaration> {
    let mut found = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let (bytes, mut i, mut start) = (css.as_bytes(), 0, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = css[i + 2..].find("*/").map_or(bytes.len(), |n| i + n + 4);
                if css[start..i].trim().is_empty() {
                    start = end;
                }
                i = end;
                continue;
            }
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < bytes.len() && bytes[i] != q {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'{' => {
                stack.push(css[start..i].trim().to_string());
                start = i + 1;
            }
            c @ (b';' | b'}') => {
                let text = &css[start..i];
                if let (Some(theme), Some((name, value))) = (theme_of(&stack), text.split_once(':'))
                    && name.trim().starts_with("--")
                {
                    let lead = value.len() - value.trim_start().len();
                    let from = start + name.len() + 1 + lead;
                    found.push(Declaration {
                        theme,
                        name: name.trim().to_string(),
                        value: from..from + value.trim().len(),
                        start: start + text.len() - text.trim_start().len(),
                    });
                }
                if c == b'}' {
                    stack.pop();
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    found
}

/// The token names `css` defines.
pub fn defined(css: &str) -> BTreeSet<String> {
    declarations(css).into_iter().map(|d| d.name).collect()
}

static VAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"var\(\s*(--[\w-]+)").expect("static pattern"));

/// True when `css` is a copy of Mzizi's whole sheet, and not a few values of it.
pub fn is_whole_copy(css: &str, themes: &Themes) -> bool {
    let Some(light) = themes.get("light") else {
        return false;
    };
    // A sheet can have many tokens of its own; only Mzizi's count.
    let here: BTreeSet<String> = declarations(css)
        .into_iter()
        .filter(|d| d.theme == "light" && light.contains_key(&d.name))
        .map(|d| d.name)
        .collect();
    here.len() * 2 > light.len()
}

/// What to change in `css`. `known` is every token the project defines anywhere: a new value that
/// points at a token outside it brings that token along, and a whole copy of Mzizi's sheet gets
/// every token it does not have yet.
pub fn changes(css: &str, themes: &Themes, known: &BTreeSet<String>) -> Vec<Change> {
    let line = |at: usize| css[..at].matches('\n').count() + 1;
    let all = declarations(css);
    let mut out = Vec::new();
    for d in &all {
        let Some(token) = themes.get(d.theme).and_then(|t| t.get(&d.name)) else {
            continue;
        };
        let here = plain(&css[d.value.clone()]);
        if here != plain(&token.now) && token.was.iter().any(|w| plain(w) == here) {
            out.push(Change {
                line: line(d.value.start),
                name: d.name.clone(),
                from: Some(css[d.value.clone()].to_string()),
                to: token.now.clone(),
                at: d.value.clone(),
            });
        }
    }
    let mut needed = BTreeSet::new();
    let mut queue: Vec<String> = out.iter().map(|c| c.to.clone()).collect();
    while let Some(value) = queue.pop() {
        for m in VAR.captures_iter(&value) {
            if known.contains(&m[1]) || !needed.insert(m[1].to_string()) {
                continue;
            }
            queue.extend(
                themes
                    .values()
                    .filter_map(|t| t.get(&m[1]))
                    .map(|t| t.now.clone()),
            );
        }
    }
    let whole = is_whole_copy(css, themes);
    for (theme, tokens) in themes {
        let Some(first) = all.iter().find(|d| d.theme == theme) else {
            continue;
        };
        let here: BTreeSet<&str> = all
            .iter()
            .filter(|d| d.theme == theme)
            .map(|d| d.name.as_str())
            .collect();
        for name in tokens
            .keys()
            .filter(|n| needed.contains(*n) || whole && !here.contains(n.as_str()))
        {
            out.push(Change {
                line: line(first.start),
                name: name.clone(),
                from: None,
                to: tokens[name].now.clone(),
                at: first.start..first.start,
            });
        }
    }
    out
}

/// `css` with the changes made, and everything else as it was.
pub fn apply(css: &str, changes: &[Change]) -> String {
    let mut sorted: Vec<&Change> = changes.iter().collect();
    sorted.sort_by_key(|c| (c.at.start, c.from.is_some()));
    let (mut out, mut at) = (String::with_capacity(css.len()), 0);
    for c in sorted {
        out.push_str(&css[at..c.at.start]);
        match c.from {
            Some(_) => out.push_str(&c.to),
            None => out.push_str(&format!("{}: {};\n  ", c.name, c.to)),
        }
        at = c.at.end;
    }
    out.push_str(&css[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn themes() -> Themes {
        serde_json::from_value(serde_json::json!({
            "light": {"--background": {"now": "var(--base)", "was": ["#faf9f5"]},
                      "--base": {"now": "#f3f2ee", "was": []}},
            "dark": {"--background": {"now": "var(--base)", "was": ["#0a0a0a"]},
                     "--base": {"now": "#101010", "was": []}},
            "theme": {}
        }))
        .unwrap()
    }

    #[test]
    fn an_old_value_is_replaced_in_its_own_theme_and_brings_what_it_points_at() {
        let css = "/* ; } */\n:root {\n  --background: #FAF9F5; /* paper */\n  --mine: red;\n}\n.dark {\n  --background: #0a0a0a;\n}\n[data-brand=\"x\"] {\n  --background: #faf9f5;\n}\n";
        let found = changes(css, &themes(), &defined(css));
        assert_eq!(found[0].line, 3);
        let new = apply(css, &found);
        assert_eq!(
            new,
            "/* ; } */\n:root {\n  --base: #f3f2ee;\n  --background: var(--base); /* paper */\n  --mine: red;\n}\n.dark {\n  --base: #101010;\n  --background: var(--base);\n}\n[data-brand=\"x\"] {\n  --background: #faf9f5;\n}\n"
        );
        assert!(
            changes(&new, &themes(), &defined(&new)).is_empty(),
            "a second run finds nothing"
        );
    }

    #[test]
    fn a_value_mzizi_never_had_is_the_projects_own() {
        let css = ":root { --background: #123456 }";
        assert!(changes(css, &themes(), &defined(css)).is_empty());
    }

    #[test]
    fn a_sheet_with_many_tokens_of_its_own_is_not_a_copy_of_mzizis() {
        let own = ":root { --background: #faf9f5; --a: 1; --b: 2; --c: 3; --d: 4 }";
        assert!(!is_whole_copy(own, &themes()));
        assert!(is_whole_copy(
            ":root { --background: #faf9f5; --base: #fff }",
            &themes()
        ));
    }

    #[test]
    fn a_dark_query_is_dark_and_a_data_url_does_not_end_a_declaration() {
        let css = "@media (prefers-color-scheme: dark) { :root { --i: url(\"a;b}\"); --background: #0a0a0a } }";
        let found = changes(css, &themes(), &defined(css));
        assert!(apply(css, &found).contains("--background: var(--base) } }"));
    }
}
