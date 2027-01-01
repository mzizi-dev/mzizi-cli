//! The stylesheets that come with a part. They land in one folder, `styles/mzizi/`, with an
//! `index.css` that `mz` keeps: the app loads that one file, once, and every later `mz add` is
//! already in it.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use super::classes;
use super::registry::Fetch;
use super::target::Target;

/// Mzizi's values, for a project that has none.
pub const TOKENS: &str = "mzizi-tokens-styles";
/// The same values with their Tailwind names, for a project that uses Tailwind.
pub const TAILWIND: &str = "mzizi-tailwind-styles";

/// Build output, dependencies and caches: never the project's own source.
const SKIP_DIRS: [&str; 14] = [
    "node_modules",
    "dist",
    "build",
    "out",
    "target",
    "coverage",
    "vendor",
    ".git",
    ".next",
    ".astro",
    ".vercel",
    ".wrangler",
    ".turbo",
    ".cache",
];

/// The project's own files with one of `extensions`, as relative paths, sorted. Links are not
/// followed.
pub fn sources(root: &Path, extensions: &[&str]) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, extensions: &[&str], out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let (Ok(kind), name) = (entry.file_type(), entry.file_name()) else {
                continue;
            };
            let name = name.to_string_lossy();
            let path: PathBuf = entry.path();
            if kind.is_dir() && !SKIP_DIRS.contains(&name.as_ref()) {
                walk(root, &path, extensions, out);
            } else if kind.is_file()
                && name
                    .rsplit_once('.')
                    .is_some_and(|(_, e)| extensions.contains(&e))
                && let Ok(rel) = path.strip_prefix(root)
            {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, extensions, &mut out);
    out.sort();
    out
}

/// A package stylesheet that carries every value. A brand overlay or one look does not.
static FULL_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"@import\s+(?:url\()?["']@bundu/(?:ui|identity)/styles/(?:tokens|theme|globals)\.css"#,
    )
    .expect("static pattern")
});
/// The palette, and a value the parts draw with. A palette alone has no surface, text or space.
static PALETTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"--(?:color|mineral)-cobalt\s*:").expect("static pattern"));
static SURFACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"--background\s*:").expect("static pattern"));
static COMMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/").expect("static pattern"));

/// Where this project already has all of Mzizi's values, if it does. `mz`'s own folder does not
/// count, and neither does a stylesheet with only some of them.
pub fn own_tokens(root: &Path) -> Option<String> {
    sources(root, &["css"])
        .into_iter()
        .filter(|p| !is_ours(p))
        .find(|p| {
            std::fs::read_to_string(root.join(p)).is_ok_and(|text| {
                let text = COMMENT.replace_all(&text, "");
                FULL_IMPORT.is_match(&text) || PALETTE.is_match(&text) && SURFACE.is_match(&text)
            })
        })
}

/// True for a file in the folder `mz` keeps.
pub fn is_ours(path: &str) -> bool {
    path.starts_with("styles/mzizi/") || path.contains("/styles/mzizi/")
}

/// True when the project builds its styles with Tailwind.
pub fn uses_tailwind(root: &Path) -> bool {
    std::fs::read_to_string(root.join("package.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|p| {
            ["dependencies", "devDependencies"]
                .iter()
                .any(|k| p[k].get("tailwindcss").is_some())
        })
}

/// The stylesheet folder for a type, before the project's alias is applied.
pub fn folder(target: Target) -> Option<&'static str> {
    match target {
        Target::Tsx => Some("styles/mzizi"),
        Target::Astro => Some("src/styles/mzizi"),
        _ => None,
    }
}

/// `index.css` for these sheets: values first, then the floor, then the look.
pub fn index(sheets: &[String]) -> String {
    let rank = |s: &String| match s.as_str() {
        "tokens.css" | "mzizi-tailwind.css" => 0,
        "floor.css" | classes::SHEET => 1,
        "mzizi-theme.css" => 2,
        _ => 3,
    };
    let mut sorted: Vec<&String> = sheets.iter().filter(|s| *s != "index.css").collect();
    sorted.sort_by_key(|s| (rank(s), (*s).clone()));
    sorted.dedup();
    let mut out = String::from(
        "/* Kept by `mz add`: every Mzizi stylesheet in this folder. Load this one file, once. */\n",
    );
    for s in sorted {
        out.push_str(&format!("@import \"./{s}\";\n"));
    }
    out
}

/// Bring the two stylesheets `mz` keeps itself up to date: the classes the parts use, and
/// `index.css`. Returns the index's path, or `None` when the project has no Mzizi stylesheet.
pub fn keep(
    root: &Path,
    target: Target,
    alias: &str,
    fetch: &dyn Fetch,
) -> Result<Option<String>, String> {
    let Some(folder) = folder(target) else {
        return Ok(None);
    };
    let folder = format!("{alias}{folder}");
    if let Some(text) = classes::sheet_for(root, target, fetch)? {
        crate::pathsafe::safe_write(
            root,
            &format!("{folder}/{}", classes::SHEET),
            text.as_bytes(),
        )?;
    }
    let sheets = present(root, &folder);
    if sheets.is_empty() {
        return Ok(None);
    }
    let (path, text) = (format!("{folder}/index.css"), index(&sheets));
    if std::fs::read_to_string(root.join(&path)).ok().as_deref() != Some(text.as_str()) {
        crate::pathsafe::safe_write(root, &path, text.as_bytes())?;
    }
    Ok(Some(path))
}

/// The sheets already in `folder`.
pub fn present(root: &Path, folder: &str) -> Vec<String> {
    std::fs::read_dir(root.join(folder))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".css"))
        .collect()
}

/// True when something in the project already loads the index.
pub fn is_loaded(root: &Path) -> bool {
    sources(
        root,
        &[
            "css", "tsx", "ts", "jsx", "js", "mjs", "astro", "html", "vue",
        ],
    )
    .iter()
    .any(|p| std::fs::read_to_string(root.join(p)).is_ok_and(|t| t.contains("mzizi/index.css")))
}

/// What to add, and where, so that the styles load.
pub fn how_to_load(root: &Path, index_path: &str) -> String {
    const GLOBALS: [&str; 8] = [
        "app/globals.css",
        "src/app/globals.css",
        "src/styles/global.css",
        "src/styles/globals.css",
        "styles/globals.css",
        "src/index.css",
        "src/App.css",
        "src/global.css",
    ];
    match GLOBALS.iter().find(|g| root.join(g).is_file()) {
        Some(global) => format!(
            "In {global}, with the other imports at the top:\n  @import \"{}\";",
            relative(global, index_path)
        ),
        // Astro: a layout and a page are both one folder inside `src/`.
        None if index_path.starts_with("src/") && root.join("src/pages").is_dir() => format!(
            "At the top of the layout your pages share (or of each page), in src/layouts/ or src/pages/:\n  import \"{}\";",
            relative("src/layouts/x", index_path)
        ),
        None => format!(
            "In your app's first page or layout:\n  import \"{index_path}\";  (as a path from that file)"
        ),
    }
}

/// `to` as an import written in the file `from`.
fn relative(from: &str, to: &str) -> String {
    let (from, to): (Vec<&str>, Vec<&str>) = (from.split('/').collect(), to.split('/').collect());
    let dirs = &from[..from.len() - 1];
    let shared = dirs.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = dirs.len() - shared;
    let lead = if up == 0 {
        "./".into()
    } else {
        "../".repeat(up)
    };
    format!("{lead}{}", to[shared..].join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn the_index_puts_values_first_and_lists_each_sheet_once() {
        let s = [
            "mzizi-chat.css",
            "mzizi-theme.css",
            "index.css",
            "floor.css",
            "tokens.css",
        ]
        .map(String::from);
        let imports: Vec<String> = index(&s).lines().skip(1).map(String::from).collect();
        assert_eq!(
            imports,
            [
                "@import \"./tokens.css\";",
                "@import \"./floor.css\";",
                "@import \"./mzizi-theme.css\";",
                "@import \"./mzizi-chat.css\";"
            ]
        );
    }

    #[test]
    fn finds_tokens_the_project_already_has_but_not_its_dependencies_or_mz_own() {
        let d = tempfile::tempdir().unwrap();
        for (p, t) in [
            ("node_modules/x/a.css", ":root{--color-cobalt: #000}"),
            ("styles/mzizi/tokens.css", ":root{--color-cobalt: #000}"),
        ] {
            fs::create_dir_all(d.path().join(p).parent().unwrap()).unwrap();
            fs::write(d.path().join(p), t).unwrap();
        }
        assert_eq!(own_tokens(d.path()), None);
        fs::write(
            d.path().join("app.css"),
            "@import \"@bundu/ui/styles/globals.css\";",
        )
        .unwrap();
        assert_eq!(own_tokens(d.path()).as_deref(), Some("app.css"));
    }

    #[test]
    fn an_import_is_written_from_the_stylesheet_that_holds_it() {
        assert_eq!(
            relative("app/globals.css", "styles/mzizi/index.css"),
            "../styles/mzizi/index.css"
        );
        assert_eq!(
            relative("src/app/globals.css", "src/styles/mzizi/index.css"),
            "../styles/mzizi/index.css"
        );
        assert_eq!(
            relative("src/styles/global.css", "src/styles/mzizi/index.css"),
            "./mzizi/index.css"
        );
    }
}
