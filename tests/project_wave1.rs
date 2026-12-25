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
