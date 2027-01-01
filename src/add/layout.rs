//! Where a React project keeps its code. The registry's `.tsx` files import each other through
//! `@/`, so a file has to land where that alias points: `src/components/ui/button.tsx` in a
//! project whose `tsconfig.json` says `"@/*": ["./src/*"]`.

use std::path::Path;

use super::target::Target;
use crate::pathsafe::is_plain_relative;

/// The folders the registry's React files install into, relative to the alias.
pub const ALIASED: [&str; 4] = ["components/", "lib/", "hooks/", "styles/"];

/// JSON with comments and trailing commas, as `tsconfig.json` allows.
fn parse_jsonc(text: &str) -> Option<serde_json::Value> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' if in_string => {
                out.push(c);
                out.extend(chars.next());
            }
            '"' => {
                in_string = !in_string;
                out.push(c);
            }
            '/' if !in_string && chars.peek() == Some(&'/') => {
                while chars.peek().is_some_and(|c| *c != '\n') {
                    chars.next();
                }
            }
            '/' if !in_string && chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            '}' | ']' if !in_string => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.truncate(kept - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    serde_json::from_str(&out).ok()
}

/// The folder `@/` stands for, as `""` (the root) or `"src/"`.
pub fn alias_dir(root: &Path) -> String {
    for name in ["tsconfig.json", "jsconfig.json", "tsconfig.app.json"] {
        let Some(config) = std::fs::read_to_string(root.join(name))
            .ok()
            .and_then(|t| parse_jsonc(&t))
        else {
            continue;
        };
        let options = &config["compilerOptions"];
        let Some(first) = options["paths"]["@/*"][0].as_str() else {
            continue;
        };
        let base = options["baseUrl"].as_str().unwrap_or(".");
        let joined = format!("{base}/{}", first.trim_end_matches('*'));
        let dir: Vec<&str> = joined
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        let dir = dir.join("/");
        if dir.is_empty() {
            return String::new();
        }
        if is_plain_relative(&dir) && root.join(&dir).is_dir() {
            return format!("{dir}/");
        }
    }
    String::new()
}

/// Where a file that the registry places at `rel` belongs in this project.
pub fn place(root: &Path, target: Target, alias: &str, rel: &str) -> String {
    if rel == "app/globals.css" {
        // A Next.js path. An Astro project has no `app/`, and some Next projects keep it in `src/`.
        if target == Target::Astro || root.join("src/pages").is_dir() && !root.join("app").is_dir()
        {
            return "src/styles/globals.css".into();
        }
        if root.join("src/app").is_dir() {
            return "src/app/globals.css".into();
        }
    }
    if target == Target::Tsx && ALIASED.iter().any(|p| rel.starts_with(p)) {
        return format!("{alias}{rel}");
    }
    rel.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn project(tsconfig: &str, dirs: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("tsconfig.json"), tsconfig).unwrap();
        for dir in dirs {
            fs::create_dir_all(d.path().join(dir)).unwrap();
        }
        d
    }

    #[test]
    fn follows_the_alias_into_src_through_comments_and_trailing_commas() {
        let d = project(
            "{\n  // the alias\n  \"compilerOptions\": {\n    /* paths */ \"paths\": { \"@/*\": [\"./src/*\",], },\n  },\n}",
            &["src"],
        );
        let alias = alias_dir(d.path());
        assert_eq!(alias, "src/");
        assert_eq!(
            place(d.path(), Target::Tsx, &alias, "components/ui/button.tsx"),
            "src/components/ui/button.tsx"
        );
        assert_eq!(
            place(d.path(), Target::Tsx, &alias, "public/favicon.svg"),
            "public/favicon.svg"
        );
        assert_eq!(
            place(
                d.path(),
                Target::Astro,
                &alias,
                "src/components/mzizi/a.astro"
            ),
            "src/components/mzizi/a.astro"
        );
    }

    #[test]
    fn stays_at_the_root_without_an_alias_or_when_it_leaves_the_project() {
        for paths in [r#"{"@/*":["./*"]}"#, r#"{"@/*":["../shared/*"]}"#, "{}"] {
            let d = project(
                &format!("{{\"compilerOptions\":{{\"paths\":{paths}}}}}"),
                &[],
            );
            assert_eq!(alias_dir(d.path()), "", "{paths}");
        }
    }

    #[test]
    fn a_comment_marker_inside_a_string_is_kept() {
        assert_eq!(
            parse_jsonc(r#"{"a":"https://x/*y*/"}"#).unwrap()["a"],
            "https://x/*y*/"
        );
    }

    #[test]
    fn the_next_stylesheet_path_is_translated_for_an_astro_project() {
        let d = project("{}", &["src/app"]);
        assert_eq!(
            place(d.path(), Target::Astro, "", "app/globals.css"),
            "src/styles/globals.css"
        );
        assert_eq!(
            place(d.path(), Target::Tsx, "", "app/globals.css"),
            "src/app/globals.css"
        );
    }
}
