//! `mz update` against an in-memory registry: what it finds, what it changes and what it keeps.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use mzizi_cli::add::lock::fingerprint;
use mzizi_cli::add::registry::{Fetch, Response};
use mzizi_cli::update::cmd_update_with;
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

const OLD: &str = "export const Card = 'old'\n";
const NEW: &str = "import { edge } from '@/lib/edge'\nexport const Card = 'new'\n";

fn part(name: &str, target: &str, content: &str, deps: &[&str]) -> (String, Value) {
    let deps: Vec<String> = deps
        .iter()
        .map(|d| format!("https://api.mzizi.dev/v1/ui/{d}"))
        .collect();
    (
        format!("ui/{name}"),
        json!({"name": name, "type": "registry:ui", "registryDependencies": deps, "dependencies": ["clsx"],
               "files": [{"path": target, "type": "registry:ui", "target": target, "content": content}]}),
    )
}
fn registry() -> Registry {
    let data = json!({
        "format": 1, "through": "5.0.0",
        "past": {"card.tsx": [fingerprint(OLD.as_bytes())], "index.tsx": [fingerprint(b"old icons"), fingerprint(b"old b")]},
        "installed": {"lib/icons/index.tsx": "icons", "lib/two/index.tsx": "two-a"},
        "shared": {"lib/two/index.tsx": {fingerprint(b"old b"): "two-b"}},
        "tokens": {
            "light": {"--background": {"now": "#f3f2ee", "was": ["#faf9f5"]},
                      "--mineral-cobalt": {"now": "#0047ab", "was": []}},
            "dark": {}, "theme": {}},
        "retired": {"--spacing-xs": "--space-xs"},
        "banned": [{"id": "side-edge", "pattern": "border-l-4", "why": "a thick edge", "instead": "ring-1"}],
        "renames": {"nyuchi-card": "card"},
    });
    Registry(HashMap::from([
        part(
            "mzizi-updates",
            "mzizi-updates.json",
            &data.to_string(),
            &[],
        ),
        part("card", "components/ui/card.tsx", NEW, &["edge"]),
        part("icons", "lib/icons/index.tsx", "new icons", &[]),
        part("two-a", "lib/two/index.tsx", "new a", &[]),
        part("two-b", "lib/two/index.tsx", "new b", &[]),
        (
            "https://crates.io/api/v1/crates/mzizi-roots".to_string(),
            json!({"crate": {"max_stable_version": "0.29.0"}, "versions": []}),
        ),
        part("edge", "lib/edge.ts", "export const edge = ''", &[]),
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
    let result = cmd_update_with(&args, &mut io, &registry()).map_err(|e| match e {
        CliError::Msg(m) => m,
        CliError::CheckFailed => "check failed".into(),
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
const PACKAGE: (&str, &str) = ("package.json", r#"{"dependencies":{"react":"19"}}"#);

#[test]
fn an_old_part_is_shown_first_and_replaced_only_when_asked() {
    // A formatter has been over it, and there is no mz.lock: it is still Mzizi's own.
    let d = project(&[
        PACKAGE,
        ("components/ui/card.tsx", "export const Card = \"old\";\n"),
    ]);
    let (out, result) = run(d.path(), &[]);
    result.unwrap();
    assert!(out.contains("components/ui/card.tsx  (+2 -1)"), "{out}");
    assert!(
        out.contains("lib/edge.ts") && out.contains("Nothing was written"),
        "{out}"
    );
    assert!(read(&d, "components/ui/card.tsx").contains("old"));
    assert!(!d.path().join("mz.lock").exists());

    let (out, result) = run(d.path(), &["--write"]);
    result.unwrap();
    assert_eq!(read(&d, "components/ui/card.tsx"), NEW);
    read(&d, "lib/edge.ts");
    assert!(read(&d, "mz.lock").contains("components/ui/card.tsx"));
    assert!(out.contains("npm install clsx"), "{out}");
    let (out, _) = run(d.path(), &["--check"]);
    assert!(out.contains("Everything here is Mzizi's newest."), "{out}");
}

#[test]
fn a_part_a_person_changed_is_named_and_kept() {
    let lock = json!({"version": 1, "files": {"components/ui/card.tsx":
        {"part": "card", "type": "tsx", "fingerprint": fingerprint(OLD.as_bytes())}}});
    let mine = "export const Card = 'mine'\n";
    let d = project(&[
        PACKAGE,
        ("components/ui/card.tsx", mine),
        ("mz.lock", &lock.to_string()),
    ]);
    let (out, result) = run(d.path(), &["--write"]);
    result.unwrap();
    assert!(out.contains("1 file was changed here"), "{out}");
    assert!(out.contains("card.tsx  (Mzizi has a newer one)"), "{out}");
    assert_eq!(read(&d, "components/ui/card.tsx"), mine);
    assert!(
        !d.path().join("lib/edge.ts").exists(),
        "nothing comes along for a part that stays"
    );
}

#[test]
fn a_file_that_only_shares_a_name_is_left_alone() {
    let d = project(&[
        PACKAGE,
        ("components/ui/card.tsx", "// shadcn's\n"),
        ("app/card.tsx", OLD),
    ]);
    let (out, result) = run(d.path(), &["--write"]);
    result.unwrap();
    assert!(out.contains("no version Mzizi released"), "{out}");
    assert_eq!(read(&d, "components/ui/card.tsx"), "// shadcn's\n");
    assert_eq!(
        read(&d, "app/card.tsx"),
        OLD,
        "not a folder Mzizi installs into"
    );
}

#[test]
fn old_values_change_and_a_style_that_is_not_allowed_is_for_a_person() {
    let css =
        ":root {\n  --mineral-cobalt: #0047ab;\n  --background: #faf9f5;\n  --mine: 1px;\n}\n";
    let page = "<p class=\"border-l-4\" style=\"margin: var(--spacing-xs)\">\n";
    let d = project(&[
        PACKAGE,
        ("app/globals.css", css),
        ("app/page.tsx", page),
        ("lib/nyuchi-card.tsx", ""),
    ]);
    let (out, result) = run(d.path(), &["--check"]);
    assert_eq!(result.unwrap_err(), "check failed");
    for part in [
        "3  --background: #faf9f5 -> #f3f2ee",
        "app/page.tsx:1  a thick edge. Use ring-1",
        "app/page.tsx:1  --spacing-xs is gone. Use --space-xs",
        "nyuchi-card is now card",
    ] {
        assert!(out.contains(part), "{part}: {out}");
    }
    run(d.path(), &["--write"]).1.unwrap();
    assert_eq!(
        read(&d, "app/globals.css"),
        css.replace("#faf9f5", "#f3f2ee")
    );
    assert_eq!(read(&d, "app/page.tsx"), page);
}

#[test]
fn a_name_that_is_not_here_and_an_unknown_flag_are_usage_errors() {
    let d = project(&[PACKAGE]);
    assert!(
        run(d.path(), &["card"])
            .1
            .unwrap_err()
            .contains("mz add card")
    );
    assert!(
        run(d.path(), &["--force"])
            .1
            .unwrap_err()
            .contains("--force")
    );
}

#[test]
fn a_part_that_lands_under_another_name_is_found() {
    let d = project(&[
        PACKAGE,
        (
            "tsconfig.json",
            r#"{"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
        ),
        ("src/lib/icons/index.tsx", "old icons"),
        ("src/lib/other/index.tsx", "old icons"),
        // Two parts land here, and this file is the second one's.
        ("src/lib/two/index.tsx", "old b"),
    ]);
    run(d.path(), &["--write"]).1.unwrap();
    assert_eq!(read(&d, "src/lib/icons/index.tsx"), "new icons");
    assert_eq!(read(&d, "src/lib/other/index.tsx"), "old icons");
    assert_eq!(read(&d, "src/lib/two/index.tsx"), "new b");
}

#[test]
fn an_old_crate_is_named_with_the_command_that_brings_the_newest() {
    let d = project(&[("Cargo.toml", "[dependencies]\nmzizi-roots = \"0.20\"\n")]);
    let (out, result) = run(d.path(), &["--check"]);
    assert_eq!(result.unwrap_err(), "check failed");
    assert!(
        out.contains("mzizi-roots 0.20 (newest 0.29.0):  cargo add mzizi-roots@0.29.0"),
        "{out}"
    );
    let lock = "[[package]]\nname = \"mzizi-roots\"\nversion = \"0.29.0\"\n";
    let d = project(&[
        ("Cargo.toml", "[dependencies]\nmzizi-roots = \"0.29\"\n"),
        ("Cargo.lock", lock),
    ]);
    let (out, result) = run(d.path(), &["--check"]);
    result.unwrap();
    assert!(out.contains("Everything here is Mzizi's newest."), "{out}");
}

#[test]
fn a_folder_that_is_no_project_is_an_error() {
    let d = project(&[("notes.md", "")]);
    assert!(
        run(d.path(), &["--check"])
            .1
            .unwrap_err()
            .contains("no project here")
    );
}

#[test]
fn a_note_above_a_part_is_not_a_change_and_it_stays() {
    for note in [
        "// Mzizi `card`, release 4.71.0.\n// Do not edit here.\n\n",
        "/**\n * From Mzizi.\n */\n",
    ] {
        let d = project(&[PACKAGE, ("components/ui/card.tsx", &format!("{note}{OLD}"))]);
        let (out, result) = run(d.path(), &[]);
        result.unwrap();
        assert!(out.contains("your note at the top stays"), "{out}");
        run(d.path(), &["--write"]).1.unwrap();
        assert_eq!(read(&d, "components/ui/card.tsx"), format!("{note}{NEW}"));
        let (out, result) = run(d.path(), &["--check"]);
        result.unwrap();
        assert!(out.contains("Everything here is Mzizi's newest."), "{out}");
    }
    // A note does not hide a change below it.
    let d = project(&[
        PACKAGE,
        (
            "components/ui/card.tsx",
            "// Mzizi card\nexport const Card = 'mine'\n",
        ),
    ]);
    let (out, _) = run(d.path(), &["--write"]);
    assert!(out.contains("mz add <name> --overwrite"), "{out}");
    assert!(read(&d, "components/ui/card.tsx").contains("mine"));
}
