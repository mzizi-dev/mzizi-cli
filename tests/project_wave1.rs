//! The public mz executable uses the shared compiler project command adapter.
//! This test must run against a compiler version that exposes the Wave 1 API.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "mz-cli-project-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        }
    }
    fn path(&self, n: &str) -> PathBuf {
        self.0.join(n)
    }
    fn write(&self, n: &str, s: &str) {
        fs::write(self.path(n), s).unwrap();
    }
    fn mz(&self, args: &[&str], entry: &Path) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_mz"))
            .args(args)
            .arg(entry)
            .env("MZ_CACHE_DIR", self.path("cache"))
            .output()
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn actual_mz_checks_builds_and_runs_a_flat_module_project() {
    let f = Fixture::new();
    f.write("main.mz","program main\n import math_helpers\n fn main\n   print(math_helpers.double(21))\n end fn main\nend program main\n");
    f.write("math_helpers.mz","module math_helpers\n public fn double(n: int): int\n   return n * 2\n end fn double\nend module math_helpers\n");
    let checked = f.mz(&["check"], &f.path("main.mz"));
    assert!(checked.status.success(), "{checked:?}");
    assert!(String::from_utf8_lossy(&checked.stdout).contains("2 project files"));
    let out = f.path("out");
    let built = Command::new(env!("CARGO_BIN_EXE_mz"))
        .args(["build", "--out"])
        .arg(&out)
        .arg(f.path("main.mz"))
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    assert!(out.join("src/math_helpers.rs").is_file());
    assert!(out.join("mz-manifest.txt").is_file());
    let ran = f.mz(&["run"], &f.path("main.mz"));
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(ran.stdout, b"42\n");
    f.write("math_helpers.mz","module math_helpers\n fn double(n: int): int\n   return n * 2\n end fn double\nend module math_helpers\n");
    let denied = f.mz(&["run"], &f.path("main.mz"));
    assert_eq!(denied.status.code(), Some(3));
    assert!(denied.stdout.is_empty());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("declaration is private"));
}

#[test]
fn directory_check_matches_compiler_closures_and_original_diagnostics() {
    let f = Fixture::new();
    let module = "module geo\n public fn value: int\n return 42\n end fn value\nend module geo\n";
    let entry = "program main\n import geo\n fn main\n print(geo.value())\n end fn main\nend program main\n";
    f.write("geo.mz", module);
    f.write("main.mz", entry);
    let check = f.mz(&["check", "--agent"], &f.0);
    assert!(check.status.success(), "{check:?}");
    let report = String::from_utf8(check.stdout).unwrap();
    assert!(report.contains(r#""files":2,"errors":0"#), "{report}");
    let bad = module.replace("return 42", "return true");
    f.write("geo.mz", &bad);
    let check = f.mz(&["check", "--agent"], &f.0);
    assert_eq!(check.status.code(), Some(1), "{check:?}");
    let report = String::from_utf8(check.stdout).unwrap();
    let lines: Vec<serde_json::Value> = report
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{report}");
    assert!(
        lines[0]["file"].as_str().unwrap().ends_with("geo.mz"),
        "{report}"
    );
    assert_eq!(lines[1]["files"], 2);
    assert_eq!(lines[1]["errors"], 1);
    for cmd in ["fix", "contract"] {
        let refused = f.mz(&[cmd], &f.path("main.mz"));
        assert_eq!(refused.status.code(), Some(2), "{cmd}: {refused:?}");
        assert!(String::from_utf8_lossy(&refused.stderr).contains("not supported yet"));
        assert_eq!(fs::read_to_string(f.path("geo.mz")).unwrap(), bad);
        assert_eq!(fs::read_to_string(f.path("main.mz")).unwrap(), entry);
    }
    let refused = f.mz(&["contract", "--agent"], &f.0);
    assert_eq!(refused.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("project contracts are not supported yet")
    );
}

#[test]
fn single_file_check_and_run_keep_existing_behavior() {
    let f = Fixture::new();
    f.write(
        "standalone.mz",
        "program standalone\n fn main\n print(42)\n end fn main\nend program standalone\n",
    );
    let check = f.mz(&["check", "--agent"], &f.path("standalone.mz"));
    assert!(check.status.success(), "{check:?}");
    assert!(String::from_utf8_lossy(&check.stdout).contains(r#""errors":0"#));
    let run = f.mz(&["run"], &f.path("standalone.mz"));
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"42\n");
}

#[test]
fn released_compiler_preserves_diagnostic_spelling_and_project_repairs() {
    let f = Fixture::new();
    let source = "module lib\n record thing\n   public field x: int\n end\n fn bad\n   import missing\n   public let x = 1\n end fn bad\nend module lib\n";
    f.write(
        "entry.mz",
        "program entry\n import lib\n fn main\n end fn main\nend program entry\n",
    );
    f.write("lib.mz", source);
    let human = f.mz(&["check"], &f.path("entry.mz"));
    assert_eq!(human.status.code(), Some(1));
    let human = String::from_utf8(human.stdout).unwrap();
    assert_eq!(human.matches("fix (Exact): \"\"").count(), 2, "{human}");
    let agent = f.mz(&["check", "--agent"], &f.path("entry.mz"));
    assert_eq!(agent.status.code(), Some(1));
    let agent = String::from_utf8(agent.stdout).unwrap();
    assert_eq!(
        agent.matches("\"confidence\":\"exact\"").count(),
        2,
        "{agent}"
    );
    assert!(agent.contains("\"exact_fixable\":2"), "{agent}");
    assert_eq!(fs::read_to_string(f.path("lib.mz")).unwrap(), source);
    f.write("single.mz", "program single\n fn main\n print(parseInt(zzz) otherwise 0)\n end fn main\nend program single\n");
    let diagnostics = f.mz(&["check", "--agent"], &f.path("single.mz"));
    let agent = String::from_utf8(diagnostics.stdout).unwrap();
    assert!(
        agent.contains("MZ0962")
            && agent.contains("MZ0707")
            && agent.contains("parseInt")
            && agent.contains("zzz.parse_int()"),
        "{agent}"
    );
    f.write("single.mz", "program single\n fn main\n print(abs(-9223372036854775808))\n end fn main\nend program single\n");
    let diagnostics = f.mz(&["check", "--agent"], &f.path("single.mz"));
    let agent = String::from_utf8(diagnostics.stdout).unwrap();
    assert!(agent.contains("(-9223372036854775808).abs()"), "{agent}");
}
