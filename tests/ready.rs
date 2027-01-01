//! `mz ready`: which checks a project gets, and what a run says and remembers. The tools are
//! small scripts here, so nothing is installed and nothing reaches the network.

use std::fs;
use std::path::Path;
use std::process::Command;

use mzizi_cli::ready::plan::{Plan, plan};
use tempfile::TempDir;

fn project(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let at = dir.path().join(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, text).unwrap();
    }
    dir
}

/// A project's checks as `name: command`, with the folder where it is not the root.
fn checks(files: &[(&str, &str)]) -> Vec<String> {
    let dir = project(files);
    said(&plan(dir.path()))
}

fn said(plan: &Plan) -> Vec<String> {
    plan.lanes
        .iter()
        .flatten()
        .map(|s| match s.dir.as_str() {
            "" => format!("{}: {}", s.name, s.shown()),
            dir => format!("{}: {} ({dir})", s.name, s.shown()),
        })
        .collect()
}

/// The root's `package.json`, with its packages in place.
fn node(json: &str) -> Vec<String> {
    checks(&[("package.json", json), ("node_modules/.keep", "")])
}

#[test]
fn vite_plus_gets_its_own_commands() {
    assert_eq!(
        node(r#"{"devDependencies": {"vite-plus": "1"}}"#),
        ["check: vp check", "test: vp test --passWithNoTests"]
    );
}

#[test]
fn vite_plus_does_not_check_astro_types_so_astro_does() {
    assert_eq!(
        node(
            r#"{"packageManager": "pnpm@10.1.0", "scripts": {"build": "astro build"},
                "devDependencies": {"vite-plus": "1", "@astrojs/check": "1", "typescript": "6"}}"#
        ),
        [
            "check: vp check",
            "types: astro check",
            "test: vp test --passWithNoTests",
            "build: pnpm run build"
        ]
    );
}

#[test]
fn vite_plus_type_checks_when_its_config_says_so() {
    let files = |config| {
        checks(&[
            (
                "package.json",
                r#"{"devDependencies": {"vite-plus": "1", "typescript": "6"}}"#,
            ),
            ("tsconfig.json", "{}"),
            ("vite.config.ts", config),
            ("node_modules/.keep", ""),
        ])
    };
    let has_tsc = |all: Vec<String>| all.contains(&"types: tsc --noEmit".to_string());
    assert!(has_tsc(files("export default {}")));
    assert!(!has_tsc(files(
        "export default { lint: { options: { typeCheck: true } } }"
    )));
}

#[test]
fn the_scripts_the_shared_workflow_runs_come_first() {
    assert_eq!(
        node(
            r#"{"scripts": {"ci:prepare": "gen", "ci:check": "vp check && tsc", "check": "no",
                "ci:test": "vp test", "test": "no", "ci:build": "vp build", "build": "no"},
                "devDependencies": {"vite-plus": "1"}}"#
        ),
        [
            "prepare: npm run ci:prepare",
            "check: npm run ci:check",
            "test: npm run ci:test",
            "build: npm run ci:build"
        ]
    );
}

#[test]
fn a_project_without_vite_plus_runs_its_own_tools() {
    assert_eq!(
        node(
            r#"{"packageManager": "yarn@4", "scripts": {"lint": "eslint .", "test": "vitest run"},
                "devDependencies": {"prettier": "3", "eslint": "9"}}"#
        ),
        [
            "format: prettier --check .",
            "lint: yarn run lint",
            "test: yarn run test"
        ]
    );
}

#[test]
fn what_a_check_script_covers_is_not_run_twice() {
    assert_eq!(
        node(
            r#"{"scripts": {"check": "npm run lint && npm run typecheck && npm test",
                "lint": "eslint .", "typecheck": "tsc", "test": "vitest run"}}"#
        ),
        ["check: npm run check"]
    );
    // `splint` is not `lint`.
    assert_eq!(
        node(r#"{"scripts": {"check": "splint", "lint": "eslint ."}}"#),
        ["check: npm run check", "lint: npm run lint"]
    );
}

#[test]
fn the_test_script_npm_writes_is_not_a_test() {
    assert!(
        node(r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#).is_empty()
    );
}

#[test]
fn packages_that_are_not_installed_are_the_one_fault() {
    let all = checks(&[
        ("package.json", r#"{"devDependencies": {"vite-plus": "1"}}"#),
        ("pnpm-lock.yaml", ""),
    ]);
    assert_eq!(
        all,
        ["packages: the packages are not installed. Run: pnpm install"]
    );
}

#[test]
fn rust_runs_fmt_clippy_and_test_where_the_workspace_is() {
    assert_eq!(
        checks(&[("crates-rs/Cargo.toml", ""), ("crates-rs/Cargo.lock", "")]),
        [
            "format: cargo fmt --all -- --check (crates-rs)",
            "lint: cargo clippy --workspace --all-targets --locked -- -D warnings (crates-rs)",
            "test: cargo test --workspace --locked (crates-rs)"
        ]
    );
}

#[test]
fn mz_files_and_the_floor_have_their_checks() {
    assert_eq!(
        checks(&[
            ("ui/card.mz", ""),
            ("tests/broken.mz", ""),
            ("src/app.css", ""),
            ("mz.lock", "{}")
        ]),
        [
            "check: mz check ui",
            "contract: mz contract ui",
            "floor: mz floor src"
        ]
    );
}

#[test]
fn what_has_no_checks_here_is_named() {
    let dir = project(&[("py/pyproject.toml", ""), ("go.mod", "")]);
    let p = plan(dir.path());
    assert!(p.lanes.is_empty());
    assert_eq!(p.left_out, ["py/pyproject.toml", "go.mod"]);
}

/// Run `mz ready` in `dir`, and give back whether it passed and everything it said.
fn mz(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_mz"))
        .arg("ready")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

#[test]
fn a_folder_with_nothing_to_check_does_not_pass() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, said) = mz(dir.path(), &[]);
    assert!(!ok && said.contains("nothing to check"), "{said}");
}

#[test]
fn a_check_it_does_not_know_is_an_error() {
    let dir = project(&[("Cargo.toml", "")]);
    for args in [&["--only", "tset"][..], &["--skip"], &["--all"]] {
        let (ok, said) = mz(dir.path(), args);
        assert!(!ok && !said.contains("Ready"), "{args:?}: {said}");
    }
}

#[test]
fn the_list_runs_nothing() {
    let dir = project(&[("Cargo.toml", "not a manifest")]);
    let (ok, said) = mz(dir.path(), &["--list", "--skip", "lint"]);
    assert!(ok && said.contains("cargo fmt"), "{said}");
    assert!(!said.contains("clippy"), "{said}");
}

#[cfg(unix)]
mod runs {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn git(dir: &Path, args: &[&str]) {
        let done = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(done.status.success(), "{args:?}: {done:?}");
    }

    /// A Vite+ project in git whose `vp` is this script.
    fn vite_plus(vp: &str) -> TempDir {
        let dir = project(&[
            ("package.json", r#"{"devDependencies": {"vite-plus": "1"}}"#),
            (".gitignore", "node_modules\nruns\n"),
            ("node_modules/.bin/vp", &format!("#!/bin/sh\n{vp}\n")),
        ]);
        let bin = dir.path().join("node_modules/.bin/vp");
        fs::set_permissions(bin, fs::Permissions::from_mode(0o755)).unwrap();
        git(dir.path(), &["init", "-q"]);
        git(dir.path(), &["add", "-A"]);
        git(dir.path(), &["commit", "-qm", "one"]);
        dir
    }

    fn runs(dir: &Path) -> usize {
        fs::read_to_string(dir.join("runs")).map_or(0, |t| t.lines().count())
    }

    #[test]
    fn a_pass_is_remembered_for_that_commit_alone() {
        let dir = vite_plus("echo $1 >> runs");
        let at = dir.path();
        let (ok, said) = mz(at, &[]);
        assert!(ok && said.contains("Ready: 2 checks passed"), "{said}");
        assert_eq!(runs(at), 2);

        assert!(mz(at, &["--once"]).0);
        assert_eq!(runs(at), 2, "the same commit is not checked again");

        fs::write(at.join("new.ts"), "").unwrap();
        assert!(mz(at, &["--once"]).0);
        assert_eq!(runs(at), 4, "a changed file is");

        git(at, &["add", "-A"]);
        git(at, &["commit", "-qm", "two"]);
        assert!(mz(at, &["--once"]).0);
        assert_eq!(runs(at), 6, "and so is a new commit");
    }

    #[test]
    fn part_of_the_checks_is_not_a_pass() {
        let dir = vite_plus("echo $1 >> runs");
        assert!(mz(dir.path(), &["--only", "check"]).0);
        assert_eq!(runs(dir.path()), 1);
        assert!(mz(dir.path(), &["--once"]).0);
        assert_eq!(runs(dir.path()), 3);
    }

    #[test]
    fn a_failed_check_says_what_it_said_and_the_others_still_run() {
        let dir = vite_plus(r#"[ "$1" = test ] || { echo "src/a.ts: bad"; exit 1; }"#);
        let (ok, said) = mz(dir.path(), &[]);
        assert!(!ok);
        for text in [
            "check failed: vp check",
            "src/a.ts: bad",
            "Not ready: 1 of 2",
            "--fix",
        ] {
            assert!(said.contains(text), "{text} in: {said}");
        }
    }

    #[test]
    fn a_long_failure_is_cut_unless_asked_for() {
        let dir = vite_plus("seq 1 200; exit 1");
        let (_, said) = mz(dir.path(), &["--only", "check"]);
        assert!(
            said.contains("140 lines above") && !said.contains("\n  1\n"),
            "{said}"
        );
        let (_, said) = mz(dir.path(), &["--only", "check", "--verbose"]);
        assert!(said.contains("\n  1\n"), "{said}");
    }

    #[test]
    fn fix_puts_it_right_and_then_checks() {
        let dir = vite_plus(
            r#"[ "$1" = test ] && exit 0
[ "$2" = --fix ] && { touch runs; exit 0; }
[ -f runs ]"#,
        );
        assert!(!mz(dir.path(), &[]).0);
        let (ok, said) = mz(dir.path(), &["--fix"]);
        assert!(ok && said.contains("fixed   vp check --fix"), "{said}");
    }

    #[test]
    fn a_check_that_leaves_files_behind_is_told_and_not_remembered() {
        let dir = vite_plus("echo $1 >> runs; touch left-behind");
        let (ok, said) = mz(dir.path(), &[]);
        assert!(ok && said.contains("changed files here"), "{said}");
        fs::remove_file(dir.path().join("left-behind")).unwrap();
        assert!(mz(dir.path(), &["--once"]).0);
        assert_eq!(runs(dir.path()), 4);
    }

    #[test]
    fn missing_packages_are_said_once() {
        let dir = project(&[("package.json", r#"{"devDependencies": {"vite-plus": "1"}}"#)]);
        let (ok, said) = mz(dir.path(), &[]);
        assert!(!ok);
        // Once in the running list, once under the faults.
        assert_eq!(said.matches("not installed").count(), 2, "{said}");
    }

    #[test]
    fn the_floor_holds_the_project_and_not_what_mz_wrote() {
        const TIGHT: &str = ".a { padding: 2px; }\n";
        let dir = project(&[
            ("mz.lock", "{}"),
            ("src/styles/mzizi/classes.css", TIGHT),
            ("src/styles/mzizi/index.css", TIGHT),
        ]);
        let (ok, said) = mz(dir.path(), &[]);
        assert!(ok, "{said}");
        fs::write(dir.path().join("src/app.css"), TIGHT).unwrap();
        let (ok, said) = mz(dir.path(), &[]);
        assert!(!ok && said.contains("src/app.css"), "{said}");
    }

    #[test]
    fn the_hook_checks_a_push_and_replaces_no_other() {
        let dir = vite_plus("exit 0");
        let at = dir.path().join(".git/hooks/pre-push");
        let (ok, said) = mz(dir.path(), &["--hook"]);
        assert!(ok, "{said}");
        let text = fs::read_to_string(&at).unwrap();
        assert!(text.contains("mz ready --once"), "{text}");
        assert!(fs::metadata(&at).unwrap().permissions().mode() & 0o111 != 0);
        assert!(mz(dir.path(), &["--hook"]).0, "asking twice is fine");

        fs::write(&at, "#!/bin/sh\necho mine\n").unwrap();
        let (ok, said) = mz(dir.path(), &["--hook"]);
        assert!(!ok && said.contains("mz ready --once"), "{said}");
        assert!(fs::read_to_string(&at).unwrap().contains("mine"));
    }

    #[test]
    fn a_hook_for_a_folder_goes_there_first() {
        let dir = vite_plus("exit 0");
        fs::create_dir(dir.path().join("web")).unwrap();
        fs::write(dir.path().join("web/package.json"), "{}").unwrap();
        assert!(mz(&dir.path().join("web"), &["--hook"]).0);
        let text = fs::read_to_string(dir.path().join(".git/hooks/pre-push")).unwrap();
        assert!(text.contains("cd 'web' && mz ready --once"), "{text}");
    }
}
