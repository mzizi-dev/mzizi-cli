//! `mz ready`: every check a project has, in one run, on this computer. It is for the moment before
//! a push, so that a push is not what finds the fault.

pub mod plan;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::add::lock::Lock;
use crate::{CliError, Io, Result};
use plan::{Action, NAMES, Plan, Step};

/// How much of a failed check's output is shown without `--verbose`.
const TAIL: usize = 60;

#[derive(Default)]
struct Options {
    fix: bool,
    list: bool,
    once: bool,
    hook: bool,
    verbose: bool,
    only: Vec<String>,
    skip: Vec<String>,
}

fn options(args: &[String]) -> std::result::Result<Options, String> {
    let mut o = Options::default();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) => (f, Some(v.to_string())),
            None => (arg.as_str(), None),
        };
        match flag {
            "--fix" => o.fix = true,
            "--list" => o.list = true,
            "--once" => o.once = true,
            "--hook" => o.hook = true,
            "--verbose" => o.verbose = true,
            "--only" | "--skip" => {
                let value = inline.or_else(|| rest.next().cloned()).unwrap_or_default();
                if !NAMES.contains(&value.as_str()) {
                    return Err(format!("{flag} takes one of: {}", NAMES.join(", ")));
                }
                if flag == "--only" {
                    o.only.push(value)
                } else {
                    o.skip.push(value)
                }
            }
            _ => {
                return Err(format!(
                    "ready does not know {arg}. It takes --fix, --list, --only, --skip, --once, --verbose and --hook."
                ));
            }
        }
    }
    Ok(o)
}

/// What became of a step.
struct Done {
    lane: usize,
    step: Step,
    ok: bool,
    output: String,
    took: Duration,
}

/// `mz ready`.
pub fn cmd_ready(args: &[String], io: &mut Io<'_>) -> Result<()> {
    let o = options(args).map_err(CliError::Msg)?;
    let root = io.cwd.clone();
    if o.hook {
        return hook(&root, io);
    }
    let Plan {
        mut lanes,
        left_out,
    } = plan::plan(&root);
    for lane in &mut lanes {
        lane.retain(|s| {
            s.name == "packages"
                || (o.only.is_empty() || o.only.iter().any(|n| n == s.name))
                    && !o.skip.iter().any(|n| n == s.name)
        });
    }
    lanes.retain(|l| !l.is_empty());
    if lanes.is_empty() {
        return Err(CliError::msg(
            "there is nothing to check here: no package.json, Cargo.toml or .mz file with checks. Run mz ready in the project's own folder.",
        ));
    }
    for file in &left_out {
        writeln!(io.out, "Left out: {file}. mz has no checks for it yet.")?;
    }
    if o.list {
        for s in lanes.iter().flatten() {
            writeln!(io.out, "{}", line(s))?;
        }
        return Ok(());
    }
    if o.once && passed(&root).is_some() {
        writeln!(io.out, "Ready: every check has passed on this commit.")?;
        return Ok(());
    }

    let path = search_path(&root, io);
    if o.fix {
        for s in lanes.iter().flatten() {
            if let Some(fix) = &s.fix {
                let (ok, output) = shell(fix, &root.join(&s.dir), &path);
                writeln!(io.out, "{} {fix}", if ok { "fixed  " } else { "left   " })?;
                // What a tool could not put right, its own check says again below.
                if !ok && o.verbose {
                    writeln!(io.out, "{}", output.trim_end())?;
                }
            }
        }
    }

    let started = Instant::now();
    let before = git(&root, &["status", "--porcelain"]);
    let mut all: Vec<Done> = Vec::new();
    // First what the rest reads, then the checks side by side, then the builds, which may write
    // files that another lane reads.
    for round in 0..3 {
        let now: Vec<Vec<Step>> = lanes
            .iter()
            .enumerate()
            // Without its packages or its generated sources, the rest of a lane says nothing new.
            .map(|(i, l)| {
                let stuck = all
                    .iter()
                    .any(|d| d.lane == i && !d.ok && turn(&d.step) == 0);
                l.iter()
                    .filter(|s| turn(s) == round && !stuck)
                    .cloned()
                    .collect()
            })
            .collect();
        run(now, &root, &path, io, &mut all)?;
    }
    all.sort_by_key(|d| d.lane);

    let failed: Vec<&Done> = all.iter().filter(|d| !d.ok).collect();
    for d in &failed {
        writeln!(io.out, "\n{} failed: {}", d.step.name, d.step.shown())?;
        if matches!(d.step.action, Action::Missing(_)) {
            continue;
        }
        let lines: Vec<&str> = d.output.trim_end().lines().collect();
        let from = if o.verbose {
            0
        } else {
            lines.len().saturating_sub(TAIL)
        };
        if from > 0 {
            writeln!(io.out, "  ({from} lines above this; --verbose shows them)")?;
        }
        for l in &lines[from..] {
            writeln!(io.out, "  {l}")?;
        }
    }
    writeln!(io.out)?;
    let changed = before != git(&root, &["status", "--porcelain"]);
    if changed {
        writeln!(
            io.out,
            "The checks changed files here. Look at git status: commit what belongs, and have git ignore the rest."
        )?;
    }
    if !failed.is_empty() {
        let can = failed.iter().any(|d| d.step.fix.is_some()) && !o.fix;
        writeln!(
            io.out,
            "Not ready: {} of {} checks failed.{}",
            failed.len(),
            all.len(),
            if can {
                " mz ready --fix puts right what the tools can."
            } else {
                ""
            }
        )?;
        return Err(CliError::CheckFailed);
    }
    let count = match all.len() {
        1 => "1 check".to_string(),
        n => format!("{n} checks"),
    };
    writeln!(
        io.out,
        "Ready: {count} passed in {:.1}s.",
        started.elapsed().as_secs_f32()
    )?;
    if !changed && o.only.is_empty() && o.skip.is_empty() {
        remember(&root);
    }
    Ok(())
}

/// Which round a step runs in.
fn turn(s: &Step) -> u8 {
    match s.name {
        "packages" | "prepare" => 0,
        "build" => 2,
        _ => 1,
    }
}

/// Run these lanes side by side, and tell of each step as it ends.
fn run(
    lanes: Vec<Vec<Step>>,
    root: &Path,
    path: &str,
    io: &mut Io<'_>,
    all: &mut Vec<Done>,
) -> Result<()> {
    let (send, done) = mpsc::channel::<Done>();
    let env = io.env.clone();
    std::thread::scope(|scope| {
        for (lane, steps) in lanes.into_iter().enumerate() {
            let (send, env) = (send.clone(), &env);
            scope.spawn(move || {
                for step in steps {
                    let t = Instant::now();
                    let (ok, output) = act(&step, root, path, env);
                    let _ = send.send(Done {
                        lane,
                        step,
                        ok,
                        output,
                        took: t.elapsed(),
                    });
                }
            });
        }
        drop(send);
        for d in done {
            let word = if d.ok { "ok  " } else { "FAIL" };
            writeln!(
                io.out,
                "{word} {}  {:.1}s",
                line(&d.step),
                d.took.as_secs_f32()
            )?;
            io.out.flush()?;
            all.push(d);
        }
        Ok(())
    })
}

/// `test      cargo test --workspace  (mzizi-rs)`
fn line(s: &Step) -> String {
    let at = if s.dir.is_empty() {
        String::new()
    } else {
        format!("  ({})", s.dir)
    };
    format!("{:<9} {}{at}", s.name, s.shown())
}

fn act(step: &Step, root: &Path, path: &str, env: &crate::Env) -> (bool, String) {
    match &step.action {
        Action::Run(command) => shell(command, &root.join(&step.dir), path),
        Action::Missing(why) => (false, why.clone()),
        // The language driver writes to the process's own streams, so it gets a process: this same
        // program again. The path decides nothing about trust: who can change it runs it already.
        Action::Language(command, dir) => {
            let exe = std::env::current_exe(); // nosemgrep: rust.lang.security.current-exe.current-exe
            match exe {
                Ok(exe) => collect(
                    Command::new(exe)
                        .args([command, dir.as_str()])
                        .current_dir(root),
                ),
                Err(e) => (false, e.to_string()),
            }
        }
        Action::Floor(paths) => {
            // Mzizi's own parts are held to the floor where they are made.
            let mut args = paths.clone();
            for file in Lock::read(root)
                .map(|l| l.files)
                .unwrap_or_default()
                .into_keys()
            {
                args.extend(["--exclude".into(), file]);
            }
            // So are the two sheets that `mz add` writes again each time, which the lock leaves out.
            for folder in ["styles/mzizi", "src/styles/mzizi"] {
                args.extend(["--exclude".into(), folder.into()]);
            }
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let result = crate::floor::cmd_check(
                &args,
                &mut Io {
                    out: &mut out,
                    err: &mut err,
                    cwd: root.into(),
                    env: env.clone(),
                },
            );
            let mut text = String::from_utf8_lossy(&out).into_owned();
            text.push_str(&String::from_utf8_lossy(&err));
            if let Err(CliError::Msg(m)) = &result {
                text.push_str(m);
            }
            // Every file here came from Mzizi, so none of them is this project's to answer for.
            let none = text.contains(crate::floor::NO_FILES);
            (result.is_ok() || none, text)
        }
    }
}

/// Run a command line, and give back everything it wrote, in order.
fn shell(command: &str, dir: &Path, path: &str) -> (bool, String) {
    let line = format!("({command}) 2>&1");
    let mut c = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", &line]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", &line]);
        c
    };
    collect(c.current_dir(dir).env("PATH", path))
}

fn collect(c: &mut Command) -> (bool, String) {
    // A git hook runs with these set, and a test that makes a repository of its own would then
    // write to this one.
    for name in ["GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE", "GIT_PREFIX"] {
        c.env_remove(name);
    }
    // No keyboard: a test runner that would watch runs once.
    match c.stdin(Stdio::null()).output() {
        Ok(o) => {
            let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.success(), text)
        }
        Err(e) => (false, e.to_string()),
    }
}

/// `PATH` with the project's own tools first, as a package script has them.
fn search_path(root: &Path, io: &Io<'_>) -> String {
    let own = root.join("node_modules").join(".bin");
    let old = io.env.get("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(own).chain(std::env::split_paths(old)))
        .ok()
        .and_then(|p| p.into_string().ok())
        .unwrap_or_else(|| old.to_string())
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let (ok, text) = collect(Command::new("git").args(args).current_dir(root));
    ok.then(|| text.trim().to_string())
}

/// Where the files of the last commit that passed are noted: in git's own folder, for this
/// computer alone.
fn note(root: &Path) -> Option<PathBuf> {
    git(root, &["rev-parse", "--git-path", "mz-ready"]).map(|p| root.join(p))
}

/// What is checked out, when that is a commit and nothing else.
fn commit(root: &Path) -> Option<String> {
    if !git(root, &["status", "--porcelain"])?.is_empty() {
        return None;
    }
    let tree = git(root, &["rev-parse", "HEAD^{tree}"])?;
    let prefix = git(root, &["rev-parse", "--show-prefix"])?;
    Some(format!("{tree} {prefix}"))
}

fn passed(root: &Path) -> Option<()> {
    let text = std::fs::read_to_string(note(root)?).ok()?;
    (text == commit(root)?).then_some(())
}

fn remember(root: &Path) {
    if let (Some(at), Some(what)) = (note(root), commit(root)) {
        // Without the note, the next run checks again. Nothing else rests on it.
        let _ = std::fs::write(at, what);
    }
}

/// `--hook`: run `mz ready` before each push.
fn hook(root: &Path, io: &mut Io<'_>) -> Result<()> {
    let Some(dir) = git(root, &["rev-parse", "--git-path", "hooks"]).map(|p| root.join(p)) else {
        return Err(CliError::msg(
            "this is not a git repository, so there is no push to check.",
        ));
    };
    // Vite+ and Husky keep their own scripts in `_`, and the project's hooks beside it.
    let dir = if dir.ends_with("_") {
        dir.parent().unwrap_or(&dir).to_path_buf()
    } else {
        dir
    };
    let at = dir.join("pre-push");
    let prefix = git(root, &["rev-parse", "--show-prefix"]).unwrap_or_default();
    let run = match prefix.trim_end_matches('/') {
        "" => "mz ready --once".to_string(),
        sub => format!("cd '{}' && mz ready --once", sub.replace('\'', r"'\''")),
    };
    if let Ok(text) = std::fs::read_to_string(&at) {
        if text.contains("mz ready") {
            writeln!(io.out, "{} runs mz ready already.", at.display())?;
            return Ok(());
        }
        return Err(CliError::msg(format!(
            "there is a hook in {} already, and mz leaves it as it is. Add this line to it:\n  {run}",
            at.display()
        )));
    }
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        &at,
        format!(
            "#!/bin/sh\n# Written by `mz ready --hook`: every check runs here before a push.\n# `git push --no-verify` leaves it out.\n{run}\n"
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755))?;
    }
    writeln!(
        io.out,
        "Wrote {}. Each push now runs mz ready first.",
        at.display()
    )?;
    Ok(())
}
