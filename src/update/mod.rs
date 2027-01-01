//! `mz update`: which Mzizi parts, token values and styles in this project are old, and the
//! changes that bring them up to date. It shows them; `--write` makes them. A file a person has
//! changed is named and left alone.

mod crates;
mod diff;
mod tokens;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde::Deserialize;

use crate::add::install::{
    InstallPlan, Project, apply_plan_with, destination_for, plan_for, planned_bytes,
};
use crate::add::lock::{Lock, fingerprint};
use crate::add::registry::{Fetch, HttpFetch, Response, find_item, item_url_for, resolve_closures};
use crate::add::target::{Target, detect_target};
use crate::add::{classes, layout, styles};
use crate::{CliError, Io, Result};

/// The registry item with everything an update needs to know about earlier releases.
const DATA: &str = "mzizi-updates";

/// What the registry knows about earlier releases (`scripts/generate-updates.mjs` there).
#[derive(Debug, Deserialize)]
struct Data {
    format: u32,
    /// The newest release in `past`.
    through: String,
    /// File name to the fingerprint of every version a release had.
    past: HashMap<String, BTreeSet<String>>,
    /// Where a part lands when that is not its own name, and the part.
    installed: HashMap<String, String>,
    /// A place two parts can land in, and the part each fingerprint there belongs to.
    #[serde(default)]
    shared: HashMap<String, HashMap<String, String>>,
    tokens: tokens::Themes,
    /// A token name that is gone, and the one to use.
    retired: BTreeMap<String, String>,
    banned: Vec<Banned>,
    /// A part's old name, and its name now.
    renames: HashMap<String, String>,
}

/// A style Mzizi no longer allows.
#[derive(Debug, Deserialize)]
struct Banned {
    pattern: String,
    why: String,
    instead: String,
}

/// Remembers answers, so that looking at a part and then installing it asks once.
struct Remember<'a> {
    inner: &'a dyn Fetch,
    answers: Mutex<HashMap<String, Response>>,
}
impl Fetch for Remember<'_> {
    fn get(
        &self,
        url: &str,
        user_agent: &str,
        timeout: Duration,
    ) -> std::result::Result<Response, String> {
        if let Some(r) = self.answers.lock().expect("no panic while held").get(url) {
            return Ok(r.clone());
        }
        let r = self.inner.get(url, user_agent, timeout)?;
        self.answers
            .lock()
            .expect("no panic while held")
            .insert(url.to_string(), r.clone());
        Ok(r)
    }
}

/// How one of the project's files compares with Mzizi's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// The same as Mzizi's.
    Current,
    /// An earlier version, as Mzizi wrote it: safe to replace.
    Old,
    /// Changed here. `newer`: Mzizi's has changed too since.
    Yours { newer: bool },
}

/// A file in the project that came from the registry, or may have.
struct Found {
    path: String,
    part: String,
    target: Target,
}

/// A line that needs a person.
struct ByHand {
    path: String,
    line: usize,
    what: String,
}

/// `mz update` against the real registry.
pub fn cmd_update(args: &[String], io: &mut Io<'_>) -> Result<()> {
    let fetch = HttpFetch::new(&io.env);
    cmd_update_with(args, io, &fetch)
}

/// `mz update` over any transport.
pub fn cmd_update_with(args: &[String], io: &mut Io<'_>, fetch: &dyn Fetch) -> Result<()> {
    let (flags, names): (Vec<&str>, Vec<&str>) = args
        .iter()
        .map(String::as_str)
        .partition(|a| a.starts_with("--"));
    if let Some(f) = flags
        .iter()
        .find(|f| !["--write", "--diff", "--check"].contains(f))
    {
        return fail(format!(
            "update does not know {f}. It takes part names, --diff, --write and --check."
        ));
    }
    let (write, show, check) = (
        flags.contains(&"--write"),
        flags.contains(&"--diff"),
        flags.contains(&"--check"),
    );
    let root = io.cwd.clone();
    if !is_project(&root) {
        return fail(
            "there is no project here: no package.json, Cargo.toml, Astro config or mz.lock. Run mz update in the project's own folder.",
        );
    }
    let fetch = Remember {
        inner: fetch,
        answers: Mutex::default(),
    };
    let data = load(&fetch)?;
    let lock = Lock::read(&root).map_err(CliError::Msg)?;

    // ---- The parts ------------------------------------------------------------------------
    let alias = layout::alias_dir(&root);
    let mut found = find(&root, &alias, &lock, &data);
    if !names.is_empty() {
        for n in &names {
            if !found.iter().any(|f| f.part == *n) {
                return fail(format!(
                    "{n} is not in this project. `mz add {n}` brings it."
                ));
            }
        }
        found.retain(|f| names.contains(&f.part.as_str()));
    }
    warm(&fetch, &found)?;

    let mut state: BTreeMap<String, State> = BTreeMap::new();
    let mut plans: Vec<InstallPlan> = Vec::new();
    let mut unsure: Vec<String> = Vec::new();
    let mut notes: BTreeMap<String, String> = BTreeMap::new();
    for target in [Target::Tsx, Target::Astro] {
        let mut roots: Vec<String> = Vec::new();
        for f in found.iter().filter(|f| f.target == target) {
            let url = item_url_for(&f.part, target);
            let Some(item) = find_item(&fetch, &url).map_err(CliError::Msg)? else {
                continue;
            };
            let place = |to: &str| layout::place(&root, target, &alias, to);
            let here = item
                .files
                .iter()
                .any(|x| place(&destination_for(x)) == f.path);
            if here && !roots.contains(&url) {
                roots.push(url);
            }
        }
        let Some(folder) = styles::folder(target).filter(|_| !roots.is_empty()) else {
            continue;
        };
        let project = Project {
            alias: match target {
                Target::Tsx => alias.clone(),
                _ => String::new(),
            },
            // The project has its values already: in `mz`'s folder, or in a sheet of its own.
            leave_out: if root.join(format!("{alias}{folder}/tokens.css")).is_file()
                || root.join(format!("{folder}/tokens.css")).is_file()
            {
                Vec::new()
            } else {
                vec![styles::TOKENS.into()]
            },
        };
        let items = resolve_closures(&fetch, &roots, 2000).map_err(CliError::Msg)?;
        let plan = plan_for(&items, target, &root, &project).map_err(CliError::Msg)?;
        for w in plan.writes.iter().filter(|w| w.exists) {
            let (Some(new), Ok(old)) = (
                planned_bytes(&plan, &w.path),
                crate::pathsafe::safe_read(&root, &w.path),
            ) else {
                continue;
            };
            let new = fingerprint(&new);
            let written = lock.files.get(&w.path).map(|e| e.fingerprint.clone());
            let name = w.path.rsplit('/').next().unwrap_or_default();
            let past = data.past.get(name);
            let (old, note) = under_note(&old, &|f| {
                *f == new || written.as_ref() == Some(f) || past.is_some_and(|p| p.contains(f))
            });
            if !note.is_empty() {
                notes.insert(w.path.clone(), note);
            }
            let released = past.is_some_and(|p| p.contains(&old));
            let s = if old == new {
                State::Current
            } else if written.as_ref() == Some(&old) || released {
                State::Old
            } else if let Some(written) = written {
                State::Yours {
                    newer: written != new,
                }
            } else {
                unsure.push(w.path.clone());
                continue;
            };
            state.insert(w.path.clone(), s);
        }
        plans.push(plan);
    }
    let old: Vec<String> = state
        .iter()
        .filter(|(_, s)| **s == State::Old)
        .map(|(p, _)| p.clone())
        .collect();
    // A new file comes along only when something that needs it is being replaced.
    let wanted = |plan: &InstallPlan| plan.writes.iter().any(|w| old.contains(&w.path));
    let new: Vec<String> = plans
        .iter()
        .filter(|p| wanted(p))
        .flat_map(|p| &p.writes)
        .filter(|w| !w.exists)
        .map(|w| w.path.clone())
        .collect();

    // ---- The project's own stylesheets and code ---------------------------------------------
    let whole = names.is_empty();
    let mut sheets: Vec<(String, String, Vec<tokens::Change>)> = Vec::new();
    let mut by_hand: Vec<ByHand> = Vec::new();
    let mut whole_copy: Option<(String, String)> = None;
    if whole {
        let all = own_sheets(&root);
        whole_copy = all
            .iter()
            .find(|(_, t)| tokens::is_whole_copy(t, &data.tokens))
            .cloned();
        sheets = old_values(all, &data);
        by_hand = needs_a_person(&root, &data, &state)?;
    }

    // ---- Say it -------------------------------------------------------------------------------
    writeln!(
        io.out,
        "mz update: this project beside Mzizi {}",
        data.through
    )?;
    let text = |path: &str| -> (String, String) {
        let new = plans.iter().find_map(|p| planned_bytes(p, path));
        (
            std::fs::read_to_string(root.join(path)).unwrap_or_default(),
            String::from_utf8_lossy(&new.unwrap_or_default()).into_owned(),
        )
    };
    if !old.is_empty() {
        writeln!(
            io.out,
            "\n{} old, and not changed here:",
            files(old.len(), "is", "are")
        )?;
        for p in &old {
            let (a, b) = text(p);
            let b = format!("{}{b}", notes.get(p).map_or("", String::as_str));
            let note = if notes.contains_key(p) {
                ", and your note at the top stays"
            } else {
                ""
            };
            writeln!(io.out, "  {p}  ({}{note})", diff::count(&a, &b))?;
            if show {
                write!(io.out, "{}", diff::render(&a, &b))?;
            }
        }
    }
    if !new.is_empty() {
        writeln!(io.out, "\n{} with them:", files(new.len(), "comes", "come"))?;
        for p in &new {
            writeln!(io.out, "  {p}")?;
        }
    }
    let yours: Vec<(&String, bool)> = state
        .iter()
        .filter_map(|(p, s)| match s {
            State::Yours { newer } => Some((p, *newer)),
            _ => None,
        })
        .collect();
    if !yours.is_empty() {
        writeln!(
            io.out,
            "\n{} changed here, so {} as {}:",
            files(yours.len(), "was", "were"),
            if yours.len() == 1 {
                "it stays"
            } else {
                "they stay"
            },
            if yours.len() == 1 {
                "it is"
            } else {
                "they are"
            },
        )?;
        for (p, newer) in &yours {
            let note = if *newer {
                "  (Mzizi has a newer one)"
            } else {
                ""
            };
            writeln!(io.out, "  {p}{note}")?;
            if show && *newer {
                let (a, b) = text(p);
                write!(io.out, "{}", diff::render(&a, &b))?;
            }
        }
    }
    if !unsure.is_empty() {
        writeln!(
            io.out,
            "\n{} a part's name but {} no version Mzizi released, so {} left alone:",
            files(unsure.len(), "has", "have"),
            if unsure.len() == 1 { "is" } else { "are" },
            if unsure.len() == 1 {
                "it is"
            } else {
                "they are"
            },
        )?;
        for p in &unsure {
            writeln!(io.out, "  {p}")?;
        }
        writeln!(
            io.out,
            "  To take Mzizi's own in place of one: mz add <name> --overwrite, then look at git diff."
        )?;
    }
    for (path, _, changes) in &sheets {
        let (values, added) = (
            changes.iter().filter(|c| c.from.is_some()).count(),
            changes.iter().filter(|c| c.from.is_none()).count(),
        );
        let more = match added {
            0 => String::new(),
            1 => ", and 1 token is missing".into(),
            n => format!(", and {n} tokens are missing"),
        };
        writeln!(
            io.out,
            "\n{values} token {} in {path}{more}:",
            if values == 1 {
                "has an old value"
            } else {
                "values are old"
            }
        )?;
        for c in changes {
            if let Some(from) = &c.from {
                writeln!(io.out, "  {}  {}: {from} -> {}", c.line, c.name, c.to)?;
            }
        }
        let missing: BTreeSet<&str> = changes
            .iter()
            .filter(|c| c.from.is_none())
            .map(|c| c.name.as_str())
            .collect();
        if !missing.is_empty() {
            let names: Vec<&str> = missing.into_iter().collect();
            writeln!(io.out, "  new: {}", names.join(", "))?;
        }
    }
    if let Some((path, _)) = whole_copy.as_ref() {
        writeln!(
            io.out,
            "\n{path} holds a copy of Mzizi's whole sheet. Its values are kept up to date here, its other rules are not. To have mz keep all of it: take that part out, run `mz add {}`, and import styles/mzizi/index.css there.",
            styles::TAILWIND
        )?;
    }
    if !by_hand.is_empty() {
        const SHOWN: usize = 40;
        writeln!(
            io.out,
            "\n{} a person to change {}:",
            match by_hand.len() {
                1 => "1 line needs".to_string(),
                n => format!("{n} lines need"),
            },
            if by_hand.len() == 1 { "it" } else { "them" },
        )?;
        let limit = if show { by_hand.len() } else { SHOWN };
        for h in by_hand.iter().take(limit) {
            writeln!(io.out, "  {}:{}  {}", h.path, h.line, h.what)?;
        }
        if by_hand.len() > limit {
            writeln!(
                io.out,
                "  and {} more; --diff lists every one",
                by_hand.len() - limit
            )?;
        }
    }

    let (behind, unknown) = if whole {
        crates::behind(&root, &fetch)
    } else {
        Default::default()
    };
    if !behind.is_empty() {
        writeln!(
            io.out,
            "\nRust parts come from their crates, and these are old:"
        )?;
        for b in &behind {
            writeln!(
                io.out,
                "  {} {} (newest {}):  {}",
                b.name, b.here, b.newest, b.command
            )?;
        }
    }
    if !unknown.is_empty() {
        let names: Vec<&str> = unknown.iter().map(String::as_str).collect();
        writeln!(
            io.out,
            "\ncrates.io did not answer, so these were not compared: {}",
            names.join(", ")
        )?;
    }
    // The sheet `mz` writes itself: its rules can change when no part does.
    let mut classes_old = false;
    for (target, at) in [(Target::Tsx, alias.as_str()), (Target::Astro, "")] {
        let path = format!(
            "{at}{}/{}",
            styles::folder(target).unwrap_or_default(),
            classes::SHEET
        );
        let Ok(here) = std::fs::read_to_string(root.join(&path)) else {
            continue;
        };
        let now = classes::sheet_for(&root, target, &fetch).map_err(CliError::Msg)?;
        if whole && now.is_some_and(|now| now != here) {
            classes_old = true;
            writeln!(
                io.out,
                "\n{path} is old; mz writes it again from the parts here."
            )?;
        }
    }
    let changes = usize::from(classes_old)
        + old.len()
        + new.len()
        + sheets.iter().map(|s| s.2.len()).sum::<usize>();
    if changes == 0 {
        let rest = if by_hand.is_empty()
            && yours.is_empty()
            && unsure.is_empty()
            && behind.is_empty()
            && unknown.is_empty()
        {
            "Everything here is Mzizi's newest."
        } else {
            "Nothing else here is old."
        };
        writeln!(io.out, "\n{rest}")?;
    } else if write {
        let mut load_first = String::new();
        for plan in &plans {
            if wanted(plan) {
                apply_plan_with(plan, &root, &|p| old.iter().any(|o| o == p))
                    .map_err(CliError::Msg)?;
                for (path, note) in notes.iter().filter(|(p, _)| old.contains(p)) {
                    if let Some(body) = planned_bytes(plan, path) {
                        let text = [note.as_bytes(), &body].concat();
                        crate::pathsafe::safe_write(&root, path, &text).map_err(CliError::Msg)?;
                    }
                }
            }
            let at = if plan.target == Target::Tsx {
                alias.as_str()
            } else {
                ""
            };
            if let Some(path) =
                styles::keep(&root, plan.target, at, &fetch).map_err(CliError::Msg)?
                && !styles::is_loaded(&root)
            {
                load_first = styles::how_to_load(&root, &path);
            }
        }
        for (path, css, changes) in &sheets {
            let new = tokens::apply(css, changes);
            crate::pathsafe::safe_write(&root, path, new.as_bytes()).map_err(CliError::Msg)?;
        }
        writeln!(
            io.out,
            "\nReplaced {} file(s), added {}, and changed {} stylesheet(s). Look at them with git diff.",
            old.len(),
            new.len(),
            sheets.len()
        )?;
        if !load_first.is_empty() {
            writeln!(io.out, "\nStill to do, load the styles, once. {load_first}")?;
        }
        let missing = missing_packages(&root, plans.iter().filter(|p| wanted(p)));
        if !missing.is_empty() {
            writeln!(
                io.out,
                "\nStill to do, add the npm dependencies:\n  npm install {}",
                missing.join(" ")
            )?;
        }
    } else {
        writeln!(
            io.out,
            "\nNothing was written. `mz update --diff` shows each change, and `mz update --write` makes them."
        )?;
    }
    if check && !write && changes + by_hand.len() + behind.len() + unknown.len() > 0 {
        return Err(CliError::CheckFailed);
    }
    Ok(())
}

/// A file's fingerprint, and the comment a person put above the part, such as where the copy came
/// from. `known` says which fingerprints are Mzizi's: when the whole file is not one and what is
/// under the comment is, the comment is a note and not a change to the part.
fn under_note(bytes: &[u8], known: &dyn Fn(&String) -> bool) -> (String, String) {
    let whole = fingerprint(bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return (whole, String::new());
    };
    if known(&whole) {
        return (whole, String::new());
    }
    let (mut at, mut block) = (0, false);
    for line in text.split_inclusive('\n') {
        let l = line.trim();
        if !(block || l.is_empty() || l.starts_with("//") || l.starts_with("/*")) {
            break;
        }
        block = (block || l.starts_with("/*")) && !l.ends_with("*/");
        at += line.len();
        if !block {
            let rest = fingerprint(&bytes[at..]);
            if known(&rest) {
                // The blank lines between the two go with the note.
                at = text.len() - text[at..].trim_start().len();
                return (rest, text[..at].to_string());
            }
        }
    }
    (whole, String::new())
}

/// True for a folder that holds a project, so that a CI job in the wrong one does not pass.
fn is_project(root: &Path) -> bool {
    [
        "mz.lock",
        "package.json",
        "Cargo.toml",
        "components.json",
        "Package.swift",
        "build.gradle",
        "build.gradle.kts",
    ]
    .iter()
    .any(|f| root.join(f).is_file())
        || detect_target(root).target.is_some()
}

fn fail<T>(m: impl Into<String>) -> Result<T> {
    Err(CliError::Msg(m.into()))
}

/// `1 file is` or `3 files are`.
fn files(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 file {one}")
    } else {
        format!("{n} files {many}")
    }
}

fn load(fetch: &dyn Fetch) -> Result<Data> {
    let item = find_item(fetch, &item_url_for(DATA, Target::Tsx)).map_err(CliError::Msg)?;
    let Some(text) = item.and_then(|i| i.files.into_iter().next()?.content) else {
        return fail(
            "this registry does not say what its earlier releases were, so there is nothing to compare with. It does from Mzizi 5.",
        );
    };
    let data: Data = serde_json::from_str(&text)
        .map_err(|e| CliError::Msg(format!("{DATA} is not readable: {e}")))?;
    if data.format != 1 {
        return fail("the registry's update data is for a newer mz. Update mz and try again.");
    }
    Ok(data)
}

/// The project's files that the record names, or that carry a part's name in a folder Mzizi
/// installs into.
fn find(root: &Path, alias: &str, lock: &Lock, data: &Data) -> Vec<Found> {
    let mut found = Vec::new();
    for path in styles::sources(root, &["tsx", "ts", "astro", "css"]) {
        if let Some(entry) = lock.files.get(&path) {
            let target = match entry.kind.as_str() {
                "astro" => Target::Astro,
                "tsx" => Target::Tsx,
                _ => continue,
            };
            found.push(Found {
                part: entry.part.clone(),
                path,
                target,
            });
            continue;
        }
        let name = path.rsplit('/').next().unwrap_or_default();
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        if !data.past.contains_key(name) {
            continue;
        }
        let astro = ["src/components/mzizi/", "src/styles/mzizi/"]
            .iter()
            .any(|d| path.starts_with(d))
            && (ext == "astro" || root.join("src/components/mzizi").is_dir());
        let react = path
            .strip_prefix(alias)
            .is_some_and(|p| layout::ALIASED.iter().any(|d| p.starts_with(d)));
        if !astro && !react {
            continue;
        }
        // The registry names the place without the project's own `src/`.
        let place = path.strip_prefix(alias).unwrap_or(&path);
        let place = place.strip_prefix("src/").unwrap_or(place);
        let held = data.shared.get(place).and_then(|parts| {
            let bytes = std::fs::read(root.join(&path)).ok()?;
            parts.get(&fingerprint(&bytes))
        });
        found.push(Found {
            part: held
                .or_else(|| data.installed.get(place))
                .cloned()
                .unwrap_or_else(|| stem.to_string()),
            path,
            target: if astro { Target::Astro } else { Target::Tsx },
        });
    }
    found
}

/// Ask for every part side by side, so a big project does not wait for one at a time.
fn warm(fetch: &dyn Fetch, found: &[Found]) -> Result<()> {
    let urls: BTreeSet<String> = found
        .iter()
        .map(|f| item_url_for(&f.part, f.target))
        .collect();
    let urls: Vec<String> = urls.into_iter().collect();
    for group in urls.chunks(8) {
        std::thread::scope(|s| {
            let asked: Vec<_> = group
                .iter()
                .map(|u| s.spawn(move || find_item(fetch, u).map(|_| ())))
                .collect();
            asked
                .into_iter()
                .try_for_each(|h| h.join().expect("fetch thread"))
        })
        .map_err(CliError::Msg)?;
    }
    Ok(())
}

static MZIZI_VALUES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"--(?:mineral-|heritage-|color-)(?:cobalt|tanzanite|malachite|gold|terracotta)\s*:")
        .expect("static pattern")
});

/// The project's own stylesheets: path and text.
fn own_sheets(root: &Path) -> Vec<(String, String)> {
    styles::sources(root, &["css"])
        .into_iter()
        .filter(|p| !styles::is_ours(p))
        .filter_map(|p| Some((p.clone(), std::fs::read_to_string(root.join(&p)).ok()?)))
        .collect()
}

/// Those that hold Mzizi's values, with what is old in them.
fn old_values(
    all: Vec<(String, String)>,
    data: &Data,
) -> Vec<(String, String, Vec<tokens::Change>)> {
    let known: BTreeSet<String> = all.iter().flat_map(|(_, t)| tokens::defined(t)).collect();
    all.into_iter()
        .filter(|(_, t)| MZIZI_VALUES.is_match(t))
        .filter_map(|(p, t)| {
            let c = tokens::changes(&t, &data.tokens, &known);
            (!c.is_empty()).then_some((p, t, c))
        })
        .collect()
}

/// The lines only a person can change: styles that are not allowed, token names that are gone and
/// parts that have a new name. Mzizi's own files are left out; replacing them is the fix.
fn needs_a_person(
    root: &Path,
    data: &Data,
    state: &BTreeMap<String, State>,
) -> Result<Vec<ByHand>> {
    let banned: Vec<(Regex, String)> = data
        .banned
        .iter()
        .map(|b| {
            let what = format!("{}. Use {}", b.why, b.instead);
            Regex::new(&b.pattern)
                .map(|r| (r, what))
                .map_err(|e| CliError::Msg(format!("{DATA}: {e}")))
        })
        .collect::<Result<_>>()?;
    let mut out = Vec::new();
    for path in styles::sources(
        root,
        &["tsx", "jsx", "astro", "css", "html", "vue", "svelte"],
    ) {
        let mzizis = matches!(state.get(&path), Some(State::Current | State::Old));
        if mzizis || styles::is_ours(&path) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(&path)) else {
            continue;
        };
        let stem = path.rsplit('/').next().unwrap_or_default();
        let stem = stem.split('.').next().unwrap_or_default();
        if let Some(now) = data.renames.get(stem) {
            out.push(ByHand {
                path: path.clone(),
                line: 1,
                what: format!("{stem} is now {now}. `mz add {now}`, then change the imports"),
            });
        }
        for (i, line) in text.lines().enumerate() {
            let start = line.trim_start();
            if ["//", "*", "/*", "<!--"]
                .iter()
                .any(|c| start.starts_with(c))
            {
                continue;
            }
            let styles = banned.iter().filter(|(r, _)| r.is_match(line));
            let gone = data
                .retired
                .iter()
                .filter(|(name, _)| line.contains(&format!("var({name})")));
            let what = styles
                .map(|(_, w)| w.clone())
                .chain(gone.map(|(name, now)| format!("{name} is gone. Use {now}")));
            out.extend(what.map(|what| ByHand {
                path: path.clone(),
                line: i + 1,
                what,
            }));
        }
    }
    Ok(out)
}

/// The npm packages these plans need that `package.json` does not have.
fn missing_packages<'a>(root: &Path, plans: impl Iterator<Item = &'a InstallPlan>) -> Vec<String> {
    let package: serde_json::Value = std::fs::read_to_string(root.join("package.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let has = |name: &str| {
        ["dependencies", "devDependencies", "peerDependencies"]
            .iter()
            .any(|k| package[k].get(name).is_some())
    };
    plans
        .flat_map(|p| p.npm_dependencies.clone())
        .filter(|n| !has(n))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
