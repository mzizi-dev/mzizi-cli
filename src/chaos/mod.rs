//! `mz chaos run`: a seeded fault plan against a service or a test command (N8 assurance).
//!
//! `mz` stands between the service and one of its dependencies ([`proxy`]), draws faults from
//! `mzizi-chaos-engine` and reports whether the service kept its promises. Two targets:
//!
//! - **a URL**: `mz` checks that the service answers with no faults, sends it the plan's
//!   requests one at a time while the dependency misbehaves, stops the faults and waits for
//!   the service to recover. Each answer must come within the deadline, and an error must be
//!   an RFC 9457 problem document.
//! - **a command**: `mz` runs it with the proxy's address in `MZ_CHAOS_URL`. The command's
//!   own assertions decide, through its exit status.
//!
//! Exit status: 0 the rules held, 1 a rule broke, 2 the run proved nothing (a usage problem, a
//! production environment, an unhealthy service, or no fault reached it).

mod proxy;

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mzizi_chaos_engine::{Engine, Fault, Plan};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{CliError, Env, Io, Result};
use proxy::Proxy;

/// A plan file. The fault fields are `contracts/lib/chaos-engine.contract.json`'s, so one
/// file works for every build of the engine; the rest say how `mz` runs it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct PlanFile {
    seed: u64,
    unreachable_rate: f64,
    timeout_rate: f64,
    error_rate: f64,
    latency_rate: f64,
    latency_min_ms: u64,
    latency_max_ms: u64,
    error_statuses: Vec<u16>,
    /// How many requests to send to a URL target.
    requests: u32,
    /// How long the service has to answer each one.
    deadline_ms: u64,
    /// How long the service has to serve again once the faults stop.
    recover_ms: u64,
    /// Where the proxy listens. Port 0 picks a free one.
    listen: String,
    /// The real dependency. Without one, the proxy answers `200 {}`.
    upstream: Option<String>,
}

impl Default for PlanFile {
    fn default() -> Self {
        let p = Plan::default();
        PlanFile {
            seed: p.seed,
            unreachable_rate: p.unreachable_rate,
            timeout_rate: p.timeout_rate,
            error_rate: p.error_rate,
            latency_rate: p.latency_rate,
            latency_min_ms: p.latency_min_ms,
            latency_max_ms: p.latency_max_ms,
            error_statuses: p.error_statuses,
            requests: 50,
            deadline_ms: 10_000,
            recover_ms: 60_000,
            listen: "127.0.0.1:0".into(),
            upstream: None,
        }
    }
}

impl PlanFile {
    fn engine_plan(&self) -> Plan {
        Plan {
            seed: self.seed,
            unreachable_rate: self.unreachable_rate,
            timeout_rate: self.timeout_rate,
            error_rate: self.error_rate,
            latency_rate: self.latency_rate,
            latency_min_ms: self.latency_min_ms,
            latency_max_ms: self.latency_max_ms,
            error_statuses: self.error_statuses.clone(),
        }
    }
}

/// Print `error: ...` and exit 2: the run did not happen, or proved nothing.
fn refuse<T>(io: &mut Io<'_>, m: impl std::fmt::Display) -> Result<T> {
    writeln!(io.err, "error: {m}")?;
    Err(CliError::Exit(2))
}

struct Args {
    plan: String,
    target: String,
    upstream: Option<String>,
    listen: Option<String>,
    seed: Option<u64>,
    requests: Option<u32>,
    json: bool,
}

fn parse_args(args: &[String]) -> std::result::Result<Args, String> {
    let (mut plan, mut target, mut upstream, mut listen) = (None, None, None, None);
    let (mut seed, mut requests, mut json) = (None, None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| it.next().cloned())
                .filter(|v| !v.trim().is_empty())
                .ok_or(format!("{name} needs a value"))
        };
        match name {
            "--json" => json = true,
            "--target" => target = Some(value()?),
            "--upstream" => upstream = Some(value()?),
            "--listen" => listen = Some(value()?),
            "--seed" => {
                seed = Some(
                    value()?
                        .parse()
                        .map_err(|_| "--seed must be a whole number")?,
                );
            }
            "--requests" => {
                requests = Some(
                    value()?
                        .parse()
                        .map_err(|_| "--requests must be a whole number")?,
                );
            }
            n if n.starts_with('-') => return Err(format!("unknown option {n}")),
            _ if plan.is_none() => plan = Some(a.clone()),
            _ => return Err(format!("unexpected argument {a}")),
        }
    }
    Ok(Args {
        plan: plan.ok_or("chaos run needs a plan file, e.g. `mz chaos run chaos/plan.json --target http://localhost:8787/`. `mz add chaos` writes one")?,
        target: target.ok_or("chaos run needs --target: the URL of the service, or a test command")?,
        upstream,
        listen,
        seed,
        requests,
        json,
    })
}

/// The environment name chaos is judged on. Any variable that says production wins.
fn environment(env: &Env) -> &str {
    let named = ["ENVIRONMENT", "NODE_ENV"].map(|k| env.get_trimmed(k));
    named
        .iter()
        .flatten()
        .find(|v| v.to_ascii_lowercase().starts_with("prod"))
        .or(named.iter().flatten().next())
        .copied()
        .unwrap_or_default()
}

/// `mz chaos run <plan.json> --target <url | command>`.
pub fn cmd_chaos(args: &[String], io: &mut Io<'_>) -> Result<()> {
    match args.split_first() {
        Some((sub, rest)) if sub == "run" => run(rest, io),
        Some((sub, _)) => refuse(io, format!("chaos has one command, `run` (got {sub})")),
        None => refuse(io, "usage: mz chaos run <plan.json> --target <url|command>"),
    }
}

fn run(args: &[String], io: &mut Io<'_>) -> Result<()> {
    let args = match parse_args(args) {
        Ok(a) => a,
        Err(m) => return refuse(io, m),
    };
    let text = match std::fs::read_to_string(io.cwd.join(&args.plan)) {
        Ok(t) => t,
        Err(e) => return refuse(io, format!("cannot read {}: {e}", args.plan)),
    };
    let mut plan: PlanFile = match serde_json::from_str(&text) {
        Ok(p) => p,
        Err(e) => return refuse(io, format!("{} is not a chaos plan: {e}", args.plan)),
    };
    plan.seed = args.seed.unwrap_or(plan.seed);
    plan.requests = args.requests.unwrap_or(plan.requests);
    plan.upstream = args.upstream.clone().or(plan.upstream);
    if let Some(l) = &args.listen {
        plan.listen.clone_from(l);
    }
    if plan.requests == 0 {
        return refuse(io, "a plan needs at least one request");
    }
    if let Some(u) = &plan.upstream
        && !is_url(u)
    {
        return refuse(
            io,
            format!("upstream must be an http or https URL (got {u})"),
        );
    }

    // The guard: no flag gets past it, and an environment nobody named counts as production.
    let named = environment(&io.env).to_string();
    let engine = match Engine::new(plan.engine_plan(), &named) {
        Ok(e) => e,
        Err(mzizi_chaos_engine::ChaosError::Production) => {
            let got = if named.is_empty() {
                "it is not set".to_string()
            } else {
                format!("it is \"{named}\"")
            };
            return refuse(
                io,
                format!(
                    "chaos refuses to run in production. Set ENVIRONMENT to test, ci, development, dev or staging ({got})"
                ),
            );
        }
        Err(e) => return refuse(io, e),
    };
    let proxy = match Proxy::start(&plan.listen, plan.upstream.as_deref(), engine) {
        Ok(p) => p,
        Err(m) => return refuse(io, m),
    };

    let report = if is_url(&args.target) {
        against_url(&args.target, &plan, &proxy, io)?
    } else {
        against_command(&args.target, &plan, &proxy, args.json, io)?
    };
    let faults = proxy.log();
    if args.json {
        let v = report.to_json(&args.target, &plan, &faults);
        writeln!(
            io.out,
            "{}",
            serde_json::to_string_pretty(&v).expect("a Value always serialises")
        )?;
    } else {
        report.print(&args, &plan, &faults, io)?;
    }
    if !report.broken.is_empty() {
        return Err(CliError::Exit(1));
    }
    // A pass with no fault in it is not a pass.
    if faults.is_empty() {
        return refuse(
            io,
            format!(
                "the target never called {}, so nothing was tested. Point its dependency there: MZ_CHAOS_URL holds the address for a command, and `listen` in the plan (or --listen) fixes the port for a service",
                proxy.url()
            ),
        );
    }
    if faults.iter().all(|f| *f == Fault::None) {
        return refuse(
            io,
            format!(
                "seed {} drew no fault in {} call(s), so nothing was tested. Raise the rates or send more requests",
                plan.seed,
                faults.len()
            ),
        );
    }
    Ok(())
}

fn is_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

struct Broken {
    /// The request, counted from 1; `None` for the run as a whole.
    request: Option<u32>,
    rule: &'static str,
    detail: String,
    faults: Vec<Fault>,
}

#[derive(Default)]
struct Report {
    /// Requests sent; 0 for a command.
    sent: u32,
    served: u32,
    failed_closed: u32,
    broken: Vec<Broken>,
    recovered_ms: Option<u128>,
}

enum Answer {
    Served,
    FailedClosed,
    Broke(&'static str, String),
}

fn against_url(url: &str, plan: &PlanFile, proxy: &Proxy, io: &mut Io<'_>) -> Result<Report> {
    let client = match reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(plan.deadline_ms))
        .build()
    {
        Ok(c) => c,
        Err(e) => return refuse(io, e),
    };
    writeln!(
        io.err,
        "faults come from {}; {url} must use it as its dependency",
        proxy.url()
    )?;
    match ask(&client, url, plan.deadline_ms) {
        Answer::Served => {}
        Answer::FailedClosed => {
            return refuse(
                io,
                format!(
                    "{url} answers with an error before any fault, so there is nothing to test yet"
                ),
            );
        }
        Answer::Broke(_, why) => {
            return refuse(io, format!("{url} is not healthy before any fault: {why}"));
        }
    }

    let mut r = Report::default();
    proxy.arm(true);
    let mut seen = 0;
    for n in 1..=plan.requests {
        r.sent = n;
        let answer = ask(&client, url, plan.deadline_ms);
        let log = proxy.log();
        let faults = log[seen..].to_vec();
        seen = log.len();
        match answer {
            Answer::Served => r.served += 1,
            Answer::FailedClosed => r.failed_closed += 1,
            Answer::Broke(rule, detail) => r.broken.push(Broken {
                request: Some(n),
                rule,
                detail,
                faults,
            }),
        }
    }
    proxy.arm(false);

    let start = Instant::now();
    let limit = Duration::from_millis(plan.recover_ms);
    loop {
        if matches!(ask(&client, url, plan.deadline_ms), Answer::Served) {
            r.recovered_ms = Some(start.elapsed().as_millis());
            break;
        }
        if start.elapsed() >= limit {
            r.broken.push(Broken {
                request: None,
                rule: "recovers",
                detail: format!(
                    "still not serving {} ms after the faults stopped",
                    plan.recover_ms
                ),
                faults: vec![],
            });
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(r)
}

/// One GET, judged.
fn ask(client: &reqwest::blocking::Client, url: &str, deadline_ms: u64) -> Answer {
    let res = match client.get(url).send() {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            return Answer::Broke("answers-in-time", format!("no answer in {deadline_ms} ms"));
        }
        Err(e) => return Answer::Broke("answers", format!("no answer: {}", root_cause(&e))),
    };
    let status = res.status().as_u16();
    if status < 400 {
        return Answer::Served;
    }
    let kind = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("no content type")
        .to_string();
    let body = match res.bytes() {
        Ok(b) => b,
        Err(e) if e.is_timeout() => {
            return Answer::Broke(
                "answers-in-time",
                format!("{status}, and its body did not finish in {deadline_ms} ms"),
            );
        }
        Err(e) => return Answer::Broke("answers", format!("{status}, then {}", root_cause(&e))),
    };
    match problem_fault(status, &kind, &body) {
        None => Answer::FailedClosed,
        Some(why) => Answer::Broke("problem-details", why),
    }
}

fn root_cause(e: &dyn std::error::Error) -> String {
    let mut cause = e;
    while let Some(next) = cause.source() {
        cause = next;
    }
    cause.to_string()
}

/// What is wrong with an error answer as an RFC 9457 problem document, if anything.
fn problem_fault(status: u16, content_type: &str, body: &[u8]) -> Option<String> {
    let media = content_type.split(';').next().unwrap_or_default().trim();
    if !media.eq_ignore_ascii_case("application/problem+json") {
        return Some(format!(
            "{status} with {content_type}, not application/problem+json"
        ));
    }
    let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(body) else {
        return Some(format!(
            "{status} whose problem document is not a JSON object"
        ));
    };
    if let Some(s) = m.get("status")
        && s.as_u64() != Some(u64::from(status))
    {
        return Some(format!("{status} whose problem document says status {s}"));
    }
    ["type", "title", "detail", "instance"]
        .into_iter()
        .find(|k| m.get(*k).is_some_and(|v| !v.is_string()))
        .map(|k| format!("{status} whose problem document has a {k} that is not text"))
}

fn against_command(
    command: &str,
    plan: &PlanFile,
    proxy: &Proxy,
    json: bool,
    io: &mut Io<'_>,
) -> Result<Report> {
    let mut c = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", command]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };
    c.current_dir(&io.cwd)
        .env("MZ_CHAOS_URL", proxy.url())
        .env("MZ_CHAOS_SEED", plan.seed.to_string());
    if json {
        // Standard output is the report's alone.
        c.stdout(Stdio::from(std::io::stderr()));
    }
    io.out.flush()?;
    proxy.arm(true);
    let status = c.status();
    proxy.arm(false);
    let mut r = Report::default();
    match status {
        Err(e) => return refuse(io, format!("cannot run the command: {e}")),
        Ok(s) if s.success() => {}
        Ok(s) => r.broken.push(Broken {
            request: None,
            rule: "command",
            detail: format!("the command failed ({s})"),
            faults: vec![],
        }),
    }
    Ok(r)
}

fn fault_text(f: &Fault) -> String {
    match f {
        Fault::None => "no fault".into(),
        Fault::Latency { ms } => format!("{ms} ms late"),
        Fault::Error { status } => format!("error {status}"),
        Fault::Timeout => "never answered".into(),
        Fault::Unreachable => "unreachable".into(),
    }
}

/// The shape `__tests__/fixtures/chaos/seeded.json` uses in the registry.
fn fault_json(f: &Fault) -> Value {
    match f {
        Fault::None => json!({"fault": "none"}),
        Fault::Latency { ms } => json!({"fault": "latency", "ms": ms}),
        Fault::Error { status } => json!({"fault": "error", "status": status}),
        Fault::Timeout => json!({"fault": "timeout"}),
        Fault::Unreachable => json!({"fault": "unreachable"}),
    }
}

impl Report {
    fn to_json(&self, target: &str, plan: &PlanFile, faults: &[Fault]) -> Value {
        let tested = faults.iter().any(|f| *f != Fault::None);
        json!({
            "ok": self.broken.is_empty() && tested,
            "target": target,
            "seed": plan.seed,
            "requests": self.sent,
            "served": self.served,
            "failedClosed": self.failed_closed,
            "recoveredMs": self.recovered_ms.map(|m| m as u64),
            "broken": self.broken.iter().map(|b| json!({
                "request": b.request,
                "rule": b.rule,
                "detail": b.detail,
                "faults": b.faults.iter().map(fault_json).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "faults": faults.iter().map(fault_json).collect::<Vec<_>>(),
        })
    }

    fn print(&self, args: &Args, plan: &PlanFile, faults: &[Fault], io: &mut Io<'_>) -> Result<()> {
        let count = |want: fn(&Fault) -> bool| faults.iter().filter(|f| want(f)).count();
        writeln!(io.out, "chaos: seed {}, target {}", plan.seed, args.target)?;
        writeln!(
            io.out,
            "  {} call(s) reached the dependency: {} untouched, {} late, {} errors, {} never answered, {} unreachable",
            faults.len(),
            count(|f| *f == Fault::None),
            count(|f| matches!(f, Fault::Latency { .. })),
            count(|f| matches!(f, Fault::Error { .. })),
            count(|f| *f == Fault::Timeout),
            count(|f| *f == Fault::Unreachable),
        )?;
        if self.sent > 0 {
            writeln!(
                io.out,
                "  {} request(s): {} served, {} failed closed, {} broke a rule",
                self.sent,
                self.served,
                self.failed_closed,
                self.broken.iter().filter(|b| b.request.is_some()).count()
            )?;
        }
        if let Some(ms) = self.recovered_ms {
            writeln!(io.out, "  serving again {ms} ms after the faults stopped")?;
        }
        for b in &self.broken {
            let who = b
                .request
                .map_or("the run".to_string(), |n| format!("request {n}"));
            let cause = if b.faults.is_empty() {
                String::new()
            } else {
                format!(
                    " (dependency: {})",
                    b.faults
                        .iter()
                        .map(fault_text)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            writeln!(io.out, "  ✖ {who}, {}: {}{cause}", b.rule, b.detail)?;
        }
        if !self.broken.is_empty() {
            writeln!(
                io.out,
                "The same seed gives the same faults: run it again with --seed {}.",
                plan.seed
            )?;
        } else if faults.iter().any(|f| *f != Fault::None) {
            writeln!(io.out, "✔ Every rule held.")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Env {
        Env(pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect())
    }

    #[test]
    fn production_anywhere_wins_over_a_test_name() {
        assert_eq!(environment(&env(&[("ENVIRONMENT", "ci")])), "ci");
        assert_eq!(environment(&env(&[("NODE_ENV", "test")])), "test");
        assert_eq!(environment(&env(&[])), "");
        assert_eq!(
            environment(&env(&[("ENVIRONMENT", "ci"), ("NODE_ENV", "production")])),
            "production"
        );
    }

    #[test]
    fn an_error_must_be_a_problem_document() {
        let ct = "application/problem+json; charset=utf-8";
        assert_eq!(
            problem_fault(503, ct, br#"{"title":"Down","status":503}"#),
            None
        );
        // Every member is optional in RFC 9457.
        assert_eq!(problem_fault(503, ct, b"{}"), None);
        let why = |s, c, b: &[u8]| problem_fault(s, c, b).unwrap();
        assert!(why(502, "text/html", b"<h1>").contains("not application/problem+json"));
        assert!(why(500, ct, b"oops").contains("not a JSON object"));
        assert!(why(500, ct, br#"{"status":200}"#).contains("says status 200"));
        assert!(why(500, ct, br#"{"title":5}"#).contains("title that is not text"));
    }

    #[test]
    fn a_misspelt_plan_field_is_refused() {
        let e = serde_json::from_str::<PlanFile>(r#"{"eror_rate":0.5}"#).unwrap_err();
        assert!(e.to_string().contains("eror_rate"));
    }

    #[test]
    fn options_take_a_value_either_way_and_unknown_ones_are_refused() {
        let v = |a: &[&str]| parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let a = v(&["p.json", "--target=http://x/?a=b", "--seed", "7", "--json"]).unwrap();
        assert_eq!(
            (a.plan.as_str(), a.target.as_str()),
            ("p.json", "http://x/?a=b")
        );
        assert_eq!((a.seed, a.json), (Some(7), true));
        for bad in [
            &["p.json"][..],
            &["--target", "x"],
            &["p.json", "--target"],
            &["p.json", "--target", "x", "--force"],
            &["p.json", "--target", "x", "--seed", "abc"],
        ] {
            assert!(v(bad).is_err(), "{bad:?}");
        }
    }
}
