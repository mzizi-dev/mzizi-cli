//! `mz add <set>`: one plan for every part, its stylesheets, and the record. No network.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use mzizi_cli::add::cmd_add_with;
use mzizi_cli::add::registry::{Fetch, Response};
use mzizi_cli::{CliError, Env, Io};
use serde_json::{Value, json};

struct Registry(HashMap<String, Value>);
impl Fetch for Registry {
    fn get(&self, url: &str, _ua: &str, _t: Duration) -> Result<Response, String> {
        let key = url.strip_prefix("https://api.mzizi.dev/v1/").unwrap_or(url);
        Ok(match self.0.get(key) {
            Some(doc) => Response {
                status: 200,
                body: doc.to_string(),
            },
            None => Response {
                status: 404,
                body: "{}".into(),
            },
        })
    }
}

fn urls(route: &str, deps: &[&str]) -> Vec<String> {
    deps.iter()
        .map(|d| format!("https://api.mzizi.dev/v1/{route}/{d}"))
        .collect()
}
fn item(route: &str, name: &str, target: &str, content: &str, deps: &[&str]) -> (String, Value) {
    (
        format!("{route}/{name}"),
        json!({"name": name, "type": "registry:ui", "target": route, "registryDependencies": urls(route, deps),
               "files": [{"path": format!("components/registry/{}", target.rsplit('/').next().unwrap()),
                          "type": "registry:ui", "target": target, "content": content}]}),
    )
}

/// A set of two: `card` is in both languages, `words` in React only.
fn registry() -> Registry {
    Registry(HashMap::from([
        (
            "ui/profile".to_string(),
            json!({"name": "profile", "type": "registry:block", "categories": ["sets"], "files": [],
                   "registryDependencies": urls("ui", &["card", "words"])}),
        ),
        item(
            "ui",
            "card",
            "components/ui/card.tsx",
            "// card",
            &["profile-styles"],
        ),
        item("ui", "words", "components/ui/words.tsx", "// words", &[]),
        item(
            "ui",
            "profile-styles",
            "styles/mzizi/profile.css",
            ".p{}",
            &["mzizi-tokens-styles"],
        ),
        item(
            "ui",
            "mzizi-tokens-styles",
            "styles/mzizi/tokens.css",
            ":root{}",
            &[],
        ),
        item(
            "ui",
            "mzizi-tailwind-styles",
            "styles/mzizi/mzizi-tailwind.css",
            "@theme{}",
            &[],
        ),
        (
            "ui/mzizi-classes".to_string(),
            json!({"name": "mzizi-classes", "files": [{"path": "c.json", "content": json!({
                "format": 1, "reset": "", "values": {}, "properties": {}, "keyframes": {},
                "rules": [["flex", ".flex{display:flex}"], ["grid", ".grid{display:grid}"]]
            }).to_string()}]}),
        ),
        (
            "ui/payments".to_string(),
            json!({"name": "payments", "categories": ["sets"], "files": [],
                   "registryDependencies": urls("ui", &["status", "receipt"])}),
        ),
        (
            "https://crates.io/api/v1/crates/mzizi-roots".to_string(),
            json!({"crate": {"max_stable_version": "0.30.0"}, "versions": []}),
        ),
        (
            "rs/status".to_string(),
            json!({"name": "status", "crate": {"name": "mzizi-roots", "registry": "crates.io"},
                   "files": [{"path": "status.rs", "type": "registry:rust", "content": ""}]}),
        ),
        item(
            "ui",
            "row",
            "components/ui/row.tsx",
            "<p className=\"flex\" />",
            &[],
        ),
        item(
            "astro",
            "card",
            "src/components/mzizi/card.astro",
            "<p/>",
            &["profile-styles"],
        ),
        item(
            "astro",
            "profile-styles",
            "src/styles/mzizi/profile.css",
            ".p{}",
            &["mzizi-tokens-styles"],
        ),
        item(
            "astro",
            "mzizi-tokens-styles",
            "src/styles/mzizi/tokens.css",
            ":root{}",
            &[],
        ),
    ]))
}

fn run(dir: &Path, args: &[&str]) -> (String, Result<(), String>) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut io = Io {
        out: &mut out,
        err: &mut err,
        cwd: dir.to_path_buf(),
        env: Env::default(),
    };
    let result = cmd_add_with(&args, &mut io, &registry()).map_err(|e| match e {
        CliError::Msg(m) => m,
        _ => "failed".into(),
    });
    (String::from_utf8(out).unwrap(), result)
}
fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let to = d.path().join(path);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::write(to, text).unwrap();
    }
    d
}
fn read(d: &tempfile::TempDir, path: &str) -> String {
    fs::read_to_string(d.path().join(path)).unwrap_or_else(|_| panic!("{path} is not there"))
}
const REACT: (&str, &str) = ("package.json", r#"{"dependencies":{"react":"19"}}"#);
const ASTRO: [(&str, &str); 2] = [("astro.config.mjs", ""), ("src/pages/index.astro", "")];

#[test]
fn an_astro_project_gets_the_parts_astro_has_and_is_told_about_the_rest() {
    let d = project(&ASTRO);
    let (out, result) = run(d.path(), &["profile"]);
    result.unwrap();
    assert_eq!(read(&d, "src/components/mzizi/card.astro"), "<p/>");
    assert!(
        out.contains("Not ready for an Astro project yet, so left out: words"),
        "{out}"
    );
    assert!(
        out.contains("import \"../styles/mzizi/index.css\";"),
        "{out}"
    );
    let index = read(&d, "src/styles/mzizi/index.css");
    assert!(
        index.find("tokens.css").unwrap() < index.find("profile.css").unwrap(),
        "{index}"
    );
}

#[test]
fn files_land_under_the_folder_the_projects_alias_points_at() {
    let tsconfig =
        "{\n  // the app\n  \"compilerOptions\": {\"paths\": {\"@/*\": [\"./src/*\"]},},\n}";
    let d = project(&[REACT, ("tsconfig.json", tsconfig), ("src/main.tsx", "")]);
    run(d.path(), &["profile"]).1.unwrap();
    read(&d, "src/components/ui/card.tsx");
    read(&d, "src/components/ui/words.tsx");
    read(&d, "src/styles/mzizi/index.css");
    assert!(!d.path().join("components").exists());
}

#[test]
fn a_tailwind_project_gets_the_tailwind_values_and_not_the_plain_ones() {
    let d = project(&[(
        "package.json",
        r#"{"dependencies":{"react":"19"},"devDependencies":{"tailwindcss":"4"}}"#,
    )]);
    run(d.path(), &["card"]).1.unwrap();
    read(&d, "styles/mzizi/mzizi-tailwind.css");
    assert!(!d.path().join("styles/mzizi/tokens.css").exists());
}

#[test]
fn a_project_with_its_own_values_keeps_them() {
    let d = project(&[
        REACT,
        (
            "app/globals.css",
            ":root{--color-cobalt: #0047ab; --background: #fff}",
        ),
    ]);
    let (out, result) = run(d.path(), &["profile"]);
    result.unwrap();
    assert!(!d.path().join("styles/mzizi/tokens.css").exists());
    read(&d, "styles/mzizi/profile.css");
    assert!(out.contains("already, in app/globals.css"), "{out}");
    assert!(out.contains("In app/globals.css"), "{out}");
}

#[test]
fn a_brand_overlay_or_a_palette_is_not_the_values() {
    for css in [
        "@import \"@bundu/ui/styles/brand-nyuchi.css\";",
        "@import '@bundu/identity/styles/mzizi-profile.css';",
        "@theme { --color-cobalt: #0047ab }",
        "/* @import \"@bundu/ui/styles/theme.css\"; */",
    ] {
        let d = project(&[REACT, ("app/globals.css", css)]);
        run(d.path(), &["profile"]).1.unwrap();
        assert!(d.path().join("styles/mzizi/tokens.css").exists(), "{css}");
    }
    for css in [
        "@import \"@bundu/ui/styles/theme.css\";",
        "@import url('@bundu/identity/styles/tokens.css');",
    ] {
        let d = project(&[REACT, ("app/globals.css", css)]);
        run(d.path(), &["profile"]).1.unwrap();
        assert!(!d.path().join("styles/mzizi/tokens.css").exists(), "{css}");
    }
}

#[test]
fn a_second_run_changes_nothing_and_an_edit_is_kept() {
    let d = project(&[REACT]);
    run(d.path(), &["profile"]).1.unwrap();
    let lock = read(&d, "mz.lock");
    fs::write(d.path().join("components/ui/card.tsx"), "// mine").unwrap();
    let (out, result) = run(d.path(), &["profile"]);
    result.unwrap();
    assert!(out.contains("Wrote 0 file(s)"), "{out}");
    assert_eq!(read(&d, "components/ui/card.tsx"), "// mine");
    assert_eq!(
        read(&d, "mz.lock"),
        lock,
        "the record still has the file as Mzizi wrote it"
    );
}

#[test]
fn a_project_without_tailwind_gets_the_styles_of_the_classes_its_parts_use() {
    let d = project(&[REACT]);
    let (out, result) = run(d.path(), &["row"]);
    result.unwrap();
    let sheet = read(&d, "styles/mzizi/classes.css");
    assert!(
        sheet.contains(".flex{display:flex}") && !sheet.contains("grid"),
        "{sheet}"
    );
    assert!(read(&d, "styles/mzizi/index.css").contains("./classes.css"));
    assert!(out.contains("styles/mzizi/index.css"), "{out}");

    let tailwind = project(&[(
        "package.json",
        r#"{"dependencies":{"react":"19","tailwindcss":"4"}}"#,
    )]);
    run(tailwind.path(), &["row"]).1.unwrap();
    assert!(!tailwind.path().join("styles/mzizi/classes.css").exists());
}

#[test]
fn a_rust_project_gets_the_crate_and_is_told_where_the_styles_are() {
    let d = project(&[("Cargo.toml", "")]);
    let (out, result) = run(d.path(), &["payments"]);
    result.unwrap();
    assert!(out.contains("cargo add mzizi-roots"), "{out}");
    assert!(
        out.contains("mzizi_roots::styles::for_set(\"payments\")"),
        "{out}"
    );
    assert!(
        out.contains("Not ready for a Rust project yet, so left out: receipt"),
        "{out}"
    );
}

#[test]
fn a_dry_run_writes_nothing() {
    let d = project(&[REACT]);
    run(d.path(), &["profile", "--dry-run"]).1.unwrap();
    assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
}

#[test]
fn a_set_with_no_build_for_the_project_says_which_builds_it_has() {
    let d = project(&[("Cargo.toml", "")]);
    let e = run(d.path(), &["profile"]).1.unwrap_err();
    assert!(
        e.contains("not ready for a Rust project yet")
            && e.contains("--type astro or --type tsx (React)"),
        "{e}"
    );
    assert!(!e.contains("--type mzizi"), "{e}");
    let empty = project(&[]);
    let e = run(empty.path(), &["profile"]).1.unwrap_err();
    assert!(
        e.contains("a set of 2 parts") && e.contains("--type astro"),
        "{e}"
    );
}

#[test]
fn a_rust_project_gets_no_react_files_unless_it_asks_for_them() {
    let d = project(&[("Cargo.toml", "")]);
    for args in [&["row"][..], &["row", "--dry-run"]] {
        let e = run(d.path(), args).1.unwrap_err();
        assert!(
            e.contains("row is not ready for a Rust project yet") && e.contains("--type tsx"),
            "{e}"
        );
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }
    run(d.path(), &["row", "--type", "tsx"]).1.unwrap();
    assert!(d.path().join("components/ui/row.tsx").exists());
}
