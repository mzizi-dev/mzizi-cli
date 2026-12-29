//! `mz chaos run` end to end: the real binary, the real proxy, and small services on this
//! machine that do or do not keep their promises. Loopback only.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

/// A free port: bound, read and released, so the plan can name it before `mz` listens there.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn read_head(s: &mut TcpStream) -> String {
    let (mut buf, mut b) = (Vec::new(), [0u8; 1]);
    while !buf.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) => buf.push(b[0]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Call the dependency as a service would: `Some(status)`, or `None` for no usable answer.
fn call(port: u16, timeout: Duration) -> Option<u16> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    s.write_all(b"GET /data HTTP/1.1\r\nhost: dep\r\n\r\n")
        .ok()?;
    let mut all = String::new();
    s.read_to_string(&mut all).ok()?;
    all.split(' ').nth(1)?.parse().ok()
}

/// A service whose answer depends on what its dependency did.
fn service(dependency: u16, on_failure: &'static str) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            read_head(&mut s);
            let answer = match call(dependency, Duration::from_millis(300)) {
                Some(200) => "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                _ => on_failure,
            };
            let _ = s.write_all(answer.as_bytes());
        }
    });
    port
}

const PROBLEM: &str = "HTTP/1.1 503 Down\r\ncontent-type: application/problem+json\r\nconnection: close\r\n\r\n{\"title\":\"Down\",\"status\":503}";
const BARE_ERROR: &str =
    "HTTP/1.1 502 Bad\r\ncontent-type: text/html\r\nconnection: close\r\n\r\n<h1>Bad gateway</h1>";
const LAST_GOOD: &str = "HTTP/1.1 200 OK\r\ncontent-length: 3\r\nconnection: close\r\n\r\nold";

fn plan(dir: &Path, listen: u16, extra: &str) {
    let text = format!(
        r#"{{"seed":42,"unreachable_rate":0.1,"timeout_rate":0.1,"error_rate":0.3,"latency_rate":0.1,
            "latency_min_ms":1,"latency_max_ms":20,"requests":20,"deadline_ms":3000,"recover_ms":2000,
            "listen":"127.0.0.1:{listen}"{extra}}}"#
    );
    std::fs::write(dir.join("plan.json"), text).unwrap();
}

fn mz(dir: &Path, environment: Option<&str>, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mz"));
    c.current_dir(dir)
        .args(["chaos", "run", "plan.json"])
        .args(args)
        .env_remove("NODE_ENV")
        .env_remove("ENVIRONMENT");
    if let Some(e) = environment {
        c.env("ENVIRONMENT", e);
    }
    c.output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn json(o: &Output) -> serde_json::Value {
    serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}{}", text(&o.stdout), text(&o.stderr)))
}

#[test]
fn a_service_that_fails_closed_with_problem_documents_passes() {
    let (d, dep) = (tempfile::tempdir().unwrap(), free_port());
    plan(d.path(), dep, "");
    let target = format!("http://127.0.0.1:{}/", service(dep, PROBLEM));
    let o = mz(d.path(), Some("ci"), &["--target", &target, "--json"]);
    let v = json(&o);
    assert_eq!(o.status.code(), Some(0), "{v:#}");
    assert_eq!(v["ok"], true);
    assert_eq!(v["requests"], 20);
    assert!(v["failedClosed"].as_u64().unwrap() > 0, "{v:#}");
    assert_eq!(
        v["served"].as_u64().unwrap() + v["failedClosed"].as_u64().unwrap(),
        20
    );
    assert!(v["recoveredMs"].is_u64());
}

#[test]
fn a_service_that_serves_the_last_good_answer_passes() {
    let (d, dep) = (tempfile::tempdir().unwrap(), free_port());
    plan(d.path(), dep, "");
    let target = format!("http://127.0.0.1:{}/", service(dep, LAST_GOOD));
    let o = mz(d.path(), Some("test"), &["--target", &target]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let out = text(&o.stdout);
    assert!(
        out.contains("20 served, 0 failed closed, 0 broke a rule"),
        "{out}"
    );
    assert!(out.contains("Every rule held"), "{out}");
}

#[test]
fn a_bare_error_page_breaks_the_problem_details_rule_and_names_the_fault() {
    let (d, dep) = (tempfile::tempdir().unwrap(), free_port());
    plan(d.path(), dep, "");
    let target = format!("http://127.0.0.1:{}/", service(dep, BARE_ERROR));
    let o = mz(d.path(), Some("ci"), &["--target", &target]);
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(
        out.contains(
            "problem-details: 502 with text/html, not application/problem+json (dependency: "
        ),
        "{out}"
    );
    assert!(out.contains("--seed 42"), "{out}");
}

#[test]
fn a_service_that_goes_silent_breaks_the_deadline_rule() {
    // It waits for its dependency for ever, so a dependency that never answers takes it down.
    let (d, dep) = (tempfile::tempdir().unwrap(), free_port());
    let text_plan = format!(
        r#"{{"seed":1,"timeout_rate":1.0,"requests":1,"deadline_ms":400,"recover_ms":3000,"listen":"127.0.0.1:{dep}"}}"#
    );
    std::fs::write(d.path().join("plan.json"), text_plan).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            std::thread::spawn(move || {
                read_head(&mut s);
                if call(dep, Duration::from_secs(60)) == Some(200) {
                    let _ = s.write_all(LAST_GOOD.as_bytes());
                }
            });
        }
    });
    let target = format!("http://127.0.0.1:{port}/");
    let o = mz(d.path(), Some("ci"), &["--target", &target, "--json"]);
    let v = json(&o);
    assert_eq!(o.status.code(), Some(1), "{v:#}");
    assert_eq!(v["broken"][0]["rule"], "answers-in-time");
    assert_eq!(v["broken"][0]["faults"][0]["fault"], "timeout");
}

#[test]
fn the_same_seed_gives_the_same_faults_and_they_match_the_shared_vector() {
    let (d, dep) = (tempfile::tempdir().unwrap(), free_port());
    // The registry's `mixed` case (__tests__/fixtures/chaos/seeded.json) without its slow
    // kinds changed: same seed and rates, so the first seven faults are the vector's.
    let text_plan = format!(
        r#"{{"seed":42,"unreachable_rate":0.05,"timeout_rate":0.05,"error_rate":0.2,"latency_rate":0.2,
            "latency_min_ms":100,"latency_max_ms":900,"requests":7,"deadline_ms":3000,"listen":"127.0.0.1:{dep}"}}"#
    );
    std::fs::write(d.path().join("plan.json"), text_plan).unwrap();
    let target = format!("http://127.0.0.1:{}/", service(dep, PROBLEM));
    let run =
        || json(&mz(d.path(), Some("ci"), &["--target", &target, "--json"]))["faults"].clone();
    let first = run();
    assert_eq!(first, run());
    assert_eq!(
        first,
        serde_json::json!([
            {"fault": "none"},
            {"fault": "error", "status": 500},
            {"fault": "latency", "ms": 130},
            {"fault": "none"},
            {"fault": "error", "status": 503},
            {"fault": "latency", "ms": 595},
            {"fault": "error", "status": 502}
        ])
    );
}

#[test]
fn it_refuses_production_and_an_environment_nobody_named() {
    let d = tempfile::tempdir().unwrap();
    plan(d.path(), 0, "");
    for env in [None, Some("production"), Some("PROD"), Some("live")] {
        let o = mz(d.path(), env, &["--target", "http://127.0.0.1:9/"]);
        assert_eq!(o.status.code(), Some(2), "{env:?}");
        assert!(
            text(&o.stderr).contains("refuses to run in production"),
            "{env:?}"
        );
        assert!(o.stdout.is_empty());
    }
}

#[test]
fn a_run_that_tested_nothing_does_not_pass() {
    // Healthy, but it never calls the dependency.
    let d = tempfile::tempdir().unwrap();
    plan(d.path(), 0, "");
    let healthy = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                read_head(&mut s);
                let _ = s.write_all(LAST_GOOD.as_bytes());
            }
        });
        port
    };
    let target = format!("http://127.0.0.1:{healthy}/");
    let o = mz(d.path(), Some("ci"), &["--target", &target]);
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o.stderr).contains("so nothing was tested"));

    // It calls the dependency, and the plan has no faults in it.
    let dep = free_port();
    std::fs::write(
        d.path().join("plan.json"),
        format!(r#"{{"requests":3,"listen":"127.0.0.1:{dep}"}}"#),
    )
    .unwrap();
    let target = format!("http://127.0.0.1:{}/", service(dep, PROBLEM));
    let o = mz(d.path(), Some("ci"), &["--target", &target]);
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o.stderr).contains("drew no fault in 3 call(s)"));
}

#[test]
fn a_service_that_is_already_down_is_not_a_chaos_result() {
    let d = tempfile::tempdir().unwrap();
    plan(d.path(), 0, "");
    let target = format!("http://127.0.0.1:{}/", free_port());
    let o = mz(d.path(), Some("ci"), &["--target", &target]);
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o.stderr).contains("not healthy before any fault"));
}

#[test]
fn calls_reach_the_real_dependency_whole_when_no_fault_is_drawn() {
    // The upstream answers with the request it saw.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let head = read_head(&mut s);
            let len: usize = head
                .lines()
                .find_map(|h| {
                    h.to_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse().unwrap())
                })
                .unwrap_or(0);
            let mut body = vec![0u8; len];
            s.read_exact(&mut body).unwrap();
            let seen = format!("{} {}", head.lines().next().unwrap(), text(&body));
            let _ = s.write_all(
                format!("HTTP/1.1 201 Created\r\nx-kept: yes\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{seen}", seen.len()).as_bytes(),
            );
        }
    });
    let (d, dep) = (tempfile::tempdir().unwrap(), free_port());
    // A URL run passes calls through until the faults start and after they stop; ask through
    // the proxy while it recovers from a plan of errors only.
    std::fs::write(
        d.path().join("plan.json"),
        format!(r#"{{"error_rate":1.0,"requests":1,"listen":"127.0.0.1:{dep}","upstream":"http://127.0.0.1:{upstream}/base"}}"#),
    )
    .unwrap();
    let front = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = front.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for s in front.incoming() {
            let Ok(mut s) = s else { continue };
            read_head(&mut s);
            let mut c = TcpStream::connect(("127.0.0.1", dep)).unwrap();
            c.write_all(b"POST /a?b=1 HTTP/1.1\r\nhost: dep\r\ntransfer-encoding: chunked\r\n\r\n3\r\nhel\r\n2\r\nlo\r\n0\r\n\r\n").unwrap();
            let mut all = String::new();
            c.read_to_string(&mut all).unwrap();
            let ok = all.starts_with("HTTP/1.1 201");
            tx.send(all).unwrap();
            let _ = s.write_all(if ok { LAST_GOOD } else { PROBLEM }.as_bytes());
        }
    });
    let o = mz(
        d.path(),
        Some("ci"),
        &["--target", &format!("http://127.0.0.1:{port}/")],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}{}",
        text(&o.stdout),
        text(&o.stderr)
    );
    let first = rx.recv().unwrap();
    assert!(first.contains("x-kept: yes"), "{first}");
    assert!(
        first.ends_with("POST /base/a?b=1 HTTP/1.1 hello"),
        "{first}"
    );
}

#[cfg(unix)]
#[test]
fn a_command_gets_the_address_and_its_exit_status_decides() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("plan.json"), r#"{"error_rate":1.0}"#).unwrap();
    // Bash's own sockets stand in for a test suite.
    let script = r#"addr=${MZ_CHAOS_URL#http://}
exec 3<>/dev/tcp/${addr%:*}/${addr#*:}
printf 'GET / HTTP/1.1\r\nhost: x\r\n\r\n' >&3
IFS= read -r line <&3
echo "saw $line"
case "$line" in *" 50"*) exit ${1:-0} ;; *) exit 9 ;; esac
"#;
    std::fs::write(d.path().join("t.sh"), script).unwrap();
    let o = mz(d.path(), Some("ci"), &["--target", "bash t.sh"]);
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}{}", text(&o.stderr));
    assert!(out.contains("saw HTTP/1.1 50"), "{out}");
    let o = mz(d.path(), Some("ci"), &["--target", "bash t.sh 3", "--json"]);
    assert_eq!(o.status.code(), Some(1));
    let v = json(&o);
    assert_eq!(v["broken"][0]["rule"], "command");
    // A command that passes without calling the dependency proves nothing.
    let o = mz(d.path(), Some("ci"), &["--target", "true"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn the_plan_mz_add_chaos_writes_is_one_mz_chaos_run_accepts() {
    let d = tempfile::tempdir().unwrap();
    let mut v: serde_json::Value = serde_json::from_str(mzizi_cli::add::kit::PLAN).unwrap();
    v["listen"] = "127.0.0.1:0".into();
    std::fs::write(d.path().join("plan.json"), v.to_string()).unwrap();
    // It gets as far as asking the service, which is not there.
    let target = format!("http://127.0.0.1:{}/", free_port());
    let o = mz(d.path(), Some("ci"), &["--target", &target]);
    assert!(text(&o.stderr).contains("not healthy before any fault"));
}
