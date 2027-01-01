//! What `mz ready` runs in a project: the commands, and nothing about running them.
//!
//! The names of the scripts are the ones the shared GitHub workflow reads (`ci:prepare`,
//! `ci:check`, `ci:test`, `ci:build`, then `test` and `build`), so a run here and a run there
//! check the same things. A project on Vite+ gets Vite+'s own commands. `mz` has no formatter and
//! no linter of its own.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// The steps by name, in the order they run.
pub const NAMES: [&str; 10] = [
    "packages", "prepare", "format", "lint", "types", "check", "test", "build", "contract", "floor",
];

/// What a step does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// A command line, run in the step's folder.
    Run(String),
    /// A language command of this program (`check`, `contract`) on a folder.
    Language(&'static str, String),
    /// The spacing floor on these paths, without the parts Mzizi wrote (`mz.lock`).
    Floor(Vec<String>),
    /// It cannot run, and this is why.
    Missing(String),
}

/// One check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// One of [`NAMES`].
    pub name: &'static str,
    /// The folder, from the project's root. Empty is the root.
    pub dir: String,
    /// What it does.
    pub action: Action,
    /// The command that puts right what this check finds, where there is one.
    pub fix: Option<String>,
}

impl Step {
    /// What a person reads, and can type.
    pub fn shown(&self) -> String {
        match &self.action {
            Action::Run(c) => c.clone(),
            Action::Language(c, path) => format!("mz {c} {path}"),
            Action::Floor(paths) => format!("mz floor {}", paths.join(" ")),
            Action::Missing(why) => why.clone(),
        }
    }
}

/// Steps that run one after the other. Two lanes share nothing, so they run side by side.
pub type Lane = Vec<Step>;

/// What a project asks for.
#[derive(Debug, Default)]
pub struct Plan {
    /// The lanes, each with at least one step.
    pub lanes: Vec<Lane>,
    /// What was seen and has no checks here.
    pub left_out: Vec<String>,
}

/// Folders that are never a project's own code.
const SKIP: [&str; 8] = [
    "node_modules",
    "target",
    "dist",
    "build",
    "vendor",
    "tests",
    "fixtures",
    "examples",
];

/// The folders that hold `file`: the root alone when it has one, or the nearest below it.
fn homes(root: &Path, file: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, file: &str, depth: usize, out: &mut Vec<PathBuf>) {
        if dir.join(file).is_file() {
            out.push(dir.to_path_buf());
        } else if depth > 0 {
            for d in folders(dir) {
                walk(&d, file, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, file, 2, &mut out);
    out
}

/// A folder's own folders, in order, without the ones in [`SKIP`] and the hidden ones.
fn folders(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && !SKIP.contains(&name.as_ref())
        })
        .map(|e| e.path())
        .collect();
    all.sort();
    all
}

/// A path from the root, with `/`.
fn from_root(root: &Path, dir: &Path) -> String {
    let rel = dir.strip_prefix(root).unwrap_or(dir);
    rel.to_string_lossy().replace('\\', "/")
}

/// Everything to run in `root`.
pub fn plan(root: &Path) -> Plan {
    let mut plan = Plan::default();
    for dir in homes(root, "package.json") {
        let lane = javascript(root, &dir);
        if !lane.is_empty() {
            plan.lanes.push(lane);
        }
    }
    for dir in homes(root, "Cargo.toml") {
        plan.lanes.push(rust(&from_root(root, &dir), &dir));
    }
    let mzizi = mzizi(root);
    if !mzizi.is_empty() {
        plan.lanes.push(mzizi);
    }
    for file in [
        "pyproject.toml",
        "go.mod",
        "Package.swift",
        "build.gradle.kts",
    ] {
        for dir in homes(root, file) {
            plan.left_out.push(from_root(root, &dir.join(file)));
        }
    }
    plan
}

fn rust(dir: &str, at: &Path) -> Lane {
    // A lock file that is behind is a fault of its own, and `--locked` says so and changes nothing.
    let locked = if at.join("Cargo.lock").is_file() {
        " --locked"
    } else {
        ""
    };
    let step = |name, command: String, fix: Option<&str>| Step {
        name,
        dir: dir.into(),
        action: Action::Run(command),
        fix: fix.map(Into::into),
    };
    vec![
        step(
            "format",
            "cargo fmt --all -- --check".into(),
            Some("cargo fmt --all"),
        ),
        step(
            "lint",
            format!("cargo clippy --workspace --all-targets{locked} -- -D warnings"),
            None,
        ),
        step("test", format!("cargo test --workspace{locked}"), None),
    ]
}

fn mzizi(root: &Path) -> Lane {
    fn has_mz(dir: &Path) -> bool {
        let here = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "mz"));
        here || folders(dir).iter().any(|d| has_mz(d))
    }
    let mut lane = Lane::new();
    let mut step = |name, action| {
        lane.push(Step {
            name,
            dir: String::new(),
            action,
            fix: None,
        });
    };
    // By folder, so that broken samples under tests/ and fixtures/ are left out.
    for dir in folders(root).iter().filter(|d| has_mz(d)) {
        let path = from_root(root, dir);
        step("check", Action::Language("check", path.clone()));
        step("contract", Action::Language("contract", path));
    }
    if root.join("mz.lock").is_file() {
        let paths: Vec<String> = ["src", "app", "components", "styles"]
            .into_iter()
            .filter(|p| root.join(p).is_dir())
            .map(Into::into)
            .collect();
        if !paths.is_empty() {
            step("floor", Action::Floor(paths));
        }
    }
    lane
}

static FORMAT: LazyLock<Regex> =
    LazyLock::new(|| word("vp check|vp fmt|biome|format|fmt|prettier"));
static LINT: LazyLock<Regex> = LazyLock::new(|| word("vp check|vp lint|biome|lint|eslint|oxlint"));
static TYPES: LazyLock<Regex> =
    LazyLock::new(|| word("typecheck|type-check|check-types|tsc|astro check|svelte-check"));
static TEST: LazyLock<Regex> = LazyLock::new(|| word("test|vitest"));
static BUILD: LazyLock<Regex> = LazyLock::new(|| word("build"));
/// A script that runs the same script in each package: what those cover is theirs to say.
static EACH: LazyLock<Regex> =
    LazyLock::new(|| word("(?:-r|--recursive|--workspaces|--filter)\\b.*"));

/// `words` as whole words of a command line: `pnpm lint` has `lint`, `splint` has not.
fn word(words: &str) -> Regex {
    Regex::new(&format!(r"(?:^|[\s&;|(/])(?:{words})(?:$|[\s&;|):])")).expect("static pattern")
}

/// A `package.json`, and the folder it is in.
struct Package {
    json: Value,
    runner: &'static str,
}

impl Package {
    fn script(&self, name: &str) -> Option<&str> {
        self.json["scripts"][name]
            .as_str()
            // What `npm init` writes, which always fails.
            .filter(|s| !s.contains("no test specified"))
    }
    fn first(&self, names: &[&str]) -> Option<(String, &str)> {
        names.iter().find_map(|n| {
            self.script(n)
                .map(|s| (format!("{} run {n}", self.runner), s))
        })
    }
    fn has(&self, dependency: &str) -> bool {
        ["dependencies", "devDependencies"]
            .iter()
            .any(|k| self.json[k].get(dependency).is_some())
    }
}

/// The package manager the project uses: what it says, or what its lock file says.
fn runner(root: &Path, dir: &Path, json: &Value) -> &'static str {
    let said = json["packageManager"].as_str().unwrap_or_default();
    if let Some(r) = ["pnpm", "yarn", "bun", "npm"]
        .into_iter()
        .find(|r| said.starts_with(r))
    {
        return r;
    }
    let locks = [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
    ];
    locks
        .into_iter()
        .find(|(file, _)| dir.join(file).is_file() || root.join(file).is_file())
        .map_or("npm", |(_, r)| r)
}

/// Whether the Vite+ config turns its type check on.
fn vite_types(dir: &Path) -> bool {
    static ON: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"typeCheck:\s*true").expect("static pattern"));
    ["ts", "mts", "js", "mjs", "cts", "cjs"]
        .iter()
        .filter_map(|x| std::fs::read_to_string(dir.join(format!("vite.config.{x}"))).ok())
        .any(|text| ON.is_match(&text))
}

fn javascript(root: &Path, dir: &Path) -> Lane {
    let Some(json) = std::fs::read_to_string(dir.join("package.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return vec![Step {
            name: "packages",
            dir: from_root(root, dir),
            action: Action::Missing("package.json is not readable".into()),
            fix: None,
        }];
    };
    let p = Package {
        runner: runner(root, dir, &json),
        json,
    };
    let vite = p.has("vite-plus");
    let mut lane = Lane::new();
    let mut add = |name, command: String, fix: Option<String>| {
        lane.push(Step {
            name,
            dir: from_root(root, dir),
            action: Action::Run(command),
            fix,
        });
    };
    if let Some((command, _)) = p.first(&["ci:prepare"]) {
        add("prepare", command, None);
    }

    // The project's own check, or Vite+'s. What that does not cover runs by itself after it.
    let fixes = vite.then(|| "vp check --fix".to_string());
    let (check, text) = match p.first(if vite {
        &["ci:check"]
    } else {
        &["ci:check", "check"]
    }) {
        Some((command, text)) => (Some(command), text.to_string()),
        None if vite => (Some("vp check".into()), "vp check".into()),
        None => (None, String::new()),
    };
    if let Some(command) = check {
        add("check", command, fixes);
    }
    let each = EACH.is_match(&text);
    if !each && !FORMAT.is_match(&text) {
        let fix = p.first(&["format", "fmt"]).map(|(c, _)| c);
        match p.first(&["format:check", "fmt:check", "check:format", "check:fmt"]) {
            Some((command, _)) => add("format", command, fix),
            None if p.has("@biomejs/biome") => add(
                "format",
                "biome check .".into(),
                Some("biome check --write .".into()),
            ),
            None if p.has("prettier") => add(
                "format",
                "prettier --check .".into(),
                Some("prettier --write .".into()),
            ),
            None => {}
        }
    }
    if !each && !LINT.is_match(&text) {
        let fix = p.first(&["lint:fix", "fix:lint"]).map(|(c, _)| c);
        match p.first(&["lint"]) {
            Some((command, _)) => add("lint", command, fix),
            None if p.has("eslint") => {
                add("lint", "eslint .".into(), Some("eslint . --fix".into()))
            }
            None if p.has("oxlint") => add("lint", "oxlint".into(), Some("oxlint --fix".into())),
            None => {}
        }
    }
    if !each && !TYPES.is_match(&text) {
        match p.first(&["typecheck", "type-check", "check-types"]) {
            Some((command, _)) => add("types", command, None),
            // Vite+ checks the types of TypeScript and not of `.astro` files.
            None if p.has("@astrojs/check") => add("types", "astro check".into(), None),
            None if vite && vite_types(dir) => {}
            None if p.has("typescript") && dir.join("tsconfig.json").is_file() => {
                add("types", "tsc --noEmit".into(), None)
            }
            None => {}
        }
    }
    if !TEST.is_match(&text) {
        match p.first(&["ci:test", "test"]) {
            Some((command, _)) => add("test", command, None),
            None if vite => add("test", "vp test --passWithNoTests".into(), None),
            None if p.has("vitest") => add("test", "vitest run --passWithNoTests".into(), None),
            None => {}
        }
    }
    if !BUILD.is_match(&text) {
        match p.first(&["ci:build", "build"]) {
            Some((command, _)) => add("build", command, None),
            None if p.has("astro") => add("build", "astro build".into(), None),
            None if vite && dir.join("index.html").is_file() => {
                add("build", "vp build".into(), None)
            }
            None if p.has("vite") && dir.join("index.html").is_file() => {
                add("build", "vite build".into(), None)
            }
            None => {}
        }
    }

    let needs = p.json["dependencies"].is_object() || p.json["devDependencies"].is_object();
    let installed = dir
        .ancestors()
        .take_while(|d| d.starts_with(root))
        .any(|d| d.join("node_modules").is_dir() || d.join(".pnp.cjs").is_file());
    if !lane.is_empty() && needs && !installed {
        return vec![Step {
            name: "packages",
            dir: from_root(root, dir),
            action: Action::Missing(format!(
                "the packages are not installed. Run: {} install",
                p.runner
            )),
            fix: None,
        }];
    }
    lane
}
