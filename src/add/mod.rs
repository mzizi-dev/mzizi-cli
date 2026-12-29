//! `add`: registry resolution, target detection, install plans. Port of `registry.ts`,
//! `target.ts`, `install.ts` and the `add` case of `cli.ts`.

pub mod install;
pub mod kit;
pub mod registry;
pub mod target;

use crate::{CliError, Io, Result};
use install::{apply_plan, build_install_plan, render_plan};
use registry::{
    CrateLookup, Fetch, HttpFetch, available_types, crate_lookup, item_url_for, resolve_closure,
};
use target::{
    Choice, Target, TargetDetection, choose_target, detect_target, parse_target, targets_joined,
};

fn fail<T>(m: impl Into<String>) -> Result<T> {
    Err(CliError::Msg(m.into()))
}
fn e(m: String) -> CliError {
    CliError::Msg(m)
}

/// `mz add <name...>` against the real network.
pub fn cmd_add(args: &[String], io: &mut Io<'_>) -> Result<()> {
    let fetch = HttpFetch::new(&io.env);
    cmd_add_with(args, io, &fetch)
}

/// `mz add <name...>` over any transport.
pub fn cmd_add_with(args: &[String], io: &mut Io<'_>, fetch: &dyn Fetch) -> Result<()> {
    // `--type <v>` / `--target <v>` (or `=v`) takes a value; every other `--x` is a bare
    // flag, and what is left is the component names.
    let mut flags: Vec<&str> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    let mut requested_raw: Option<&str> = None;
    let mut type_flag_seen = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let value_flag = ["--type", "--target"].iter().find_map(|f| {
            if arg == *f {
                Some(None)
            } else {
                arg.strip_prefix(f)
                    .and_then(|r| r.strip_prefix('='))
                    .map(Some)
            }
        });
        match value_flag {
            Some(inline) => {
                type_flag_seen = true;
                requested_raw = match inline {
                    Some(v) => Some(v),
                    None => {
                        i += 1;
                        args.get(i).map(String::as_str)
                    }
                };
            }
            None if arg.starts_with("--") => flags.push(arg),
            None => names.push(arg),
        }
        i += 1;
    }
    if names.is_empty() {
        return fail("add requires at least one component name, e.g. `mz add button`");
    }
    let (dry_run, overwrite) = (flags.contains(&"--dry-run"), flags.contains(&"--overwrite"));

    // An explicit wrong value is a usage error, not a silent fallback.
    let mut requested: Option<Target> = None;
    if type_flag_seen {
        requested = parse_target(requested_raw);
        if requested.is_none() {
            let retired = requested_raw.is_some_and(|r| r.eq_ignore_ascii_case("dioxus"));
            return fail(format!(
                "--type must be one of: {} (got {}){}",
                targets_joined(", "),
                requested_raw.unwrap_or("nothing"),
                if retired {
                    ". dioxus is not a type: Mzizi components are Mzizi first, then TypeScript, with native Swift and Kotlin where they exist."
                } else {
                    ""
                }
            ));
        }
    }
    let detected: Option<TargetDetection> = requested.is_none().then(|| detect_target(&io.cwd));

    for name in names {
        let Some(kit) = kit::find(name) else {
            add_one(
                name,
                requested,
                detected.as_ref(),
                dry_run,
                overwrite,
                io,
                fetch,
            )?;
            continue;
        };
        let (target, reason) = match choose_target(name, &kit.types(), requested, detected.as_ref())
        {
            Choice::Error(m) => return fail(m),
            Choice::Chosen { target, reason } => (target, reason),
        };
        writeln!(io.err, "{name}: type {target} ({reason})")?;
        if target == Target::Mzizi {
            writeln!(io.out, "mz add {name} — the {} crate", kit.krate)?;
            if dry_run {
                writeln!(
                    io.out,
                    "\nWould tell you to run:\n  cargo add {}",
                    kit.krate
                )?;
            } else {
                tell_crate(name, kit.krate, "crates.io", fetch, io)?;
                writeln!(io.out, "\nIn use:\n  {}", kit.example.replace('\n', "\n  "))?;
            }
        } else {
            // These items are plain TypeScript, so an Astro project takes them as they are.
            for item in kit.tsx {
                add_one(item, Some(Target::Tsx), None, dry_run, overwrite, io, fetch)?;
            }
        }
        if kit.word == "chaos" {
            starting_plan(dry_run, io)?;
        }
    }
    Ok(())
}

/// Write [`kit::PLAN`] unless the project already has a plan, and say how to run it.
fn starting_plan(dry_run: bool, io: &mut Io<'_>) -> Result<()> {
    let path = kit::PLAN_PATH;
    let there = io.cwd.join(path).symlink_metadata().is_ok();
    match (there, dry_run) {
        (true, _) => writeln!(io.out, "\n{path} is already here and was left alone.")?,
        (false, true) => writeln!(io.out, "\nWould write {path}, a starting fault plan.")?,
        (false, false) => {
            crate::pathsafe::safe_write(&io.cwd, path, kit::PLAN.as_bytes()).map_err(e)?;
            writeln!(io.out, "\nWrote {path}, a starting fault plan.")?;
        }
    }
    writeln!(
        io.out,
        "Point your service's dependency at http://127.0.0.1:4010, start it, then run:\n  ENVIRONMENT=ci mz chaos run {path} --target http://localhost:8787/"
    )?;
    Ok(())
}

/// The `cargo add` line for a crate, and what it brings with it.
fn tell_crate(
    name: &str,
    krate: &str,
    registry: &str,
    fetch: &dyn Fetch,
    io: &mut Io<'_>,
) -> Result<()> {
    let found = crate_lookup(fetch, krate);
    if found == CrateLookup::Missing {
        return fail(format!(
            "{name} is served as a Rust component that depends on the `{krate}` crate, but {krate} has never been published to {registry}.\n`cargo add {krate}` would fail on a name that does not resolve, so there is nothing this tool can honestly tell you to run.\nThis is a publishing gap, not an installer gap: the registry's Rust document is correct and the crate it names does not exist yet. Publish {krate} and this command works unchanged."
        ));
    }
    write!(
        io.out,
        "\nStill to do — add the crate dependency:\n  cargo add {krate}\n"
    )?;
    let CrateLookup::Found(info) = found else {
        writeln!(
            io.out,
            "  (could not reach {registry} to confirm {krate} is published)"
        )?;
        return Ok(());
    };
    let Some(version) = info.version else {
        return Ok(());
    };
    writeln!(io.out, "\n{krate} {version}")?;
    if let Some(deps) = info.dependencies {
        let list = if deps.is_empty() {
            "nothing else".to_string()
        } else {
            deps.join(", ")
        };
        writeln!(io.out, "  brings in: {list}")?;
    }
    if !info.features.is_empty() {
        writeln!(
            io.out,
            "  features: {} (cargo add {krate} --features <name>)",
            info.features.join(", ")
        )?;
    }
    writeln!(io.out, "  how to use it: https://docs.rs/{krate}/{version}")?;
    Ok(())
}

/// Install one registry component.
fn add_one(
    name: &str,
    requested: Option<Target>,
    detected: Option<&TargetDetection>,
    dry_run: bool,
    overwrite: bool,
    io: &mut Io<'_>,
    fetch: &dyn Fetch,
) -> Result<()> {
    let available = available_types(fetch, name).map_err(e)?;
    let (target, reason) = match choose_target(name, &available, requested, detected) {
        Choice::Error(m) => return fail(m),
        Choice::Chosen { target, reason } => (target, reason),
    };
    writeln!(
        io.err,
        "{name}: type {target} ({reason}); available: {}",
        available
            .iter()
            .map(|t| t.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    )?;

    // Resolve the whole closure before writing anything.
    let items = resolve_closure(fetch, &item_url_for(name, target), 200).map_err(e)?;
    let plan = build_install_plan(&items, target, &io.cwd).map_err(e)?;
    writeln!(io.out, "{}", render_plan(&plan, name, overwrite))?;

    if dry_run {
        if plan.writes.is_empty() {
            writeln!(
                io.out,
                "\nDry run — nothing would be written: this target writes no files."
            )?;
            for c in &plan.crates {
                writeln!(io.out, "Would tell you to run:\n  cargo add {}", c.name)?;
            }
        } else {
            writeln!(io.out, "\nDry run — nothing was written.")?;
        }
        return Ok(());
    }

    let result = apply_plan(&plan, &io.cwd, overwrite).map_err(e)?;
    writeln!(io.out, "\nWrote {} file(s).", result.written.len())?;
    if !result.skipped.is_empty() {
        write!(
            io.out,
            "Skipped {} existing file(s) — pass --overwrite to replace them:\n{}",
            result.skipped.len(),
            result
                .skipped
                .iter()
                .map(|p| format!("  {p}\n"))
                .collect::<String>()
        )?;
    }
    if !plan.npm_dependencies.is_empty() {
        writeln!(
            io.out,
            "\nStill to do — add the npm dependencies:\n  npm install {}",
            plan.npm_dependencies.join(" ")
        )?;
    }
    for c in &plan.crates {
        tell_crate(name, &c.name, &c.registry, fetch, io)?;
    }
    Ok(())
}
