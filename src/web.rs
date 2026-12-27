//! The interface, served to one browser on this machine only.
//!
//! The buttons here can change real servers, so the rules are strict. It listens
//! on 127.0.0.1 and nowhere else, the first address carries a key that works
//! once, every call after that carries a second key, and a request that arrives
//! with somebody else's `Origin` is refused.

use crate::engine::{self, Planned, Project};
use crate::model::Map;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// 32 letters out of the system's own source of chance.
fn key() -> String {
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).expect("the system has no randomness");
    raw.iter().map(|b| format!("{b:02x}")).collect()
}

struct State {
    project: Project,
    map: Map,
    planned: Option<Planned>,
    /// What is running right now, so two applies cannot start at once.
    busy: Option<&'static str>,
    /// Which boxes a person has said yes to being destroyed.
    approved: Vec<String>,
    subscribers: Vec<TcpStream>,
    /// The key for every call after the first page.
    api_key: String,
    /// The key in the first address, which stops working once it is used.
    open_key: Option<String>,
    demo: bool,
    /// Whether Run has to wait for a Terraform plan. A folder with only a
    /// playbook in it does not.
    needs_plan: bool,
    port: u16,
}

impl State {
    /// Send one event to every open browser, and forget the closed ones.
    fn send(&mut self, event: &str, data: &Value) {
        let frame = format!("event: {event}\ndata: {data}\n\n");
        self.subscribers.retain_mut(|s| {
            s.write_all(frame.as_bytes())
                .and_then(|_| s.flush())
                .is_ok()
        });
    }

    fn say(&mut self, line: &str) {
        let line = crate::runner::vault::hide(line);
        self.send("log", &json!({ "line": line }));
    }

    fn send_map(&mut self) {
        let map = serde_json::to_value(&self.map).unwrap_or(Value::Null);
        self.send("map", &map);
    }

    fn send_busy(&mut self) {
        let busy = self.busy;
        let locks = self.map.locks.len();
        let approved = self.approved.len();
        self.send(
            "busy",
            &json!({ "what": busy, "locks": locks, "approved": approved }),
        );
    }
}

type Shared = Arc<Mutex<State>>;

/// Put the map on a page and wait for the browser.
pub fn serve(
    project: Project,
    map: Map,
    planned: Option<Planned>,
    demo: bool,
    open_browser: bool,
) -> Result<(), String> {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .map_err(|e| format!("The interface could not start. {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let open_key = key();
    let needs_plan = project.has_terraform;
    let state: Shared = Arc::new(Mutex::new(State {
        project,
        map,
        planned,
        busy: None,
        approved: Vec::new(),
        subscribers: Vec::new(),
        api_key: key(),
        open_key: Some(open_key.clone()),
        demo,
        needs_plan,
        port,
    }));

    let url = format!("http://127.0.0.1:{port}/?t={open_key}");
    println!("The map is at {url}");
    println!("Only this machine can reach it. Press control c to stop.");
    if open_browser {
        let _ = std::process::Command::new(if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        })
        .arg(&url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    }

    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let state = Arc::clone(&state);
        std::thread::spawn(move || {
            if let Err(e) = handle(stream, state) {
                eprintln!("A request went wrong. {e}");
            }
        });
    }
    Ok(())
}

struct Request {
    method: String,
    path: String,
    query: String,
    origin: Option<String>,
    cookie: Option<String>,
    body: String,
}

impl Request {
    /// The key this request carries, from the address or from the cookie the
    /// first page was given.
    fn key(&self) -> &str {
        param(&self.query, "t")
            .or_else(|| {
                self.cookie
                    .as_deref()?
                    .split(';')
                    .filter_map(|c| c.trim().split_once('='))
                    .find(|(k, _)| *k == "molda")
                    .map(|(_, v)| v)
            })
            .unwrap_or("")
    }
}

fn read_request(stream: &TcpStream) -> Result<Request, String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| e.to_string())?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };

    let mut origin = None;
    let mut cookie = None;
    let mut length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).map_err(|e| e.to_string())? == 0 {
            break;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            let value = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "origin" => origin = Some(value.to_string()),
                "cookie" => cookie = Some(value.to_string()),
                "content-length" => length = value.parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    let mut body = vec![0u8; length.min(1 << 20)];
    if length > 0 {
        reader.read_exact(&mut body).map_err(|e| e.to_string())?;
    }
    Ok(Request {
        method,
        path,
        query,
        origin,
        cookie,
        body: String::from_utf8_lossy(&body).to_string(),
    })
}

fn param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

fn reply(stream: &mut TcpStream, code: &str, kind: &str, body: &[u8]) -> Result<(), String> {
    reply_with(stream, code, kind, body, "")
}

/// The same, with one more header, which is how the page is given its key.
fn reply_with(
    stream: &mut TcpStream,
    code: &str,
    kind: &str,
    body: &[u8],
    extra: &str,
) -> Result<(), String> {
    let head = format!(
        "HTTP/1.1 {code}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{extra}Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .map_err(|e| e.to_string())?;
    stream.write_all(body).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())
}

fn handle(mut stream: TcpStream, state: Shared) -> Result<(), String> {
    let request = read_request(&stream)?;

    // A page on another site may not press these buttons.
    {
        let port = state.lock().map_err(|_| "the state is stuck")?.port;
        if let Some(origin) = &request.origin {
            let mine = [
                format!("http://127.0.0.1:{port}"),
                format!("http://localhost:{port}"),
            ];
            if !mine.contains(origin) {
                return reply(
                    &mut stream,
                    "403 Forbidden",
                    "text/plain",
                    b"This page may only be used from this machine.\n",
                );
            }
        }
    }

    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/") => {
            let mut s = state.lock().map_err(|_| "the state is stuck")?;
            let given = request.key();
            // The address works once. After that the browser has the key in a
            // cookie, so a reload works and a copy of the address does not.
            let allowed = match &s.open_key {
                Some(open) => given == *open || given == s.api_key,
                None => given == s.api_key,
            };
            if !allowed {
                return reply(
                    &mut stream,
                    "403 Forbidden",
                    "text/plain",
                    b"Open the address Molda printed in the terminal.\n",
                );
            }
            s.open_key = None;
            let page = crate::ui::index()
                .replace("__KEY__", &s.api_key)
                .replace("__DEMO__", if s.demo { "true" } else { "false" });
            let cookie = format!(
                "Set-Cookie: molda={}; Path=/; SameSite=Strict; HttpOnly\r\n",
                s.api_key
            );
            drop(s);
            reply_with(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                page.as_bytes(),
                &cookie,
            )
        }
        ("GET", path) if path.starts_with("/assets/") => {
            let Some((body, kind)) = crate::ui::asset(path) else {
                return reply(&mut stream, "404 Not Found", "text/plain", b"not here\n");
            };
            reply(&mut stream, "200 OK", kind, &body)
        }
        (_, path) if path.starts_with("/api/") => api(&mut stream, request, state),
        _ => reply(&mut stream, "404 Not Found", "text/plain", b"not here\n"),
    }
}

fn api(stream: &mut TcpStream, request: Request, state: Shared) -> Result<(), String> {
    {
        let s = state.lock().map_err(|_| "the state is stuck")?;
        if request.key() != s.api_key {
            return reply(stream, "403 Forbidden", "text/plain", b"wrong key\n");
        }
    }

    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/api/map") => {
            let s = state.lock().map_err(|_| "the state is stuck")?;
            let body = serde_json::to_vec(&s.map).map_err(|e| e.to_string())?;
            drop(s);
            reply(stream, "200 OK", "application/json", &body)
        }
        ("GET", "/api/events") => {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: keep-alive\r\n\r\n";
            stream
                .write_all(head.as_bytes())
                .map_err(|e| e.to_string())?;
            stream.flush().map_err(|e| e.to_string())?;
            let mut s = state.lock().map_err(|_| "the state is stuck")?;
            let keep = stream.try_clone().map_err(|e| e.to_string())?;
            s.subscribers.push(keep);
            s.send_map();
            s.send_busy();
            // The stream stays open, so this thread is done here.
            Ok(())
        }
        ("POST", "/api/plan") => {
            {
                let mut s = state.lock().map_err(|_| "the state is stuck")?;
                if s.busy.is_some() {
                    return reply(
                        stream,
                        "409 Conflict",
                        "application/json",
                        br#"{"error":"something is already running"}"#,
                    );
                }
                s.busy = Some("plan");
                s.approved.clear();
                s.send_busy();
            }
            let shared = Arc::clone(&state);
            std::thread::spawn(move || work(shared, "plan"));
            reply(
                stream,
                "202 Accepted",
                "application/json",
                br#"{"started":"plan"}"#,
            )
        }
        ("POST", "/api/approve") => {
            let body: Value = serde_json::from_str(&request.body).unwrap_or(Value::Null);
            let id = body
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut s = state.lock().map_err(|_| "the state is stuck")?;
            if s.map.locks.iter().any(|l| l.id == id) {
                if let Some(at) = s.approved.iter().position(|a| *a == id) {
                    s.approved.remove(at);
                } else {
                    s.approved.push(id.clone());
                }
            }
            let left = s.map.locks.len() - s.approved.len();
            s.send_busy();
            drop(s);
            let body = json!({ "approved": id, "left": left });
            reply(
                stream,
                "200 OK",
                "application/json",
                body.to_string().as_bytes(),
            )
        }
        // Only the examples can be swapped, and only for one another. The map
        // goes to the page that asked, so two open pages do not get in each
        // other's way.
        ("POST", "/api/example") => {
            let demo = state.lock().map_err(|_| "the state is stuck")?.demo;
            let asked: Value = serde_json::from_str(&request.body).unwrap_or_default();
            let name = asked["name"].as_str().unwrap_or_default();
            let plan = asked["plan"].as_bool().unwrap_or_default();
            let map = if demo {
                crate::examples::map(name, plan)
            } else {
                None
            };
            let Some(map) = map else {
                return reply(
                    stream,
                    "404 Not Found",
                    "application/json",
                    br#"{"error":"there is no example of that name"}"#,
                );
            };
            let body = serde_json::to_vec(&map).map_err(|e| e.to_string())?;
            reply(stream, "200 OK", "application/json", &body)
        }
        ("POST", "/api/apply") => {
            {
                let mut s = state.lock().map_err(|_| "the state is stuck")?;
                if s.busy.is_some() {
                    return reply(
                        stream,
                        "409 Conflict",
                        "application/json",
                        br#"{"error":"something is already running"}"#,
                    );
                }
                if s.demo {
                    s.say("This is the example, so there is nothing to run.");
                    return reply(
                        stream,
                        "400 Bad Request",
                        "application/json",
                        br#"{"error":"the example cannot be applied"}"#,
                    );
                }
                // A folder with only a playbook in it has no plan file, and
                // still has work to do.
                if s.planned.is_none() && s.needs_plan {
                    return reply(
                        stream,
                        "400 Bad Request",
                        "application/json",
                        br#"{"error":"make a plan first"}"#,
                    );
                }
                if let Some(why) = s.map.blocked.first() {
                    let body = json!({ "error": why });
                    return reply(
                        stream,
                        "409 Conflict",
                        "application/json",
                        body.to_string().as_bytes(),
                    );
                }
                // A look at what is there is not a plan anybody agreed to.
                if !s.map.planned {
                    return reply(
                        stream,
                        "400 Bad Request",
                        "application/json",
                        br#"{"error":"make a plan first"}"#,
                    );
                }
                // Every box that would be destroyed needs its own yes.
                let missing: Vec<String> = s
                    .map
                    .locks
                    .iter()
                    .filter(|l| !s.approved.contains(&l.id))
                    .map(|l| l.name.clone())
                    .collect();
                if !missing.is_empty() {
                    let body =
                        json!({ "error": "say yes to each of these first", "waiting": missing });
                    return reply(
                        stream,
                        "409 Conflict",
                        "application/json",
                        body.to_string().as_bytes(),
                    );
                }
                s.busy = Some("apply");
                s.send_busy();
            }
            let shared = Arc::clone(&state);
            std::thread::spawn(move || work(shared, "apply"));
            reply(
                stream,
                "202 Accepted",
                "application/json",
                br#"{"started":"apply"}"#,
            )
        }
        _ => reply(
            stream,
            "404 Not Found",
            "application/json",
            br#"{"error":"not here"}"#,
        ),
    }
}

/// A plan or an apply, run away from the browser's request.
fn work(state: Shared, what: &'static str) {
    let (project, demo) = {
        let s = state.lock().expect("the state is stuck");
        (s.project.clone(), s.demo)
    };

    // The example runs nothing. Pressing Plan simply shows what the example's
    // own plan would do, which is the whole point of looking at it.
    if demo {
        if let Ok(mut s) = state.lock() {
            let name = s.map.example.clone().unwrap_or_default();
            if let Some(map) = crate::examples::map(&name, what == "plan") {
                s.map = map;
            }
            s.busy = None;
            s.send_map();
            s.send_busy();
            s.say("This is the example. Nothing was run.");
        }
        return;
    }

    // Every line the tools print goes straight to the page.
    let mut log = |line: &str| {
        if let Ok(mut s) = state.lock() {
            s.say(line);
        }
    };

    match what {
        "plan" => {
            let (map, planned) = engine::read(&project, true, &mut log);
            if let Ok(mut s) = state.lock() {
                // The plan that was on the table is spent, and it holds secrets.
                if let Some(old) = s.planned.take() {
                    old.forget();
                }
                s.map = map;
                s.planned = planned;
                s.busy = None;
                s.send_map();
                s.send_busy();
                s.say("The plan is on the map.");
            }
        }
        "apply" => {
            let (planned, agreed, shown) = match state.lock() {
                Ok(s) => (s.planned.clone(), s.approved.clone(), s.map.clone()),
                Err(_) => return,
            };
            let result = engine::apply(&project, planned.as_ref(), &shown, &agreed, &mut log);
            // Whatever happened, show what is there now.
            let (map, _) = engine::read(&project, false, &mut log);
            if let Ok(mut s) = state.lock() {
                s.planned = None;
                s.approved.clear();
                s.map = map;
                s.busy = None;
                s.send_map();
                s.send_busy();
                match result {
                    Ok(()) => s.say("Everything that was agreed has run."),
                    Err(e) => s.say(&format!("It stopped. {e}")),
                }
            }
        }
        _ => {}
    }
}
