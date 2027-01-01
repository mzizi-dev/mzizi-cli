//! `add`: registry resolution, target detection, install plans. Port of `registry.ts`,
//! `target.ts`, `install.ts` and the `add` case of `cli.ts`.

pub mod install;
pub mod kit;
pub mod layout;
pub mod lock;
pub mod registry;
pub mod styles;
pub mod target;

use crate::{CliError, Io, Result};
use install::{Project, apply_plan, plan_for, render_plan};
use registry::{
    CrateLookup, Fetch, HttpFetch, RegistryItem, crate_lookup, find_item, having, item_url_for,
    look_up, resolve_closures,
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
    let flags = Flags {
        dry_run: flags.contains(&"--dry-run"),
        overwrite: flags.contains(&"--overwrite"),
    };
    let dry_run = flags.dry_run;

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
            add_one(name, requested, detected.as_ref(), flags, io, fetch)?;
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
                add_one(item, Some(Target::Tsx), None, flags, io, fetch)?;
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

/// How an install was asked for.
#[derive(Clone, Copy)]
struct Flags {
    dry_run: bool,
    overwrite: bool,
}

/// Install one name: a component, or a set of them.
fn add_one(
    name: &str,
    requested: Option<Target>,
    detected: Option<&TargetDetection>,
    flags: Flags,
    io: &mut Io<'_>,
    fetch: &dyn Fetch,
) -> Result<()> {
    let (available, item) = look_up(fetch, name).map_err(e)?;
    if let Some(set) = item.filter(RegistryItem::is_set) {
        return add_set(name, &set, requested, detected, flags, io, fetch);
    }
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
    install(name, &[name.to_string()], &[], target, flags, io, fetch)
}

/// Install a set: every part that has a build in the project's language, in one plan. The parts
/// that have none are named, and nothing is put in their place.
fn add_set(
    name: &str,
    set: &RegistryItem,
    requested: Option<Target>,
    detected: Option<&TargetDetection>,
    flags: Flags,
    io: &mut Io<'_>,
    fetch: &dyn Fetch,
) -> Result<()> {
    const BUILDS: [(Target, &str); 3] = [
        (Target::Astro, "--type astro"),
        (Target::Mzizi, "--type mzizi (Rust)"),
        (Target::Tsx, "--type tsx (React)"),
    ];
    // The builds the set has, for a message that only names what works.
    let builds = |parts: &[String]| -> Result<String> {
        let mut out: Vec<&str> = Vec::new();
        for (target, flag) in BUILDS {
            if having(fetch, parts, target).map_err(e)?.contains(&true) {
                out.push(flag);
            }
        }
        Ok(out.join(" or "))
    };
    let parts = set.parts();
    let found = requested.or_else(|| detected.and_then(|d| d.target));
    let Some(target) = found else {
        let why = detected.map_or(String::new(), |d| format!(": {}", d.reason));
        return fail(format!(
            "{name} is a set of {} parts, and nothing in this project says which build it wants{why}\nPass {}.",
            parts.len(),
            builds(&parts)?
        ));
    };
    let has = having(fetch, &parts, target).map_err(e)?;
    let has: Vec<bool> = match target {
        // `/v1/ui/` answers for these, and no part of a set is Swift or Kotlin.
        Target::Swift | Target::Kotlin => vec![false; parts.len()],
        _ => has,
    };
    let (mut take, mut missing) = (Vec::new(), Vec::new());
    for (part, has) in parts.into_iter().zip(has) {
        if has { &mut take } else { &mut missing }.push(part);
    }
    if take.is_empty() {
        return fail(format!(
            "{name} has no {} build yet: none of its {} parts do. It has others: pass {}.",
            build_name(target),
            missing.len(),
            builds(&missing)?
        ));
    }
    let reason = match detected {
        Some(d) => d.reason.as_str(),
        None => "--type",
    };
    writeln!(
        io.err,
        "{name}: a set, type {target} ({reason}); {} of {} parts",
        take.len(),
        take.len() + missing.len()
    )?;
    install(name, &take, &missing, target, flags, io, fetch)
}

/// A type in the words a person uses for it.
fn build_name(target: Target) -> &'static str {
    match target {
        Target::Mzizi => "Rust",
        Target::Tsx => "React",
        Target::Astro => "Astro",
        Target::Swift => "Swift",
        Target::Kotlin => "Kotlin",
    }
}

/// Resolve, show and apply one plan for `parts`.
fn install(
    name: &str,
    parts: &[String],
    missing: &[String],
    target: Target,
    flags: Flags,
    io: &mut Io<'_>,
    fetch: &dyn Fetch,
) -> Result<()> {
    let Flags { dry_run, overwrite } = flags;
    // Resolve the whole closure before writing anything.
    let mut roots: Vec<String> = parts.iter().map(|p| item_url_for(p, target)).collect();
    let mut items = resolve_closures(fetch, &roots, 400).map_err(e)?;

    // A part is drawn with Mzizi's values, so a project that has none gets them too.
    let folder = styles::folder(target);
    let draws = items.iter().flat_map(|i| &i.item.files).any(|f| {
        let to = f.target.as_deref().unwrap_or(&f.path);
        to.ends_with(".tsx") || to.ends_with(".astro") || to.ends_with(".css")
    });
    let mut project = Project::default();
    let mut own_tokens = None;
    if folder.is_some() && draws {
        project.alias = match target {
            Target::Tsx => layout::alias_dir(&io.cwd),
            _ => String::new(),
        };
        own_tokens = styles::own_tokens(&io.cwd);
        let values = if own_tokens.is_some() {
            None
        } else if styles::uses_tailwind(&io.cwd) {
            Some(styles::TAILWIND)
        } else {
            Some(styles::TOKENS)
        };
        if values != Some(styles::TOKENS) {
            project.leave_out.push(styles::TOKENS.into());
        }
        if let Some(values) = values
            && !items.iter().any(|i| i.item.name == values)
        {
            let url = item_url_for(values, target);
            if find_item(fetch, &url).map_err(e)?.is_some() {
                roots.push(url);
                items = resolve_closures(fetch, &roots, 400).map_err(e)?;
            } else {
                // A registry from before the stylesheets were installable.
                project.leave_out.clear();
            }
        }
    }

    let plan = plan_for(&items, target, &io.cwd, &project).map_err(e)?;
    writeln!(io.out, "{}", render_plan(&plan, name, overwrite))?;
    if !missing.is_empty() {
        writeln!(
            io.out,
            "\nNo {} build yet, so left out: {}",
            build_name(target),
            missing.join(", ")
        )?;
    }
    let sheets: Vec<&str> = plan
        .writes
        .iter()
        .map(|w| w.path.as_str())
        .filter(|p| p.ends_with(".css") && p.contains("styles/mzizi/"))
        .collect();
    let sheet_dir = sheets
        .first()
        .and_then(|p| p.rsplit_once('/'))
        .map(|(d, _)| d.to_string());
    if let (Some(path), true) = (&own_tokens, sheet_dir.is_some()) {
        writeln!(
            io.out,
            "\nThis project has Mzizi's values already, in {path}, so they are not written again."
        )?;
    }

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
    if !result.same.is_empty() {
        writeln!(
            io.out,
            "{} file(s) were here already, the same as Mzizi's.",
            result.same.len()
        )?;
    }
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
    if let Some(dir) = sheet_dir {
        let path = format!("{dir}/index.css");
        let text = styles::index(&styles::present(&io.cwd, &dir));
        if std::fs::read_to_string(io.cwd.join(&path)).ok().as_deref() != Some(text.as_str()) {
            crate::pathsafe::safe_write(&io.cwd, &path, text.as_bytes()).map_err(e)?;
        }
        if !styles::is_loaded(&io.cwd) {
            writeln!(
                io.out,
                "\nStill to do — load the styles, once. {}",
                styles::how_to_load(&io.cwd, &path)
            )?;
        }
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
