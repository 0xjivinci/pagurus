//! The desktop app (feature `app`): `pagurus app` serves a chat window on this
//! machine and opens it. The macOS wrapper (macos/) shows the same page as a
//! normal app, so pagurus can be used without a terminal.
//!
//! One chat at a time runs on a worker thread that owns the Agent; the page
//! sends messages and long-polls for what happens (streamed text, tool steps,
//! questions, approvals, attached files).
//!
//! Safety, like the art dashboard: loopback only; the Host header must name
//! that address (no DNS rebinding); every API call carries a token that only
//! the served page knows. Files can be opened only if this chat attached them.

use crate::agent::Agent;
use crate::config::Config;
use crate::util::new_id;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const PAGE: &str = include_str!("app.html");
const FAVICON: &[u8] = include_bytes!("../docs/assets/favicon.png");
const MARK_BLACK: &[u8] = include_bytes!("../docs/assets/pagurus-black.png");
const MARK_WHITE: &[u8] = include_bytes!("../docs/assets/pagurus-white.png");
const WORD_LIGHT: &str = include_str!("../docs/assets/pagurus-wordmark-light.svg");
const WORD_DARK: &str = include_str!("../docs/assets/pagurus-wordmark-dark.svg");
/// Messages may carry pasted images (data: URLs).
const MAX_BODY: usize = 24 * 1024 * 1024;
const KEEP_EVENTS: usize = 4000;

enum Job {
    Send {
        text: String,
        images: Vec<String>,
    },
    New,
    Resume(String),
    Reload,
    /// Personality, memory or a skill changed in the app: rebuild the prompt for the next message.
    Refresh,
    /// `/model <pick>`: a number from the list or a name.
    Model(String),
}

struct App {
    home: PathBuf,
    token: String,
    hosts: Vec<String>,
    conns: AtomicUsize,
    /// (next seq, events) — each event carries its "seq".
    events: Mutex<(u64, Vec<Value>)>,
    wake: Condvar,
    jobs: Mutex<Sender<Job>>,
    busy: AtomicBool,
    /// Reflecting on the last answer (after `busy` work is shown as done).
    reviewing: AtomicBool,
    /// Where the answer to an open question or approval goes.
    answer: Mutex<Option<Sender<Option<String>>>>,
    /// Files this chat attached, by id.
    files: Mutex<Vec<PathBuf>>,
    session: Mutex<String>,
    model: Mutex<String>,
    /// The running chat's steering inbox: messages sent while it works wait here. They join
    /// the turn at its next tool step, or are sent as the next message when it's done.
    inbox: Mutex<crate::agent::Inbox>,
}

impl App {
    /// `/yolo`, `/new`, `/model`, `/stop`, `/audit`, `/help`. None: not a command, send it on.
    fn slash(&self, text: &str) -> Option<Value> {
        let mut words = text.split_whitespace();
        let cmd = words.next()?.to_lowercase();
        let arg = words.collect::<Vec<_>>().join(" ");
        let note = |t: String| {
            self.push(json!({ "t": "user", "text": text, "images": 0, "cmd": true }));
            self.push(json!({ "t": "status", "text": t }));
        };
        match cmd.as_str() {
            "/yolo" => {
                note(crate::autonomy::command(&arg, crate::autonomy::yolo_left(), &mut crate::autonomy::set_yolo));
                self.push(json!({ "t": "yolo", "left": crate::autonomy::yolo_left().map(crate::autonomy::fmt_left) }));
            }
            "/stop" => {
                crate::util::CANCEL.store(true, Ordering::SeqCst);
                self.give_answer(None);
                note("Stopping.".into());
            }
            "/audit" => note(crate::autonomy::report(&self.home, arg == "all", 20)),
            "/think" => {
                let cfg = crate::config::load(&self.home);
                match cfg {
                    Ok(c) => note(crate::config::think_command(&self.home, &c, &arg)),
                    Err(e) => note(e),
                }
                self.push(json!({ "t": "thinking_mode", "mode": self.thinking_mode() }));
            }
            "/new" | "/model" if self.busy.load(Ordering::SeqCst) => {
                return Some(json!({ "error": "still answering — stop it or wait" }));
            }
            "/new" => {
                let _ = self.jobs.lock().map(|j| j.send(Job::New));
            }
            "/model" if arg.is_empty() => {
                note("Pick a model from the menu at the top right, or type /model <name>.".into())
            }
            "/model" => {
                let _ = self.jobs.lock().map(|j| j.send(Job::Model(arg)));
            }
            "/help" => note(
                "Commands here: /yolo [30m | 2h | off | status] · /stop · /new · /model <name> · /think [on | off | auto] · /audit [all]. \
                 Personality, memory and skills are under Personality & skills in the sidebar."
                    .into(),
            ),
            _ => return None,
        }
        Some(json!({ "ok": true }))
    }

    /// The messages waiting for the running answer, as the window shows them.
    fn queue_items(&self) -> Vec<Value> {
        let q = self.inbox.lock().map(|i| i.clone()).unwrap_or_default();
        let items = q.lock().map(|q| q.iter().map(|(t, im)| json!({ "text": t, "images": im.len() })).collect());
        items.unwrap_or_default()
    }

    fn push_queue(&self) {
        self.push(json!({ "t": "queue", "items": self.queue_items() }));
    }

    /// Take every waiting message out of the queue (stop, new chat): they go back to the input box.
    fn unqueue_all(&self) {
        let q = self.inbox.lock().map(|i| i.clone()).unwrap_or_default();
        let items: Vec<(String, Vec<String>)> = q.lock().map(|mut q| q.drain(..).collect()).unwrap_or_default();
        if !items.is_empty() {
            let back: Vec<Value> = items.iter().map(|(t, im)| json!({ "text": t, "images": im })).collect();
            self.push(json!({ "t": "unqueue", "items": back }));
            self.push_queue();
        }
    }

    /// Queue a prompt rebuild. It runs between turns: a running answer keeps the prompt it started with.
    fn refresh(&self) {
        let _ = self.jobs.lock().map(|j| j.send(Job::Refresh));
    }

    /// Queue a reload of the approval settings for the next answer.
    fn reload(&self) {
        let _ = self.jobs.lock().map(|j| j.send(Job::Reload));
    }

    /// Thinking for this app: what /think chose, else config.toml's (auto when unset).
    fn thinking_mode(&self) -> String {
        crate::llm::thinking_override()
            .map(str::to_string)
            .or_else(|| crate::config::load(&self.home).ok().and_then(|c| c.provider.knobs.thinking))
            .unwrap_or_else(|| "auto".into())
    }

    fn approvals(&self) -> Value {
        let c = crate::config::load(&self.home);
        let t = c.as_ref().map(|c| c.tools.clone()).unwrap_or_default();
        let mut log: Vec<Value> = [self.home.join("audit.jsonl.1"), self.home.join("audit.jsonl")]
            .iter()
            .flat_map(|p| {
                crate::util::read(p).lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect::<Vec<_>>()
            })
            .filter(|v| v["how"] != "read-only")
            .collect();
        let cut = log.len().saturating_sub(40);
        log.drain(..cut);
        log.reverse();
        json!({
            "autonomy": t.autonomy, "shell": t.shell, "auto_allow": t.auto_allow, "shell_deny": t.shell_deny,
            "read_only": t.shell_allow, "yolo": crate::autonomy::yolo_left().map(crate::autonomy::fmt_left),
            "log": log, "error": c.err(),
        })
    }

    fn push(&self, mut ev: Value) {
        let Ok(mut g) = self.events.lock() else { return };
        ev["seq"] = json!(g.0);
        g.0 += 1;
        g.1.push(ev);
        if g.1.len() > KEEP_EVENTS {
            let cut = g.1.len() - KEEP_EVENTS;
            g.1.drain(..cut);
        }
        self.wake.notify_all();
    }

    /// Events after `after`, waiting up to `wait` for the first one.
    fn events_after(&self, after: u64, wait: Duration) -> (u64, Vec<Value>) {
        let Ok(mut g) = self.events.lock() else { return (after, Vec::new()) };
        if g.0 <= after {
            g = match self.wake.wait_timeout_while(g, wait, |g| g.0 <= after) {
                Ok((g, _)) => g,
                Err(_) => return (after, Vec::new()),
            };
        }
        let evs: Vec<Value> = g.1.iter().filter(|e| e["seq"].as_u64().is_some_and(|s| s >= after)).cloned().collect();
        (g.0, evs)
    }

    /// Ask the person in the window and wait for their answer.
    fn ask(&self, ev: Value, secs: u64) -> Option<String> {
        let (tx, rx) = channel();
        if let Ok(mut a) = self.answer.lock() {
            *a = Some(tx);
        }
        self.push(ev);
        let got = rx.recv_timeout(Duration::from_secs(secs)).ok().flatten();
        if let Ok(mut a) = self.answer.lock() {
            *a = None;
        }
        self.push(json!({ "t": "asked", "answer": got }));
        got
    }

    fn give_answer(&self, a: Option<String>) -> bool {
        match self.answer.lock().ok().and_then(|mut g| g.take()) {
            Some(tx) => tx.send(a).is_ok(),
            None => false,
        }
    }
}

/// `pagurus app [--port N] [--no-open]`.
pub fn cli(home: &Path, args: &[String]) -> Result<(), String> {
    let mut port: u16 = 7721;
    let mut open = true;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" => {
                port = it.next().and_then(|p| p.parse().ok()).ok_or("--port needs a number (0: any free port)")?
            }
            "--no-open" => open = false,
            "-h" | "--help" => {
                println!("pagurus app [--port N] [--no-open]   the chat in a window: http://127.0.0.1:7721");
                return Ok(());
            }
            other => return Err(format!("app: unknown option `{other}`")),
        }
    }
    let cfg = crate::config::load(home)?;
    let l = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            let url = format!("http://127.0.0.1:{port}");
            println!("pagurus app is already running: {url}");
            if open {
                open_path(&url);
            }
            return Ok(());
        }
        Err(e) => return Err(format!("app: 127.0.0.1:{port}: {e}")),
    };
    let addr = l.local_addr().map_err(|e| e.to_string())?;
    let app = start(home.to_path_buf(), cfg, l, addr)?;
    let url = format!("http://{addr}");
    // the macOS wrapper reads this line to find the port
    println!("pagurus app: {url}");
    let _ = std::io::stdout().flush();
    if open {
        open_path(&url);
    }
    // started by the macOS app (--no-open): stop when it goes away, even if it crashed
    #[cfg(unix)]
    let parent = if open { 0 } else { unsafe { libc::getppid() } };
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let _ = &app;
        #[cfg(unix)]
        if parent > 1 && unsafe { libc::getppid() } != parent {
            return Ok(());
        }
    }
}

fn start(home: PathBuf, cfg: Config, l: TcpListener, addr: SocketAddr) -> Result<Arc<App>, String> {
    let port = addr.port();
    let (tx, rx) = channel();
    let app = Arc::new(App {
        home: home.clone(),
        token: format!("{}{}", new_id(), new_id()),
        hosts: vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")],
        conns: AtomicUsize::new(0),
        events: Mutex::new((0, Vec::new())),
        wake: Condvar::new(),
        jobs: Mutex::new(tx),
        busy: AtomicBool::new(false),
        reviewing: AtomicBool::new(false),
        answer: Mutex::new(None),
        files: Mutex::new(Vec::new()),
        session: Mutex::new(String::new()),
        model: Mutex::new(cfg.provider.model.clone()),
        inbox: Mutex::new(Default::default()),
    });
    let w = app.clone();
    std::thread::Builder::new()
        .name("pagurus-app-chat".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || worker(w, home, cfg, rx))
        .map_err(|e| e.to_string())?;
    let s = app.clone();
    std::thread::Builder::new()
        .name("pagurus-app".into())
        .spawn(move || {
            for c in l.incoming().flatten() {
                if s.conns.load(Ordering::SeqCst) >= 24 {
                    continue;
                }
                s.conns.fetch_add(1, Ordering::SeqCst);
                let s = s.clone();
                let ok = std::thread::Builder::new().stack_size(2 * 1024 * 1024).spawn(move || {
                    s.handle(c);
                    s.conns.fetch_sub(1, Ordering::SeqCst);
                });
                if ok.is_err() {
                    eprintln!("pagurus: app: could not start a thread");
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(app)
}

// ---------- the chat ----------

fn worker(app: Arc<App>, home: PathBuf, cfg: Config, jobs: Receiver<Job>) {
    let sink = app.clone();
    crate::ui::set_web(Some(Arc::new(move |ev: Value| sink.push(ev))));
    crate::llm::set_stream(Some(Box::new(crate::ui::web_delta)));
    let thinker = app.clone();
    crate::llm::set_reason_stream(Some(Box::new(move |t: &str| {
        // reflecting after an answer thinks too, but that isn't part of the chat
        if !thinker.reviewing.load(Ordering::SeqCst) {
            crate::ui::web_reason(t);
        }
    })));
    let asker = app.clone();
    crate::ask::set_asker(Some(Box::new(move |q: &str, options: &[String]| {
        let a = asker.ask(json!({ "t": "ask", "question": q, "options": options }), crate::ask::WAIT_SECS)?;
        Some(crate::ask::pick(&a, options))
    })));
    let fresh = |kind: &str| -> Result<Agent, String> {
        let mut a = Agent::new(home.clone(), cfg.clone(), true, kind)?;
        a.set_interactive(true);
        Ok(a)
    };
    let mut agent = match fresh("app") {
        Ok(a) => a,
        Err(e) => {
            app.push(json!({ "t": "error", "text": format!("pagurus could not start: {e}") }));
            return;
        }
    };
    set_session(&app, &agent);
    for job in jobs {
        match job {
            // switch first, then learn from the chat that was left: the window changes at once,
            // and the review (a model call that can take a minute) runs after, on this thread
            // (one learning job at a time). A message sent meanwhile waits its turn.
            Job::New => match fresh("app") {
                Ok(a) => {
                    let old = std::mem::replace(&mut agent, a);
                    set_session(&app, &agent);
                    app.push(json!({ "t": "reset", "session": agent_session(&agent), "messages": [] }));
                    review_left(&app, old);
                }
                Err(e) => app.push(json!({ "t": "error", "text": e })),
            },
            Job::Resume(id) => {
                let messages = transcript(&home, &id);
                match Agent::resume(home.clone(), cfg.clone(), "app", &id) {
                    Ok(mut a) => {
                        a.set_interactive(true);
                        let continued = a.session.id == id;
                        let old = std::mem::replace(&mut agent, a);
                        set_session(&app, &agent);
                        app.push(json!({
                            "t": "reset", "session": agent_session(&agent), "messages": messages,
                            "note": if continued { "" } else { "This chat is over a week old: new messages start a fresh chat." },
                        }));
                        review_left(&app, old);
                    }
                    Err(e) => app.push(json!({ "t": "error", "text": e })),
                }
            }
            Job::Refresh => agent.refresh_system(),
            Job::Reload => match crate::config::load(&home) {
                Ok(c) => agent.cfg.tools = c.tools,
                Err(e) => app.push(json!({ "t": "error", "text": e })),
            },
            Job::Model(pick) => match crate::config::model_command(&home, &agent.cfg, &pick) {
                Ok((msg, Some(new))) => match agent.switch_model(&new) {
                    Ok(()) => {
                        set_session(&app, &agent);
                        app.push(json!({ "t": "model", "model": new.provider.model, "text": msg }));
                    }
                    Err(e) => app.push(json!({ "t": "error", "text": e })),
                },
                Ok((msg, None)) => app.push(json!({ "t": "status", "text": msg })),
                Err(e) => app.push(json!({ "t": "error", "text": e })),
            },
            Job::Send { text, images } => {
                app.busy.store(true, Ordering::SeqCst);
                crate::util::CANCEL.store(false, Ordering::SeqCst);
                let _ = crate::llm::take_usage();
                let _ = crate::llm::take_speed();
                let t0 = std::time::Instant::now();
                app.push(json!({ "t": "turn" }));
                let ap = app.clone();
                let tools_cfg = agent.cfg.tools.clone();
                let approver = move |what: &str| -> bool {
                    if let Some(left) = crate::autonomy::yolo_left() {
                        let _ = left;
                        crate::autonomy::audit(&ap.home, "yolo", what);
                        return true;
                    }
                    // settings changed during this answer count at once (Settings → Approvals)
                    let now = crate::config::load(&ap.home).map(|c| c.tools).unwrap_or_else(|_| tools_cfg.clone());
                    if now.autonomy == "full" {
                        crate::autonomy::audit(&ap.home, "full", what);
                        return true;
                    }
                    if crate::tools::auto_allowed(&ap.home, &now, what) {
                        crate::autonomy::audit(&ap.home, "auto", what);
                        return true;
                    }
                    let always = crate::tools::always_rules(&ap.home, &now, what);
                    let a = ap.ask(json!({ "t": "approve", "what": what, "always": always }), 600);
                    let yes = matches!(a.as_deref(), Some("yes" | "always"));
                    if a.as_deref() == Some("always") {
                        if let Some(rules) = &always {
                            let mut list = now.auto_allow.clone();
                            list.extend(rules.iter().cloned());
                            let mode = if now.autonomy == "ask" { "auto" } else { now.autonomy.as_str() };
                            match crate::config::save_approvals(&ap.home, mode, &list, &now.shell_deny) {
                                Ok(()) => {
                                    let names = rules.iter().map(|r| format!("`{r}`")).collect::<Vec<_>>().join(", ");
                                    ap.push(json!({ "t": "status", "text": format!("From now on {names} runs without asking. Change it in Settings → Approvals.") }));
                                    ap.reload();
                                }
                                Err(e) => ap.push(json!({ "t": "error", "text": e })),
                            }
                        }
                    }
                    crate::autonomy::audit(&ap.home, if yes { "you" } else { "denied" }, what);
                    yes
                };
                let r = agent.turn_full(&text, images, Some(&approver));
                let stopped = crate::util::cancelled();
                match r {
                    Ok(t) if !stopped => app.push(json!({ "t": "answer", "text": t })),
                    Ok(_) | Err(_) if stopped => app.push(json!({ "t": "stopped" })),
                    Err(e) => app.push(json!({ "t": "error", "text": e })),
                    Ok(_) => {}
                }
                for (path, caption) in crate::tools::take_attachments() {
                    let id = app
                        .files
                        .lock()
                        .map(|mut f| {
                            f.push(path.clone());
                            f.len() - 1
                        })
                        .unwrap_or(0);
                    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    app.push(json!({
                        "t": "file", "id": id, "caption": caption, "size": size,
                        "name": path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                        "path": path.display().to_string(), "kind": kind_of(&path),
                    }));
                }
                let (i, o) = crate::llm::take_usage();
                let speed = crate::llm::take_speed();
                app.push(json!({
                    "t": "done", "in": i, "out": o, "secs": t0.elapsed().as_secs_f64(),
                    "tps": speed.map(crate::agent::tps),
                    "context": agent.context_percent(),
                    "model": agent.cfg.provider.model.rsplit('/').next().unwrap_or(""),
                    "yolo": crate::autonomy::yolo_left().map(crate::autonomy::fmt_left),
                }));
                // reflecting can take a minute: say so, and a new message cuts it short.
                // Not when messages are already waiting: they go first, reflection comes later.
                let review = agent.review_due() && {
                    let g = agent.inbox.lock().unwrap_or_else(|e| e.into_inner());
                    let idle = g.is_empty();
                    if idle {
                        app.reviewing.store(true, Ordering::SeqCst);
                    }
                    idle
                };
                if review {
                    app.push(json!({ "t": "learning", "on": true }));
                    agent.review();
                    app.reviewing.store(false, Ordering::SeqCst);
                    app.push(json!({ "t": "learning", "on": false }));
                }
                // what was sent meanwhile and didn't join the turn is the next message
                let next: Vec<(String, Vec<String>)> = {
                    let mut g = agent.inbox.lock().unwrap_or_else(|e| e.into_inner());
                    if g.is_empty() {
                        app.busy.store(false, Ordering::SeqCst);
                    }
                    g.drain(..).collect()
                };
                if !next.is_empty() {
                    let text =
                        next.iter().map(|(t, _)| t.as_str()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
                    let images: Vec<String> = next.into_iter().flat_map(|(_, im)| im).take(6).collect();
                    app.push_queue();
                    app.push(json!({ "t": "user", "text": text, "images": images.len() }));
                    let sent = app.jobs.lock().map(|j| j.send(Job::Send { text, images }).is_ok()).unwrap_or(false);
                    if !sent {
                        app.busy.store(false, Ordering::SeqCst);
                    }
                }
            }
        }
    }
}

/// Learn from a chat that was just left, if it had anything worth reviewing.
fn review_left(app: &App, mut old: Agent) {
    if !old.has_unreviewed() {
        return;
    }
    app.push(json!({ "t": "learning", "on": true }));
    old.review();
    app.push(json!({ "t": "learning", "on": false }));
}

fn agent_session(a: &Agent) -> String {
    a.session.id.clone()
}

fn set_session(app: &App, a: &Agent) {
    if let Ok(mut s) = app.session.lock() {
        *s = a.session.id.clone();
    }
    if let Ok(mut m) = app.model.lock() {
        *m = a.cfg.provider.model.clone();
    }
    if let Ok(mut i) = app.inbox.lock() {
        *i = a.inbox.clone();
    }
}

/// What a saved chat showed: the person's messages, the answers, and which tools ran.
fn transcript(home: &Path, id: &str) -> Vec<Value> {
    if id.contains('/') || id.contains("..") {
        return Vec::new();
    }
    let mut out: Vec<Value> = Vec::new();
    for line in crate::util::read(&home.join("sessions").join(format!("{id}.jsonl"))).lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let m = &v["m"];
        let text = m["content"].as_str().unwrap_or("").trim().to_string();
        match m["role"].as_str() {
            Some("user") if !text.is_empty() && !text.starts_with("[pagurus") && !text.starts_with("[Summary") => {
                out.push(json!({ "role": "user", "text": text }))
            }
            Some("assistant") => {
                if !text.is_empty() {
                    out.push(json!({ "role": "assistant", "text": text }));
                }
                for c in m["tool_calls"].as_array().into_iter().flatten() {
                    out.push(json!({
                        "role": "tool", "name": c["function"]["name"],
                        "args": crate::util::one_line(c["function"]["arguments"].as_str().unwrap_or(""), 300),
                    }));
                }
            }
            _ => {}
        }
    }
    out
}

/// Recent chats from the terminal and this app, newest first.
fn sessions(home: &Path, n: usize) -> Vec<Value> {
    let Ok(rd) = std::fs::read_dir(home.join("sessions")) else { return Vec::new() };
    let mut ids: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".jsonl")).map(str::to_string))
        .filter(|id| id.contains("-cli-") || id.contains("-app-"))
        .collect();
    ids.sort_by(|a, b| b.cmp(a));
    ids.into_iter()
        .filter_map(|id| {
            let p = home.join("sessions").join(format!("{id}.jsonl"));
            let f = std::fs::File::open(&p).ok()?;
            let first = BufReader::new(f)
                .lines()
                .map_while(Result::ok)
                .filter_map(|l| serde_json::from_str::<Value>(&l).ok())
                .find(|v| v["m"]["role"] == "user")?;
            let title = crate::util::one_line(first["m"]["content"].as_str().unwrap_or(""), 60);
            let when: u64 = id.split('-').next()?.parse().ok()?;
            Some(json!({ "id": id, "title": title, "when": when }))
        })
        .take(n)
        .collect()
}

/// What makes this pagurus itself: personality, memory, skills and what it learned.
fn brain(home: &Path) -> Value {
    let cfg = crate::config::load(home).unwrap_or_default();
    let usage = crate::skills::usage(home);
    let skills: Vec<Value> = crate::tools::skill_index(home)
        .into_iter()
        .map(|(name, desc)| {
            let u = usage.get(&name);
            json!({
                "name": name, "desc": desc,
                "uses": u.map(|u| u.uses).unwrap_or(0), "last": u.map(|u| u.last).unwrap_or(0),
                "ok": u.map(|u| u.ok).unwrap_or(0), "fail": u.map(|u| u.fail).unwrap_or(0),
                "cold": crate::skills::is_cold(home, &name, u),
            })
        })
        .collect();
    let pending: Vec<Value> = crate::learn::pending(home)
        .iter()
        .map(|p| {
            json!({ "id": p.id, "created": p.created, "summary": crate::learn::summary(&p.change),
                    "reason": p.reason, "origin": p.origin })
        })
        .collect();
    json!({
        "soul": crate::util::read(&home.join("SOUL.md")),
        "memory": crate::util::read(&crate::learn::file_for(home, crate::learn::Target::Memory)),
        "user": crate::util::read(&crate::learn::file_for(home, crate::learn::Target::User)),
        "limits": { "memory": cfg.learning.memory_char_limit, "user": cfg.learning.user_char_limit },
        "learning": cfg.learning.mode,
        "skills": skills,
        "archived": crate::skills::archived(home),
        "pending": pending,
        "recent": crate::learn::recent(home, 40),
        "locks": crate::learn::locks(home),
    })
}

fn kind_of(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("pdf") => "pdf",
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "svg") => "image",
        Some("mp3" | "ogg" | "opus" | "wav" | "m4a") => "audio",
        Some("mp4" | "mov" | "webm") => "video",
        _ => "file",
    }
}

fn mime(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("mp3") => "audio/mpeg",
        Some("ogg" | "opus") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("m4a") => "audio/mp4",
        Some("mp4") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("txt" | "md" | "log" | "csv" | "json") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Open a file or URL with the system's default app.
fn open_path(what: &str) -> bool {
    let cmd = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    std::process::Command::new(cmd)
        .arg(what)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

// ---------- HTTP ----------

struct Req {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn read_req(s: &TcpStream) -> Result<Req, (u16, String)> {
    let mut r = BufReader::new(s);
    let mut line = String::new();
    r.read_line(&mut line).map_err(|e| (400, e.to_string()))?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).map_err(|e| (400, e.to_string()))? == 0 || h.trim().is_empty() {
            break;
        }
        if headers.len() > 64 || h.len() > 8192 {
            return Err((400, "headers too large".into()));
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let len: usize = headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    if len > MAX_BODY {
        return Err((413, "too large".into()));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).map_err(|e| (400, e.to_string()))?;
    Ok(Req { method, path, query, headers, body })
}

fn respond(mut s: &TcpStream, status: u16, kind: &str, body: &[u8]) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         X-Frame-Options: SAMEORIGIN\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
}

fn json_resp(s: &TcpStream, status: u16, v: Value) {
    respond(s, status, "application/json", v.to_string().as_bytes());
}

fn query_param<'a>(q: &'a str, key: &str) -> Option<&'a str> {
    q.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| v)
}

impl App {
    fn handle(&self, s: TcpStream) {
        let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(60)));
        let req = match read_req(&s) {
            Ok(r) => r,
            Err((code, m)) => return respond(&s, code, "text/plain", m.as_bytes()),
        };
        let header = |k: &str| req.headers.iter().find(|(h, _)| h == k).map(|(_, v)| v.as_str()).unwrap_or("");
        if !self.hosts.iter().any(|h| h == header("host")) {
            return respond(&s, 403, "text/plain", b"wrong host");
        }
        let path = req.path.as_str();
        match (req.method.as_str(), path) {
            ("GET", "/" | "/index.html") => {
                let page = PAGE.replace("{{TOKEN}}", &self.token).replace("{{VERSION}}", crate::util::version());
                return respond(&s, 200, "text/html; charset=utf-8", page.as_bytes());
            }
            ("GET", "/favicon.png") => return respond(&s, 200, "image/png", FAVICON),
            ("GET", "/mark-black.png") => return respond(&s, 200, "image/png", MARK_BLACK),
            ("GET", "/mark-white.png") => return respond(&s, 200, "image/png", MARK_WHITE),
            ("GET", "/wordmark-light.svg") => return respond(&s, 200, "image/svg+xml", WORD_LIGHT.as_bytes()),
            ("GET", "/wordmark-dark.svg") => return respond(&s, 200, "image/svg+xml", WORD_DARK.as_bytes()),
            _ => {}
        }
        // files: <iframe>/<img> can't send headers, so the token rides in the query
        let token = if path == "/api/file" { query_param(&req.query, "k").unwrap_or("") } else { header("x-pagurus") };
        if !path.starts_with("/api/") || token != self.token {
            return respond(&s, if path.starts_with("/api/") { 403 } else { 404 }, "text/plain", b"not found");
        }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or_default();
        let file =
            |id: Option<u64>| -> Option<PathBuf> { self.files.lock().ok().and_then(|f| f.get(id? as usize).cloned()) };
        match (req.method.as_str(), path) {
            ("GET", "/api/events") => {
                let after = query_param(&req.query, "after").and_then(|a| a.parse().ok()).unwrap_or(0);
                let (next, evs) = self.events_after(after, Duration::from_secs(25));
                json_resp(&s, 200, json!({ "next": next, "events": evs }))
            }
            ("GET", "/api/state") => {
                let next = self.events.lock().map(|g| g.0).unwrap_or(0);
                json_resp(
                    &s,
                    200,
                    json!({
                        "busy": self.busy.load(Ordering::SeqCst),
                        "session": self.session.lock().map(|g| g.clone()).unwrap_or_default(),
                        "model": self.model.lock().map(|g| g.clone()).unwrap_or_default(),
                        "version": crate::util::version(),
                        "sessions": sessions(&self.home, 60),
                        "next": next,
                        "yolo": crate::autonomy::yolo_left().map(crate::autonomy::fmt_left),
                        "queue": self.queue_items(),
                        "thinking": self.thinking_mode(),
                    }),
                )
            }
            ("POST", "/api/send") => {
                let text = body["text"].as_str().unwrap_or("").trim().to_string();
                let images: Vec<String> = body["images"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|i| i.as_str())
                    .filter(|i| i.starts_with("data:image/"))
                    .take(6)
                    .map(str::to_string)
                    .collect();
                if text.is_empty() && images.is_empty() {
                    return json_resp(&s, 400, json!({ "error": "empty message" }));
                }
                // the chat's slash commands are run here, not sent to the model (which would
                // only pretend to follow them); any other `/word` goes through as a message
                if images.is_empty() {
                    if let Some(r) = self.slash(&text) {
                        return json_resp(&s, 200, r);
                    }
                }
                {
                    // still working: the message waits in the inbox. The worker checks it under the
                    // same lock before it goes idle, so nothing slips between the two.
                    let q = self.inbox.lock().map(|i| i.clone()).unwrap_or_default();
                    let mut g = q.lock().unwrap_or_else(|e| e.into_inner());
                    if self.busy.swap(true, Ordering::SeqCst) {
                        if self.reviewing.load(Ordering::SeqCst) {
                            // only reflecting on the last answer: cut that short
                            crate::util::CANCEL.store(true, Ordering::SeqCst);
                        }
                        g.push((text, images));
                        drop(g);
                        self.push_queue();
                        return json_resp(&s, 200, json!({ "ok": true, "queued": true }));
                    }
                }
                self.push(json!({ "t": "user", "text": text, "images": images.len() }));
                let sent = self.jobs.lock().map(|j| j.send(Job::Send { text, images }).is_ok()).unwrap_or(false);
                if !sent {
                    self.busy.store(false, Ordering::SeqCst);
                }
                json_resp(&s, if sent { 200 } else { 500 }, json!({ "ok": sent }))
            }
            ("GET", "/api/models") => match crate::config::load(&self.home) {
                Ok(cfg) => {
                    let current = cfg.provider.chain().into_iter().next();
                    let list: Vec<Value> = cfg
                        .provider
                        .choices()
                        .iter()
                        .enumerate()
                        .map(|(i, r)| {
                            json!({ "n": i + 1, "model": r.model, "host": r.host(), "current": Some(r) == current.as_ref() })
                        })
                        .collect();
                    json_resp(&s, 200, json!({ "models": list }))
                }
                Err(e) => json_resp(&s, 400, json!({ "error": e })),
            },
            ("POST", "/api/model") => {
                if self.busy.load(Ordering::SeqCst) {
                    return json_resp(&s, 409, json!({ "error": "still answering — stop it first" }));
                }
                let pick = match &body["n"] {
                    Value::Number(n) => n.to_string(),
                    v => v.as_str().unwrap_or("").trim().to_string(),
                };
                if pick.is_empty() {
                    return json_resp(&s, 400, json!({ "error": "which model?" }));
                }
                let ok = self.jobs.lock().map(|j| j.send(Job::Model(pick)).is_ok()).unwrap_or(false);
                json_resp(&s, 200, json!({ "ok": ok }))
            }
            ("GET", "/api/brain") => json_resp(&s, 200, brain(&self.home)),
            ("GET", "/api/prompt") => match crate::config::load(&self.home) {
                Ok(cfg) => json_resp(&s, 200, json!({ "text": crate::agent::system_prompt(&self.home, &cfg) })),
                Err(e) => json_resp(&s, 400, json!({ "error": e })),
            },
            ("POST", "/api/brain/save") => {
                let file = match body["file"].as_str() {
                    Some("soul") => self.home.join("SOUL.md"),
                    Some("memory") => crate::learn::file_for(&self.home, crate::learn::Target::Memory),
                    Some("user") => crate::learn::file_for(&self.home, crate::learn::Target::User),
                    _ => return json_resp(&s, 400, json!({ "error": "which file?" })),
                };
                let text = body["text"].as_str().unwrap_or("");
                if text.len() > 200_000 {
                    return json_resp(&s, 400, json!({ "error": "too long" }));
                }
                // keep the previous version next to it, so a bad edit is one rename away
                let old = crate::util::read(&file);
                if !old.is_empty() {
                    let _ = crate::util::write_atomic(&file.with_extension("md.before-app-edit"), &old);
                }
                let body = if text.trim().is_empty() { String::new() } else { format!("{}\n", text.trim_end()) };
                match crate::util::write_atomic(&file, &body) {
                    Ok(()) => {
                        self.refresh();
                        json_resp(&s, 200, json!({ "ok": true }))
                    }
                    Err(e) => json_resp(&s, 500, json!({ "error": e })),
                }
            }
            ("GET", "/api/skill") => {
                let name = query_param(&req.query, "name").unwrap_or("");
                if crate::learn::valid_name(name).is_err() {
                    return json_resp(&s, 400, json!({ "error": "bad skill name" }));
                }
                let live = self.home.join("skills").join(name).join("SKILL.md");
                let text = match crate::util::read(&live) {
                    t if !t.is_empty() => t,
                    _ => crate::util::read(&crate::skills::archive_dir(&self.home).join(name).join("SKILL.md")),
                };
                if text.is_empty() {
                    return json_resp(&s, 404, json!({ "error": "no such skill" }));
                }
                json_resp(&s, 200, json!({ "name": name, "text": text }))
            }
            ("POST", "/api/skill/archive") => {
                let name = body["name"].as_str().unwrap_or("");
                if crate::learn::valid_name(name).is_err() {
                    return json_resp(&s, 400, json!({ "error": "bad skill name" }));
                }
                let r = if body["restore"].as_bool() == Some(true) {
                    crate::skills::restore(&self.home, name)
                } else {
                    crate::skills::archive(&self.home, name)
                };
                match r {
                    Ok(m) => {
                        self.refresh();
                        json_resp(&s, 200, json!({ "text": m }))
                    }
                    Err(e) => json_resp(&s, 400, json!({ "error": e })),
                }
            }
            ("POST", "/api/learn") => {
                let id = body["id"].as_str().unwrap_or("");
                let r = match body["action"].as_str() {
                    Some("approve") => {
                        crate::config::load(&self.home).and_then(|cfg| crate::learn::approve(&self.home, &cfg, id))
                    }
                    Some("reject") => crate::learn::reject(&self.home, id, body["note"].as_str().unwrap_or("")),
                    Some("undo") => crate::learn::rollback(&self.home, id),
                    Some("seen") => {
                        crate::learn::mark_seen(&self.home);
                        Ok(String::new())
                    }
                    _ => Err("approve, reject, undo or seen".into()),
                };
                match r {
                    Ok(m) => {
                        self.refresh();
                        json_resp(&s, 200, json!({ "text": m }))
                    }
                    Err(e) => json_resp(&s, 400, json!({ "error": e })),
                }
            }
            ("GET", "/api/approvals") => json_resp(&s, 200, self.approvals()),
            ("POST", "/api/approvals") => {
                let list = |k: &str| -> Vec<String> {
                    body[k].as_array().into_iter().flatten().filter_map(|x| x.as_str()).map(str::to_string).collect()
                };
                let cur = crate::config::load(&self.home).map(|c| c.tools).unwrap_or_default();
                let mode = body["autonomy"].as_str().unwrap_or(&cur.autonomy).to_string();
                let allow = if body["auto_allow"].is_array() { list("auto_allow") } else { cur.auto_allow };
                let deny = if body["shell_deny"].is_array() { list("shell_deny") } else { cur.shell_deny };
                match crate::config::save_approvals(&self.home, &mode, &allow, &deny) {
                    Ok(()) => {
                        self.reload();
                        json_resp(&s, 200, self.approvals())
                    }
                    Err(e) => json_resp(&s, 400, json!({ "error": e })),
                }
            }
            ("POST", "/api/yolo") => {
                let secs = body["secs"].as_u64().unwrap_or(0).min(crate::autonomy::MAX_YOLO_SECS);
                crate::autonomy::set_yolo(secs);
                self.push(json!({ "t": "yolo", "left": crate::autonomy::yolo_left().map(crate::autonomy::fmt_left) }));
                json_resp(&s, 200, self.approvals())
            }
            ("POST", "/api/stop") => {
                if self.busy.load(Ordering::SeqCst) && !crate::util::CANCEL.swap(true, Ordering::SeqCst) {
                    self.push(json!({ "t": "stopping" }));
                }
                crate::util::CANCEL.store(true, Ordering::SeqCst);
                self.give_answer(None);
                // what was waiting goes back to the input box, rather than running after a stop
                self.unqueue_all();
                json_resp(&s, 200, json!({ "ok": true }))
            }
            ("POST", "/api/unqueue") => {
                // take one waiting message back (to edit or delete it)
                let i = body["index"].as_u64().unwrap_or(u64::MAX) as usize;
                let text = body["text"].as_str().unwrap_or("");
                let q = self.inbox.lock().map(|i| i.clone()).unwrap_or_default();
                let taken = q.lock().ok().and_then(|mut q| {
                    let at = if q.get(i).is_some_and(|(t, _)| t == text) {
                        Some(i)
                    } else {
                        q.iter().position(|(t, _)| t == text)
                    };
                    at.map(|at| q.remove(at))
                });
                self.push_queue();
                match taken {
                    Some((t, im)) => json_resp(&s, 200, json!({ "ok": true, "text": t, "images": im })),
                    None => json_resp(&s, 409, json!({ "error": "already sent" })),
                }
            }
            ("POST", "/api/think") => {
                let mode = body["mode"].as_str().unwrap_or("");
                match crate::config::load(&self.home) {
                    Ok(c) => {
                        let msg = crate::config::think_command(&self.home, &c, mode);
                        let mode = self.thinking_mode();
                        self.push(json!({ "t": "thinking_mode", "mode": mode }));
                        json_resp(&s, 200, json!({ "ok": true, "mode": mode, "text": msg }))
                    }
                    Err(e) => json_resp(&s, 400, json!({ "error": e })),
                }
            }
            ("POST", "/api/reply") => {
                let a = body["answer"].as_str().map(str::to_string);
                json_resp(&s, 200, json!({ "ok": self.give_answer(a) }))
            }
            ("POST", "/api/new") | ("POST", "/api/resume") => {
                if self.reviewing.load(Ordering::SeqCst) {
                    crate::util::CANCEL.store(true, Ordering::SeqCst); // reflecting: cut it short
                } else if self.busy.load(Ordering::SeqCst) {
                    return json_resp(&s, 409, json!({ "error": "still answering — stop it first" }));
                }
                self.unqueue_all(); // they were meant for the chat being left
                let job = match body["id"].as_str() {
                    Some(id) if path == "/api/resume" => Job::Resume(id.to_string()),
                    _ => Job::New,
                };
                let ok = self.jobs.lock().map(|j| j.send(job).is_ok()).unwrap_or(false);
                json_resp(&s, 200, json!({ "ok": ok }))
            }
            ("GET", "/api/file") => {
                match file(query_param(&req.query, "id").and_then(|i| i.parse().ok())).and_then(|p| {
                    let b = std::fs::read(&p).ok()?;
                    Some((p, b))
                }) {
                    Some((p, b)) => respond(&s, 200, mime(&p), &b),
                    None => respond(&s, 404, "text/plain", b"no such file"),
                }
            }
            ("POST", "/api/open") | ("POST", "/api/reveal") => match file(body["id"].as_u64()) {
                Some(p) if path == "/api/reveal" && cfg!(target_os = "macos") => {
                    let ok = std::process::Command::new("open").arg("-R").arg(&p).status().is_ok_and(|s| s.success());
                    json_resp(&s, 200, json!({ "ok": ok }))
                }
                Some(p) => {
                    let target = if path == "/api/reveal" { p.parent().unwrap_or(&p).to_path_buf() } else { p };
                    json_resp(&s, 200, json!({ "ok": open_path(&target.to_string_lossy()) }))
                }
                None => json_resp(&s, 404, json!({ "error": "no such file" })),
            },
            _ => respond(&s, 404, "text/plain", b"not found"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(addr: SocketAddr, req: &str) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn app_guards_host_and_token_and_lists_chats() {
        let home = std::env::temp_dir().join(format!("pagurus-app-{}", new_id()));
        std::fs::create_dir_all(home.join("sessions")).unwrap();
        std::fs::write(
            home.join("sessions/1796453009-cli-abc.jsonl"),
            "{\"m\":{\"role\":\"user\",\"content\":\"find quiet artists\"},\"t\":1}\n\
             {\"m\":{\"role\":\"assistant\",\"content\":\"Looking.\",\"tool_calls\":[{\"id\":\"1\",\"type\":\"function\",\"function\":{\"name\":\"art\",\"arguments\":\"{}\"}}]},\"t\":2}\n\
             {\"m\":{\"role\":\"user\",\"content\":\"[pagurus: internal]\"},\"t\":3}\n",
        )
        .unwrap();
        std::fs::write(home.join("sessions/1796453010-run-x.jsonl"), "").unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        let _app = start(home.clone(), Config::default(), l, a).unwrap();
        let host = format!("127.0.0.1:{}", a.port());
        let page = call(a, &format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n"));
        assert!(page.starts_with("HTTP/1.1 200") && page.contains("<title>pagurus</title>"));
        let token =
            page.split("name=\"pagurus-token\" content=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
        assert!(
            call(a, &format!("GET / HTTP/1.1\r\nHost: evil.example:{}\r\n\r\n", a.port())).starts_with("HTTP/1.1 403")
        );
        assert!(call(a, &format!("GET /api/state HTTP/1.1\r\nHost: {host}\r\n\r\n")).starts_with("HTTP/1.1 403"));
        assert!(call(a, &format!("GET /api/file?id=0&k=wrong HTTP/1.1\r\nHost: {host}\r\n\r\n"))
            .starts_with("HTTP/1.1 403"));
        let st = call(a, &format!("GET /api/state HTTP/1.1\r\nHost: {host}\r\nX-Pagurus: {token}\r\n\r\n"));
        assert!(st.starts_with("HTTP/1.1 200") && st.contains("find quiet artists") && !st.contains("-run-"), "{st}");
        assert!(
            call(a, &format!("GET /api/file?id=0&k={token} HTTP/1.1\r\nHost: {host}\r\n\r\n"))
                .starts_with("HTTP/1.1 404"),
            "only attached files"
        );
        let t = transcript(&home, "1796453009-cli-abc");
        assert_eq!(t.len(), 3, "{t:?}");
        assert_eq!(t[2]["name"], "art");
        assert!(transcript(&home, "../x").is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn events_wait_and_resume_from_a_number() {
        let (tx, _rx) = channel();
        let app = App {
            home: PathBuf::new(),
            token: String::new(),
            hosts: vec![],
            conns: AtomicUsize::new(0),
            events: Mutex::new((0, Vec::new())),
            wake: Condvar::new(),
            jobs: Mutex::new(tx),
            busy: AtomicBool::new(false),
            reviewing: AtomicBool::new(false),
            answer: Mutex::new(None),
            files: Mutex::new(Vec::new()),
            session: Mutex::new(String::new()),
            model: Mutex::new(String::new()),
            inbox: Mutex::new(Default::default()),
        };
        app.push(json!({ "t": "a" }));
        app.push(json!({ "t": "b" }));
        let (next, evs) = app.events_after(1, Duration::from_millis(10));
        assert_eq!((next, evs.len(), evs[0]["t"].as_str()), (2, 1, Some("b")));
        let t0 = std::time::Instant::now();
        assert!(app.events_after(2, Duration::from_millis(50)).1.is_empty());
        assert!(t0.elapsed() >= Duration::from_millis(45));
        assert!(!app.give_answer(Some("yes".into())), "nothing was asked");
    }
}
