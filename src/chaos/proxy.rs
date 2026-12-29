//! The fault proxy: a small HTTP/1.1 server on this machine that stands where a dependency
//! would, and does to each call what the seeded engine says. The service under test points
//! at it instead of the real dependency.
//!
//! One request per connection, answered by one thread, no async runtime. The nth call the
//! proxy receives gets the nth fault of the schedule, so a run repeats from its seed as long
//! as the calls arrive in the same order (`mz chaos run` sends its requests one at a time).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mzizi_chaos_engine::{Engine, Fault};

const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 10 * 1024 * 1024;
/// How long a call with a `Timeout` fault is held when the caller never gives up.
const HOLD: Duration = Duration::from_secs(120);
/// How long the proxy waits for a request to arrive, and for the real dependency to answer.
const IO_TIMEOUT: Duration = Duration::from_secs(30);

struct State {
    engine: Mutex<Engine>,
    /// Every fault handed out, in order.
    log: Mutex<Vec<Fault>>,
    /// Off: every call passes through untouched and none is counted.
    armed: AtomicBool,
    stop: AtomicBool,
    upstream: Option<String>,
    client: reqwest::blocking::Client,
}

/// A mutex is only poisoned by a panic in another connection; the data is still sound.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A running proxy. Dropping it stops it.
pub struct Proxy {
    addr: SocketAddr,
    state: Arc<State>,
    accept: Option<JoinHandle<()>>,
}

impl Proxy {
    /// Listen on `listen` and forward to `upstream`, or answer `200 {}` itself when there is
    /// none. It starts unarmed.
    pub fn start(listen: &str, upstream: Option<&str>, engine: Engine) -> Result<Self, String> {
        let listener =
            TcpListener::bind(listen).map_err(|e| format!("cannot listen on {listen}: {e}"))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(IO_TIMEOUT)
            .build()
            .map_err(|e| e.to_string())?;
        let state = Arc::new(State {
            engine: Mutex::new(engine),
            log: Mutex::new(Vec::new()),
            armed: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            upstream: upstream.map(|u| u.trim_end_matches('/').to_string()),
            client,
        });
        let shared = Arc::clone(&state);
        let accept = std::thread::spawn(move || {
            while !shared.stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let s = Arc::clone(&shared);
                        std::thread::spawn(move || {
                            // The caller hanging up mid-answer is part of the exercise.
                            let _ = serve(stream, &s);
                        });
                    }
                    // Nothing waiting, or a connection that died before it was accepted.
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Ok(Proxy {
            addr,
            state,
            accept: Some(accept),
        })
    }

    /// Where the service under test should send its calls.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Start or stop injecting faults.
    pub fn arm(&self, on: bool) {
        self.state.armed.store(on, Ordering::SeqCst);
    }

    /// Every fault handed out so far, one per call received while armed.
    pub fn log(&self) -> Vec<Fault> {
        lock(&self.state.log).clone()
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.accept.take() {
            let _ = h.join();
        }
    }
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn bad(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, what)
}

fn serve(mut stream: TcpStream, state: &State) -> std::io::Result<()> {
    // Accepted sockets inherit non-blocking mode on some platforms.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let Some(req) = read_request(&mut stream)? else {
        return Ok(()); // a bare connection check is not a call
    };
    let fault = if state.armed.load(Ordering::SeqCst) {
        // Drawn and logged under one lock, so the log is the schedule.
        let mut engine = lock(&state.engine);
        let f = engine.next_fault();
        lock(&state.log).push(f.clone());
        f
    } else {
        Fault::None
    };
    match fault {
        Fault::None => {}
        Fault::Latency { ms } => std::thread::sleep(Duration::from_millis(ms)),
        Fault::Error { status } => {
            let body = format!("{{\"injected\":true,\"status\":{status}}}");
            return respond(
                &mut stream,
                status,
                &[("content-type".into(), "application/json".into())],
                body.as_bytes(),
                req.method == "HEAD",
            );
        }
        Fault::Timeout => return hold(&mut stream, state),
        // The connection was already accepted, so the nearest thing to "refused" is to close
        // it with no answer.
        Fault::Unreachable => return Ok(()),
    }
    forward(&mut stream, &req, state)
}

/// Say nothing until the caller gives up, the run ends, or [`HOLD`] passes.
fn hold(stream: &mut TcpStream, state: &State) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(50)))?;
    let start = Instant::now();
    let mut byte = [0u8; 1];
    while start.elapsed() < HOLD && !state.stop.load(Ordering::SeqCst) {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    Ok(())
}

/// Headers that describe one connection, not the message.
fn hop_by_hop(name: &str) -> bool {
    matches!(
        name,
        "connection"
            | "keep-alive"
            | "proxy-connection"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "content-length"
            | "host"
            | "expect"
    )
}

fn forward(stream: &mut TcpStream, req: &Request, state: &State) -> std::io::Result<()> {
    let head_only = req.method == "HEAD";
    let json = [("content-type".to_string(), "application/json".to_string())];
    let Some(base) = &state.upstream else {
        return respond(stream, 200, &json, b"{}", head_only);
    };
    let method = reqwest::Method::from_bytes(req.method.as_bytes()).map_err(|_| bad("method"))?;
    let mut out = state
        .client
        .request(method, format!("{base}{}", req.target))
        .body(req.body.clone());
    for (n, v) in &req.headers {
        if !hop_by_hop(n) {
            out = out.header(n, v);
        }
    }
    match out.send() {
        Ok(res) => {
            let status = res.status().as_u16();
            let headers: Vec<(String, String)> = res
                .headers()
                .iter()
                .filter(|(n, _)| !hop_by_hop(n.as_str()))
                .filter_map(|(n, v)| Some((n.as_str().to_string(), v.to_str().ok()?.to_string())))
                .collect();
            let body = res.bytes().map_err(|_| bad("upstream body"))?;
            respond(stream, status, &headers, &body, head_only)
        }
        Err(e) => {
            let why = serde_json::json!({ "error": format!("mz chaos could not reach the upstream: {e}") });
            respond(stream, 502, &json, why.to_string().as_bytes(), head_only)
        }
    }
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    headers: &[(String, String)],
    body: &[u8],
    head_only: bool,
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} \r\nconnection: close\r\n");
    for (n, v) in headers {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    if !(status == 204 || status == 304 || head_only) {
        head.push_str(&format!("content-length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if !head_only && status != 204 && status != 304 {
        stream.write_all(body)?;
    }
    stream.flush()
}

/// Read one request, or `None` when the caller connected and said nothing.
fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Request>> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let end = loop {
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return Err(bad("request head too large"));
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return if buf.is_empty() {
                Ok(None)
            } else {
                Err(bad("request cut short"))
            };
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut rest = buf.split_off(end + 4);
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target)) = (first.next(), first.next()) else {
        return Err(bad("request line"));
    };
    if !target.starts_with('/') {
        return Err(bad("request target"));
    }
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let header = |name: &str| {
        headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    };
    if header("expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    let body = if header("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        read_chunked(stream, rest)?
    } else {
        let len: usize = match header("content-length") {
            Some(v) => v.parse().map_err(|_| bad("content-length"))?,
            None => 0,
        };
        if len > MAX_BODY {
            return Err(bad("request body too large"));
        }
        while rest.len() < len {
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                return Err(bad("request cut short"));
            }
            rest.extend_from_slice(&chunk[..n]);
        }
        rest.truncate(len);
        rest
    };
    Ok(Some(Request {
        method: method.to_string(),
        target: target.to_string(),
        headers,
        body,
    }))
}

fn read_chunked(stream: &mut TcpStream, mut buf: Vec<u8>) -> std::io::Result<Vec<u8>> {
    let mut body = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut more = |buf: &mut Vec<u8>| -> std::io::Result<()> {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Err(bad("request cut short"));
        }
        buf.extend_from_slice(&chunk[..n]);
        Ok(())
    };
    loop {
        let line_end = loop {
            if let Some(i) = find(&buf, b"\r\n") {
                break i;
            }
            if buf.len() > MAX_HEAD {
                return Err(bad("chunk size line"));
            }
            more(&mut buf)?;
        };
        let line = String::from_utf8_lossy(&buf[..line_end]).into_owned();
        let size = usize::from_str_radix(line.split(';').next().unwrap_or_default().trim(), 16)
            .map_err(|_| bad("chunk size"))?;
        buf.drain(..line_end + 2);
        if size == 0 {
            return Ok(body); // trailers, if any, are dropped with the connection
        }
        if size > MAX_BODY || body.len() + size > MAX_BODY {
            return Err(bad("request body too large"));
        }
        while buf.len() < size + 2 {
            more(&mut buf)?;
        }
        body.extend_from_slice(&buf[..size]);
        buf.drain(..size + 2);
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}
