//! The desktop app (feature `app`): `pagurus app` serves a chat window on this
//! machine and opens it. The macOS wrapper (macos/) shows the same page as a
//! normal app, so pagurus can be used without a terminal.
//!
//! Every open chat runs on its own worker thread that owns its Agent, so one
//! can work while the person reads or writes in another (at most MAX_RUNNING
//! answer at once). The page sends messages and long-polls for what happens
//! (streamed text, tool steps, questions, approvals, attached files); each
//! event names its chat, and a chat's events are kept so the window can show
//! it again when it's opened.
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
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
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
/// Files attached to a message (they're copied into the workspace).
const MAX_UPLOAD: usize = 20 * 1024 * 1024;

enum Job {
    Send {
        text: String,
        images: Vec<String>,
    },
    /// Personality, memory or a skill changed in the app: rebuild the prompt for the next message.
    Refresh,
    Reload,
    /// `/model <pick>`: a number from the list or a name.
    Model(String),
    /// Take back the last message and what pagurus did for it: send it again (retry),
    /// or give it back to the input box (edit).
    Rewind {
        resend: bool,
    },
    /// The window moved to another chat: learn from this one, then end (if it isn't working).
    Leave,
    /// End without learning from it (it was deleted).
    Drop,
}

/// Most chats that answer at the same time. More wait their turn: they share one
/// model server, and every extra one slows the others down.
const MAX_RUNNING: usize = 2;
/// A chat's events kept for when the window opens it again; past this it is
/// rebuilt from the saved chat at the end of an answer.
const KEEP_CHAT_EVENTS: usize = 20_000;

/// One chat with a worker: its own Agent on its own thread, so chats run side by side.
struct Chat {
    key: u64,
    /// Its session id (an old chat that is resumed may get a new one).
    id: Mutex<String>,
    jobs: Mutex<Sender<Job>>,
    busy: AtomicBool,
    /// Reflecting on the last answer (after `busy` work is shown as done).
    reviewing: AtomicBool,
    /// Where the answer to an open question or approval goes.
    answer: Mutex<Option<Sender<Option<String>>>>,
    /// Messages sent while it works wait here. They join the turn at its next tool
    /// step, or are sent as the next message when it's done.
    inbox: Mutex<crate::agent::Inbox>,
    model: Mutex<String>,
    /// This chat's Stop.
    cancel: Arc<AtomicBool>,
    /// Its events since the last reset: what the window replays when it opens the chat.
    log: Mutex<Vec<Value>>,
    /// Waiting for the person (an approval or a question).
    waiting: AtomicBool,
    /// Finished while another chat was on screen.
    unread: AtomicBool,
    /// The worker has ended.
    closed: AtomicBool,
}

impl Chat {
    fn id(&self) -> String {
        self.id.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn send(&self, job: Job) -> bool {
        self.jobs.lock().map(|j| j.send(job).is_ok()).unwrap_or(false)
    }

    fn give_answer(&self, a: Option<String>) -> bool {
        match self.answer.lock().ok().and_then(|mut g| g.take()) {
            Some(tx) => tx.send(a).is_ok(),
            None => false,
        }
    }

    /// The messages waiting for the running answer, as the window shows them.
    fn queue_items(&self) -> Vec<Value> {
        let q = self.inbox.lock().map(|i| i.clone()).unwrap_or_default();
        let items = q.lock().map(|q| q.iter().map(|(t, im)| json!({ "text": t, "images": im.len() })).collect());
        items.unwrap_or_default()
    }
}

/// Where the answer to one built-in browser step goes.
type BrowserReply = Sender<Result<Value, String>>;

struct App {
    home: PathBuf,
    cfg: Config,
    token: String,
    hosts: Vec<String>,
    conns: AtomicUsize,
    /// (next seq, events) — each event carries its "seq", and a chat's its "chat".
    events: Mutex<(u64, Vec<Value>)>,
    wake: Condvar,
    chats: Mutex<Vec<Arc<Chat>>>,
    /// The chat on screen.
    viewing: Mutex<String>,
    next_key: AtomicU64,
    /// Answers running now, against MAX_RUNNING.
    running: Mutex<usize>,
    slot: Condvar,
    /// One reflection at a time: they edit the same memory files.
    learning: Mutex<()>,
    /// Files the chats attached, by id.
    files: Mutex<Vec<PathBuf>>,
    /// Steps sent to the Mac app's built-in browser, waiting for its answer, by id.
    browser: Mutex<Vec<(u64, BrowserReply)>>,
    /// The window is on screen and in front (the page says so): long answers then
    /// don't need a Telegram ping.
    watching: AtomicBool,
}

impl App {
    /// `/yolo`, `/new`, `/model`, `/stop`, `/audit`, `/help`. None: not a command, send it on.
    fn slash(self: &Arc<Self>, c: &Arc<Chat>, text: &str) -> Option<Value> {
        let mut words = text.split_whitespace();
        let cmd = words.next()?.to_lowercase();
        let arg = words.collect::<Vec<_>>().join(" ");
        let note = |t: String| {
            self.push_chat(c, json!({ "t": "user", "text": text, "images": 0, "cmd": true }));
            self.push_chat(c, json!({ "t": "status", "text": t }));
        };
        match cmd.as_str() {
            "/yolo" => {
                note(crate::autonomy::command(&arg, crate::autonomy::yolo_left(), &mut crate::autonomy::set_yolo));
                self.push(json!({ "t": "yolo", "left": crate::autonomy::yolo_left().map(crate::autonomy::fmt_left) }));
            }
            "/stop" => {
                c.cancel.store(true, Ordering::SeqCst);
                c.give_answer(None);
                note("Stopping.".into());
            }
            "/audit" => note(crate::autonomy::report(&self.home, arg == "all", 20)),
            "/think" => {
                let cfg = crate::config::load(&self.home);
                match cfg {
                    Ok(cf) => note(crate::config::think_command(&self.home, &cf, &arg)),
                    Err(e) => note(e),
                }
                self.push(json!({ "t": "thinking_mode", "mode": self.thinking_mode() }));
            }
            "/model" if c.busy.load(Ordering::SeqCst) => {
                return Some(json!({ "error": "still answering — stop it or wait" }));
            }
            "/new" => match self.new_chat() {
                Ok(snap) => self.push(json!({ "t": "switch", "snapshot": snap })),
                Err(e) => return Some(json!({ "error": e })),
            },
            "/model" if arg.is_empty() => {
                note("Pick a model from the menu at the top right, or type /model <name>.".into())
            }
            "/model" => {
                c.send(Job::Model(arg));
            }
            "/help" => note(
                "Commands here: /yolo [30m | 2h | off | status] · /stop · /new · /model <name> · /think [on | off | auto] · /audit [all]. \
                 Personality, memory and skills are under Settings in the sidebar."
                    .into(),
            ),
            _ => return None,
        }
        Some(json!({ "ok": true }))
    }

    fn push_queue(&self, c: &Chat) {
        self.push_chat(c, json!({ "t": "queue", "items": c.queue_items() }));
    }

    /// Take every waiting message out of the queue (stop, delete): they go back to the input box.
    fn unqueue_all(&self, c: &Chat) {
        let q = c.inbox.lock().map(|i| i.clone()).unwrap_or_default();
        let items: Vec<(String, Vec<String>)> = q.lock().map(|mut q| q.drain(..).collect()).unwrap_or_default();
        if !items.is_empty() {
            let back: Vec<Value> = items.iter().map(|(t, im)| json!({ "text": t, "images": im })).collect();
            self.push_chat(c, json!({ "t": "unqueue", "items": back }));
            self.push_queue(c);
        }
    }

    /// Every chat rebuilds its prompt before its next message (a running answer keeps the one it started with).
    fn refresh(&self) {
        for c in self.live() {
            c.send(Job::Refresh);
        }
    }

    /// Every chat reloads the approval settings for its next answer.
    fn reload(&self) {
        for c in self.live() {
            c.send(Job::Reload);
        }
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

    /// An event for the whole window (not one chat's).
    fn push(&self, ev: Value) {
        self.push_inner(None, ev);
    }

    /// An event of one chat: the window shows it if that chat is on screen, and it is
    /// kept with the chat for when the window opens it again.
    fn push_chat(&self, c: &Chat, mut ev: Value) {
        ev["chat"] = json!(c.id());
        match ev["t"].as_str() {
            Some("approve" | "ask") => c.waiting.store(true, Ordering::SeqCst),
            Some("asked") => c.waiting.store(false, Ordering::SeqCst),
            Some("done") if !self.is_viewing(c) => c.unread.store(true, Ordering::SeqCst),
            _ => {}
        }
        self.push_inner(Some(c), ev);
    }

    fn push_inner(&self, c: Option<&Chat>, mut ev: Value) {
        let Ok(mut g) = self.events.lock() else { return };
        ev["seq"] = json!(g.0);
        g.0 += 1;
        if let Some(c) = c {
            if let Ok(mut log) = c.log.lock() {
                if ev["t"] == "reset" {
                    log.clear();
                }
                log.push(ev.clone());
            }
        }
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
    fn ask(&self, c: &Chat, ev: Value, secs: u64) -> Option<String> {
        let (tx, rx) = channel();
        if let Ok(mut a) = c.answer.lock() {
            *a = Some(tx);
        }
        self.push_chat(c, ev);
        let got = rx.recv_timeout(Duration::from_secs(secs)).ok().flatten();
        if let Ok(mut a) = c.answer.lock() {
            *a = None;
        }
        self.push_chat(c, json!({ "t": "asked", "answer": got }));
        got
    }

    fn live(&self) -> Vec<Arc<Chat>> {
        self.chats
            .lock()
            .map(|g| g.iter().filter(|c| !c.closed.load(Ordering::SeqCst)).cloned().collect())
            .unwrap_or_default()
    }

    fn find(&self, id: &str) -> Option<Arc<Chat>> {
        self.live().into_iter().find(|c| c.id() == id)
    }

    fn is_viewing(&self, c: &Chat) -> bool {
        self.viewing.lock().map(|v| *v == c.id()).unwrap_or(false)
    }

    /// The chat a request is about: the one it names, else the one on screen.
    fn target(&self, body: &Value) -> Option<Arc<Chat>> {
        let id = match body["chat"].as_str() {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => self.viewing.lock().map(|v| v.clone()).unwrap_or_default(),
        };
        self.find(&id)
    }

    /// What the window needs to show a chat: its events so far and its state.
    fn snapshot(&self, c: &Chat) -> Value {
        let next = self.events.lock().map(|g| g.0).unwrap_or(0);
        json!({
            "id": c.id(),
            "events": c.log.lock().map(|l| l.clone()).unwrap_or_default(),
            "busy": c.busy.load(Ordering::SeqCst),
            "queue": c.queue_items(),
            "model": c.model.lock().map(|m| m.clone()).unwrap_or_default(),
            "next": next,
        })
    }

    /// Put a chat on screen. The chat that was there learns and ends, unless it is still working
    /// (then it does so when it finishes).
    fn show(&self, c: &Arc<Chat>) -> Value {
        let old = self.viewing.lock().map(|mut v| std::mem::replace(&mut *v, c.id())).unwrap_or_default();
        c.unread.store(false, Ordering::SeqCst);
        if old != c.id() {
            if let Some(o) = self.find(&old) {
                if !o.busy.load(Ordering::SeqCst) {
                    o.send(Job::Leave);
                }
            }
        }
        self.snapshot(c)
    }

    /// config.toml as it is now (Settings may have changed it), else as it was at start.
    fn fresh_cfg(&self) -> Config {
        crate::config::load(&self.home).unwrap_or_else(|_| self.cfg.clone())
    }

    fn new_chat(self: &Arc<Self>) -> Result<Value, String> {
        let (home, cfg) = (self.home.clone(), self.fresh_cfg());
        let c = spawn_chat(self, move || {
            let mut a = Agent::new(home, cfg, true, "app")?;
            a.set_interactive(true);
            Ok((a, Vec::new(), String::new()))
        })?;
        Ok(self.show(&c))
    }

    /// Open a saved chat: the one already running, or a new worker that resumes it.
    fn open_chat(self: &Arc<Self>, id: &str) -> Result<Value, String> {
        if let Some(c) = self.find(id) {
            return Ok(self.show(&c));
        }
        if !valid_chat(id) {
            return Err("which chat?".into());
        }
        let (home, cfg, id) = (self.home.clone(), self.fresh_cfg(), id.to_string());
        let c = spawn_chat(self, move || {
            let messages = transcript(&home, &id);
            let mut a = Agent::resume(home.clone(), cfg, "app", &id)?;
            a.set_interactive(true);
            let note = if a.session.id == id {
                String::new()
            } else {
                "This chat is over a week old: new messages start a fresh chat.".to_string()
            };
            Ok((a, messages, note))
        })?;
        Ok(self.show(&c))
    }

    /// Every open chat switches to `model` (now config.toml's main model).
    fn switch_all(&self, model: &str) {
        let Ok(cfg) = crate::config::load(&self.home) else { return };
        let n = cfg
            .provider
            .choices()
            .iter()
            .position(|r| r.model == model && r.base_url == cfg.provider.base_url.trim_end_matches('/'))
            .map(|i| i + 1);
        for c in self.live() {
            match n {
                Some(n) => c.send(Job::Model(n.to_string())),
                None => c.send(Job::Model(model.to_string())),
            };
        }
    }

    /// One step in the window's built-in browser: the page hands it to the Mac app,
    /// which does it and answers through /api/browser/result.
    fn browser_step(&self, op: &str, arg: Value) -> Result<Value, String> {
        let id = self.next_key.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = channel();
        if let Ok(mut w) = self.browser.lock() {
            w.push((id, tx));
        }
        self.push(json!({ "t": "browser", "id": id, "op": op, "arg": arg }));
        let secs = match op {
            "navigate" => 45,
            "settle" | "back" => 20,
            _ => 25,
        };
        let t0 = std::time::Instant::now();
        let r = loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(r) => break r,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break Err("the app's browser went away".into()),
                Err(_) if crate::util::cancelled() => break Err("stopped by the user".into()),
                Err(_) if t0.elapsed().as_secs() >= secs => {
                    break Err(format!("the app's browser didn't answer within {secs} s"))
                }
                Err(_) => {}
            }
        };
        if let Ok(mut w) = self.browser.lock() {
            w.retain(|(i, _)| *i != id);
        }
        r
    }

    /// The window's sidebar: which chats are working, waiting for the person, or finished unseen.
    fn live_state(&self) -> Vec<Value> {
        self.live()
            .iter()
            .map(|c| {
                json!({
                    "id": c.id(), "busy": c.busy.load(Ordering::SeqCst),
                    "waiting": c.waiting.load(Ordering::SeqCst), "unread": c.unread.load(Ordering::SeqCst),
                })
            })
            .collect()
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
    // a first start from the Mac app: make the home and default config, then let the
    // window walk through choosing a model (Settings › Models)
    if !home.join("config.toml").exists() {
        crate::init(home)?;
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
    let app = Arc::new(App {
        home: home.clone(),
        cfg,
        token: format!("{}{}", new_id(), new_id()),
        hosts: vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")],
        conns: AtomicUsize::new(0),
        events: Mutex::new((0, Vec::new())),
        wake: Condvar::new(),
        chats: Mutex::new(Vec::new()),
        viewing: Mutex::new(String::new()),
        next_key: AtomicU64::new(1),
        running: Mutex::new(0),
        slot: Condvar::new(),
        learning: Mutex::new(()),
        files: Mutex::new(Vec::new()),
        browser: Mutex::new(Vec::new()),
        watching: AtomicBool::new(true),
    });
    // before a model is chosen there is nothing to start: Settings › Models opens instead
    if let Err(e) = app.new_chat() {
        if !crate::providers::setup_needed(&app.cfg) {
            app.push(json!({ "t": "error", "text": format!("pagurus could not start: {e}") }));
        }
    }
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

// ---------- the chats ----------

/// What a new worker starts from: its Agent, the messages to show, and a note.
type Opening = (Agent, Vec<Value>, String);

/// Start a chat on its own thread. `make` builds its Agent there; this waits until it has
/// (or failed), so the chat has its id when this returns.
fn spawn_chat(
    app: &Arc<App>,
    make: impl FnOnce() -> Result<Opening, String> + Send + 'static,
) -> Result<Arc<Chat>, String> {
    let (jobs_tx, jobs) = channel();
    let c = Arc::new(Chat {
        key: app.next_key.fetch_add(1, Ordering::SeqCst),
        id: Mutex::new(String::new()),
        jobs: Mutex::new(jobs_tx),
        busy: AtomicBool::new(false),
        reviewing: AtomicBool::new(false),
        answer: Mutex::new(None),
        inbox: Mutex::new(Default::default()),
        model: Mutex::new(String::new()),
        cancel: Arc::new(AtomicBool::new(false)),
        log: Mutex::new(Vec::new()),
        waiting: AtomicBool::new(false),
        unread: AtomicBool::new(false),
        closed: AtomicBool::new(false),
    });
    let (ready_tx, ready) = channel::<Result<(), String>>();
    let (a, cc) = (app.clone(), c.clone());
    std::thread::Builder::new()
        .name("pagurus-app-chat".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let (agent, messages, note) = match make() {
                Ok(x) => x,
                Err(e) => {
                    cc.closed.store(true, Ordering::SeqCst);
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            set_session(&cc, &agent);
            if let Ok(mut g) = a.chats.lock() {
                g.retain(|x| !x.closed.load(Ordering::SeqCst));
                g.push(cc.clone());
            }
            a.push_chat(&cc, json!({ "t": "reset", "session": cc.id(), "messages": messages, "note": note }));
            let _ = ready_tx.send(Ok(()));
            worker(a, cc, agent, jobs);
        })
        .map_err(|e| e.to_string())?;
    ready.recv().map_err(|_| "the chat could not start".to_string())??;
    Ok(c)
}

/// One chat's thread: its turns, and learning from it when it's left.
fn worker(app: Arc<App>, c: Arc<Chat>, mut agent: Agent, jobs: Receiver<Job>) {
    // everything this chat shows goes to its own place in the window, and Stop is its own
    let (sink_app, sink_chat) = (app.clone(), c.clone());
    crate::util::Scope {
        key: c.key,
        cancel: Some(c.cancel.clone()),
        web: Some(Arc::new(move |ev: Value| sink_app.push_chat(&sink_chat, ev))),
    }
    .enter();
    crate::llm::set_stream(Some(Box::new(crate::ui::web_delta)));
    let thinker = c.clone();
    crate::llm::set_reason_stream(Some(Box::new(move |t: &str| {
        // reflecting after an answer thinks too, but that isn't part of the chat
        if !thinker.reviewing.load(Ordering::SeqCst) {
            crate::ui::web_reason(t);
        }
    })));
    let (asker_app, asker_chat) = (app.clone(), c.clone());
    crate::ask::set_asker(Some(Box::new(move |q: &str, options: &[String]| {
        let ev = json!({ "t": "ask", "question": q, "options": options });
        let a = asker_app.ask(&asker_chat, ev, crate::ask::WAIT_SECS)?;
        Some(crate::ask::pick(&a, options))
    })));
    let home = app.home.clone();
    for job in jobs {
        match job {
            Job::Leave => {
                if c.busy.load(Ordering::SeqCst) || app.is_viewing(&c) {
                    continue; // working again, or back on screen
                }
                close(&app, &c);
                review_left(&app, &c, &mut agent);
                return;
            }
            Job::Drop => {
                close(&app, &c);
                return;
            }
            Job::Rewind { resend } => match agent.undo_last_full() {
                Some((text, images)) => {
                    app.push_chat(
                        &c,
                        json!({
                            "t": "rewound", "resend": resend, "text": text,
                            "images": if resend { json!([]) } else { json!(images) },
                        }),
                    );
                    if resend {
                        app.push_chat(&c, json!({ "t": "user", "text": text, "images": images.len() }));
                        if !c.send(Job::Send { text, images }) {
                            c.busy.store(false, Ordering::SeqCst);
                        }
                    }
                }
                None => {
                    if resend {
                        c.busy.store(false, Ordering::SeqCst);
                    }
                    app.push_chat(&c, json!({ "t": "status", "text": "Nothing to take back in this chat." }));
                }
            },
            Job::Refresh => agent.refresh_system(),
            Job::Reload => match crate::config::load(&home) {
                Ok(cf) => agent.cfg.tools = cf.tools,
                Err(e) => app.push_chat(&c, json!({ "t": "error", "text": e })),
            },
            // from config.toml as it is now: Settings › Models may have changed the list
            Job::Model(pick) => {
                if !pick.trim().is_empty() {
                    // a local model may need its server started first: that can take a minute
                    app.push_chat(&c, json!({ "t": "status", "text": "Switching model…" }));
                }
                let done = crate::config::model_command(
                    &home,
                    &crate::config::load(&home).unwrap_or_else(|_| agent.cfg.clone()),
                    &pick,
                );
                match done {
                    Ok((msg, Some(new))) => match agent.switch_model(&new) {
                        Ok(()) => {
                            set_session(&c, &agent);
                            app.push_chat(&c, json!({ "t": "model", "model": new.provider.model, "text": msg }));
                        }
                        Err(e) => app.push_chat(&c, json!({ "t": "error", "text": e })),
                    },
                    Ok((msg, None)) => app.push_chat(&c, json!({ "t": "status", "text": msg })),
                    Err(e) => app.push_chat(&c, json!({ "t": "error", "text": e })),
                }
            }
            Job::Send { text, images } => {
                c.busy.store(true, Ordering::SeqCst);
                crate::util::reset_cancel();
                let _ = crate::llm::take_usage();
                let _ = crate::llm::take_speed();
                let t0 = std::time::Instant::now();
                app.push_chat(&c, json!({ "t": "turn" }));
                let got_slot = take_slot(&app, &c);
                let r = if got_slot {
                    let approver = approver(&app, &c, agent.cfg.tools.clone());
                    let r = agent.turn_full(&text, images, Some(&approver));
                    give_slot(&app);
                    r
                } else {
                    Err("stopped".into())
                };
                let stopped = crate::util::cancelled();
                if !stopped {
                    ping_if_away(&app, &c, t0.elapsed().as_secs(), &r);
                }
                match r {
                    Ok(t) if !stopped => app.push_chat(&c, json!({ "t": "answer", "text": t })),
                    Ok(_) | Err(_) if stopped => app.push_chat(&c, json!({ "t": "stopped" })),
                    Err(e) => app.push_chat(&c, json!({ "t": "error", "text": e })),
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
                    app.push_chat(
                        &c,
                        json!({
                            "t": "file", "id": id, "caption": caption, "size": size,
                            "name": path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                            "path": path.display().to_string(), "kind": kind_of(&path),
                        }),
                    );
                }
                let (i, o) = crate::llm::take_usage();
                let speed = crate::llm::take_speed();
                app.push_chat(
                    &c,
                    json!({
                        "t": "done", "in": i, "out": o, "secs": t0.elapsed().as_secs_f64(),
                        "tps": speed.map(crate::agent::tps),
                        "context": agent.context_percent(),
                        "model": agent.cfg.provider.model.rsplit('/').next().unwrap_or(""),
                        "yolo": crate::autonomy::yolo_left().map(crate::autonomy::fmt_left),
                    }),
                );
                compact_log(&app, &c);
                // reflecting can take a minute: say so, and a new message cuts it short.
                // Not when messages are already waiting: they go first, reflection comes later.
                let review = agent.review_due() && {
                    let g = agent.inbox.lock().unwrap_or_else(|e| e.into_inner());
                    let idle = g.is_empty();
                    if idle {
                        c.reviewing.store(true, Ordering::SeqCst);
                    }
                    idle
                };
                if review {
                    let _one = app.learning.lock();
                    app.push(json!({ "t": "learning", "on": true }));
                    agent.review();
                    c.reviewing.store(false, Ordering::SeqCst);
                    app.push(json!({ "t": "learning", "on": false }));
                }
                // what was sent meanwhile and didn't join the turn is the next message
                let next: Vec<(String, Vec<String>)> = {
                    let mut g = agent.inbox.lock().unwrap_or_else(|e| e.into_inner());
                    if g.is_empty() {
                        c.busy.store(false, Ordering::SeqCst);
                    }
                    g.drain(..).collect()
                };
                if !next.is_empty() {
                    let text =
                        next.iter().map(|(t, _)| t.as_str()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
                    let images: Vec<String> = next.into_iter().flat_map(|(_, im)| im).take(6).collect();
                    app.push_queue(&c);
                    app.push_chat(&c, json!({ "t": "user", "text": text, "images": images.len() }));
                    if !c.send(Job::Send { text, images }) {
                        c.busy.store(false, Ordering::SeqCst);
                    }
                } else if !app.is_viewing(&c) {
                    // finished while another chat was on screen: learn from it and end;
                    // opening it again resumes it from the saved chat
                    c.send(Job::Leave);
                }
            }
        }
    }
}

/// Wait for a free answer slot (MAX_RUNNING). False: stopped while waiting.
/// Add or remove a folder in `[tools] read_roots` / `write_roots`. A folder pagurus
/// may write it may also read. Never the whole disk, the home folder, or pagurus's own.
fn set_folder(home: &Path, body: &Value) -> Result<String, String> {
    let kind = match body["kind"].as_str() {
        Some("read") => "read_roots",
        Some("write") => "write_roots",
        _ => return Err("read or write?".into()),
    };
    let given = body["path"].as_str().unwrap_or("").trim();
    if given.is_empty() {
        return Err("which folder?".into());
    }
    let raw = if given == "/" { "/".to_string() } else { given.trim_end_matches('/').to_string() };
    let user_home = std::env::var("HOME").ok().and_then(|h| PathBuf::from(h).canonicalize().ok());
    let resolve = |x: &str| -> Option<PathBuf> {
        match (x, &user_home) {
            ("~", Some(h)) => Some(h.clone()),
            _ => crate::util::expand(x).canonicalize().ok(),
        }
    };
    let cfg = crate::config::load(home)?;
    let mut list = if kind == "read_roots" { cfg.tools.read_roots } else { cfg.tools.write_roots };
    let adding = body["action"].as_str() == Some("add");
    if adding {
        let real = resolve(&raw).ok_or(format!("no folder {raw}"))?;
        if !real.is_dir() {
            return Err(format!("{raw} isn't a folder"));
        }
        let own = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
        if real == Path::new("/")
            || Some(&real) == user_home.as_ref()
            || real.starts_with(&own)
            || own.starts_with(&real)
        {
            return Err("pick a project folder: not the whole disk, your home folder or pagurus's own".into());
        }
        if list.iter().any(|x| resolve(x).as_ref() == Some(&real)) {
            return Ok("Already there.".into());
        }
        // keep ~ in the config where it applies: it reads better and moves with the account
        let shown = match user_home.as_ref().and_then(|h| real.strip_prefix(h).ok()) {
            Some(rest) => format!("~/{}", rest.display()),
            None => real.display().to_string(),
        };
        list.push(shown);
    } else {
        let before = list.len();
        let target = resolve(&raw);
        list.retain(|x| x.trim_end_matches('/') != raw && (target.is_none() || resolve(x) != target));
        if list.len() == before {
            return Err(format!("{raw} isn't in the list"));
        }
    }
    let value = format!(
        "[{}]",
        list.iter().map(|x| serde_json::to_string(x).unwrap_or_default()).collect::<Vec<_>>().join(", ")
    );
    crate::config::set_value(home, "tools", kind, &value)?;
    Ok(if adding { "Added: every chat can use it now." } else { "Removed." }.into())
}

/// A long answer finished while nobody was looking at the window: tell the owner on
/// Telegram (`[telegram] done_ping_minutes`), so they needn't keep checking.
fn ping_if_away(app: &Arc<App>, c: &Arc<Chat>, secs: u64, r: &Result<String, String>) {
    let cfg = crate::config::load(&app.home).unwrap_or_else(|_| app.cfg.clone());
    let Some(tg) = &cfg.telegram else { return };
    if tg.done_ping_minutes == 0 || secs < tg.done_ping_minutes * 60 || app.watching.load(Ordering::SeqCst) {
        return;
    }
    let title = chat_title(&app.home, c);
    let text = match r {
        Ok(t) => {
            format!("✅ Done in the pagurus app ({} min){title}\n\n{}", secs / 60, crate::util::clip(t.trim(), 500))
        }
        Err(e) => format!("⚠️ Stopped in the pagurus app ({} min){title}: {}", secs / 60, crate::util::clip(e, 300)),
    };
    std::thread::spawn(move || {
        if let Err(e) = crate::daemon::tell_owner(&cfg, &text) {
            eprintln!("pagurus: done ping: {e}");
        }
    });
}

/// " · <title>" of a chat, if it has one yet.
fn chat_title(home: &Path, c: &Chat) -> String {
    let id = c.id.lock().map(|i| i.clone()).unwrap_or_default();
    app_state(home)["titles"][&id].as_str().filter(|t| !t.is_empty()).map(|t| format!(" · {t}")).unwrap_or_default()
}

fn take_slot(app: &App, c: &Chat) -> bool {
    let Ok(mut n) = app.running.lock() else { return true };
    let mut told = false;
    while *n >= MAX_RUNNING {
        if !told {
            told = true;
            app.push_chat(c, json!({ "t": "status", "text": format!("Waiting: {MAX_RUNNING} other chats are answering. This one starts when one of them is done.") }));
        }
        if crate::util::cancelled() {
            return false;
        }
        n = match app.slot.wait_timeout(n, Duration::from_millis(400)) {
            Ok((g, _)) => g,
            Err(_) => return true,
        };
    }
    *n += 1;
    true
}

fn give_slot(app: &App) {
    if let Ok(mut n) = app.running.lock() {
        *n = n.saturating_sub(1);
    }
    app.slot.notify_all();
}

/// Approving commands in the window, with the settings as they are now (Settings → Approvals).
fn approver(app: &Arc<App>, c: &Arc<Chat>, tools_cfg: crate::config::ToolsCfg) -> impl Fn(&str) -> bool {
    let (ap, c) = (app.clone(), c.clone());
    move |what: &str| -> bool {
        if crate::autonomy::yolo_left().is_some() {
            crate::autonomy::audit(&ap.home, "yolo", what);
            return true;
        }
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
        let a = ap.ask(&c, json!({ "t": "approve", "what": what, "always": always }), 600);
        let yes = matches!(a.as_deref(), Some("yes" | "always"));
        if a.as_deref() == Some("always") {
            if let Some(rules) = &always {
                let mut list = now.auto_allow.clone();
                list.extend(rules.iter().cloned());
                let mode = if now.autonomy == "ask" { "auto" } else { now.autonomy.as_str() };
                match crate::config::save_approvals(&ap.home, mode, &list, &now.shell_deny) {
                    Ok(()) => {
                        let names = rules.iter().map(|r| format!("`{r}`")).collect::<Vec<_>>().join(", ");
                        ap.push_chat(&c, json!({ "t": "status", "text": format!("From now on {names} runs without asking. Change it in Settings → Approvals.") }));
                        ap.reload();
                    }
                    Err(e) => ap.push_chat(&c, json!({ "t": "error", "text": e })),
                }
            }
        }
        crate::autonomy::audit(&ap.home, if yes { "you" } else { "denied" }, what);
        yes
    }
}

/// A long chat's kept events are rebuilt from the saved chat, so they don't grow without end.
fn compact_log(app: &App, c: &Chat) {
    let long = c.log.lock().map(|l| l.len() > KEEP_CHAT_EVENTS).unwrap_or(false);
    if long {
        let id = c.id();
        app.push_chat(c, json!({ "t": "reset", "session": id, "messages": transcript(&app.home, &id), "note": "" }));
    }
}

/// The worker ends: the chat is taken off the list of running ones.
fn close(app: &App, c: &Chat) {
    c.closed.store(true, Ordering::SeqCst);
    if let Ok(mut g) = app.chats.lock() {
        g.retain(|x| !x.closed.load(Ordering::SeqCst));
    }
}

/// Learn from a chat that was just left, if it had anything worth reviewing.
fn review_left(app: &App, c: &Chat, agent: &mut Agent) {
    if !agent.has_unreviewed() {
        return;
    }
    let _one = app.learning.lock();
    c.reviewing.store(true, Ordering::SeqCst);
    app.push(json!({ "t": "learning", "on": true }));
    agent.review();
    app.push(json!({ "t": "learning", "on": false }));
}

fn set_session(c: &Chat, a: &Agent) {
    if let Ok(mut s) = c.id.lock() {
        *s = a.session.id.clone();
    }
    if let Ok(mut m) = c.model.lock() {
        *m = a.cfg.provider.model.clone();
    }
    if let Ok(mut i) = c.inbox.lock() {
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
        if m["role"] == "system" && m["content"] == crate::store::UNDONE {
            if let Some(i) = out.iter().rposition(|v| v["role"] == "user") {
                out.truncate(i);
            }
            continue;
        }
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

/// Settings of the app itself: `state/app.json` (theme, chat names).
fn app_state(home: &Path) -> Value {
    serde_json::from_str(&crate::util::read(&home.join("state").join("app.json"))).unwrap_or_else(|_| json!({}))
}

fn save_app_state(home: &Path, v: &Value) -> Result<(), String> {
    let dir = home.join("state");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    crate::util::write_atomic(&dir.join("app.json"), &serde_json::to_string_pretty(v).unwrap_or_default())
}

fn theme(home: &Path) -> String {
    match app_state(home)["theme"].as_str() {
        Some(t @ ("light" | "dark")) => t.to_string(),
        _ => "system".into(),
    }
}

/// A chat id from the page: a transcript name, nothing that leaves the sessions folder.
fn valid_chat(id: &str) -> bool {
    !id.is_empty()
        && id.len() < 120
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && (id.contains("-cli-") || id.contains("-app-"))
}

/// Recent chats from the terminal and this app, newest first. With `q`: only those whose
/// name or messages contain it (any case), each with the line it was found in.
fn sessions(home: &Path, n: usize, q: &str) -> Vec<Value> {
    let Ok(rd) = std::fs::read_dir(home.join("sessions")) else { return Vec::new() };
    let mut ids: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".jsonl")).map(str::to_string))
        .filter(|id| id.contains("-cli-") || id.contains("-app-"))
        .collect();
    ids.sort_by(|a, b| b.cmp(a));
    let titles = app_state(home)["titles"].clone();
    let q = q.trim().to_lowercase();
    ids.into_iter()
        .filter_map(|id| {
            let p = home.join("sessions").join(format!("{id}.jsonl"));
            let when: u64 = id.split('-').next()?.parse().ok()?;
            let named = titles[&id].as_str().map(str::to_string);
            let mut first = None;
            let mut found = None;
            let f = std::fs::File::open(&p).ok()?;
            for v in
                BufReader::new(f).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str::<Value>(&l).ok())
            {
                if v["m"]["role"] == "user" {
                    first = Some(crate::util::one_line(v["m"]["content"].as_str().unwrap_or(""), 60));
                    break;
                }
            }
            if !q.is_empty() {
                // what the chat shows: exchanges taken back (retry, edit) don't count
                found = transcript(home, &id)
                    .iter()
                    .filter_map(|m| m["text"].as_str())
                    .find(|t| t.to_lowercase().contains(&q))
                    .map(|t| around(t, &q));
            }
            let title = named.clone().or(first)?;
            if !q.is_empty() && found.is_none() && !title.to_lowercase().contains(&q) {
                return None;
            }
            Some(json!({ "id": id, "title": title, "when": when, "named": named.is_some(), "found": found }))
        })
        .take(n)
        .collect()
}

/// A short piece of `text` around where `q` (lowercase) is in it.
fn around(text: &str, q: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let low = flat.to_lowercase();
    let chars: Vec<char> = flat.chars().collect();
    // position in chars of the match (lowercasing can change byte lengths)
    let at = low.find(q).map(|b| low[..b].chars().count()).unwrap_or(0).min(chars.len());
    let start = at.saturating_sub(30);
    let end = (at + q.chars().count() + 60).min(chars.len());
    let mut s: String = chars[start..end].iter().collect();
    if start > 0 {
        s.insert(0, '…');
    }
    if end < chars.len() {
        s.push('…');
    }
    s
}

/// A file name from the page, safe to save: no folders, no hidden files.
fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let s: String =
        base.chars().filter(|c| !c.is_control()).collect::<String>().trim().trim_start_matches('.').to_string();
    let s: String = s.chars().take(120).collect();
    if s.is_empty() {
        "file".into()
    } else {
        s
    }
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
        "limits": { "memory": cfg.learning.memory_char_limit, "user": cfg.learning.user_char_limit,
                    "daily": cfg.learning.auto_daily_limit, "used_today": crate::learn::auto_count_24h(home) },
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
    fn handle(self: &Arc<Self>, s: TcpStream) {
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
                let page = PAGE
                    .replace("{{TOKEN}}", &self.token)
                    .replace("{{VERSION}}", crate::util::version())
                    .replace("{{THEME}}", &theme(&self.home));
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
                let viewing = self.viewing.lock().map(|g| g.clone()).unwrap_or_default();
                let c = self.find(&viewing);
                json_resp(
                    &s,
                    200,
                    json!({
                        "busy": c.as_ref().is_some_and(|c| c.busy.load(Ordering::SeqCst)),
                        "session": viewing,
                        "model": c.as_ref().and_then(|c| c.model.lock().ok().map(|m| m.clone())).unwrap_or_else(|| self.cfg.provider.model.clone()),
                        "version": crate::util::version(),
                        "sessions": sessions(&self.home, 60, ""),
                        "live": self.live_state(),
                        "theme": theme(&self.home),
                        "next": next,
                        "yolo": crate::autonomy::yolo_left().map(crate::autonomy::fmt_left),
                        "queue": c.as_ref().map(|c| c.queue_items()).unwrap_or_default(),
                        "thinking": self.thinking_mode(),
                        "setup_needed": crate::config::load(&self.home)
                            .map(|c| crate::providers::setup_needed(&c))
                            .unwrap_or(true),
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
                // a chat that ended (left while idle) is resumed for this message
                let c = match self.target(&body) {
                    Some(c) => c,
                    None => match body["chat"].as_str().filter(|id| !id.is_empty()).map(|id| self.open_chat(id)) {
                        Some(Ok(_)) => match self.target(&body).or_else(|| self.target(&json!({}))) {
                            Some(c) => c,
                            None => return json_resp(&s, 500, json!({ "error": "that chat could not be opened" })),
                        },
                        Some(Err(e)) => return json_resp(&s, 400, json!({ "error": e })),
                        None => return json_resp(&s, 400, json!({ "error": "which chat?" })),
                    },
                };
                if images.is_empty() {
                    if let Some(r) = self.slash(&c, &text) {
                        return json_resp(&s, 200, r);
                    }
                }
                {
                    // still working: the message waits in the inbox. The worker checks it under the
                    // same lock before it goes idle, so nothing slips between the two.
                    let q = c.inbox.lock().map(|i| i.clone()).unwrap_or_default();
                    let mut g = q.lock().unwrap_or_else(|e| e.into_inner());
                    if c.busy.swap(true, Ordering::SeqCst) {
                        if c.reviewing.load(Ordering::SeqCst) {
                            // only reflecting on the last answer: cut that short
                            c.cancel.store(true, Ordering::SeqCst);
                        }
                        g.push((text, images));
                        drop(g);
                        self.push_queue(&c);
                        return json_resp(&s, 200, json!({ "ok": true, "queued": true }));
                    }
                }
                self.push_chat(&c, json!({ "t": "user", "text": text, "images": images.len() }));
                let sent = c.send(Job::Send { text, images });
                if !sent {
                    c.busy.store(false, Ordering::SeqCst);
                }
                json_resp(&s, if sent { 200 } else { 500 }, json!({ "ok": sent }))
            }
            ("GET", "/api/models") => match crate::config::load(&self.home) {
                Ok(cfg) => {
                    let current = cfg.provider.chain().into_iter().next();
                    let choices = cfg.provider.choices();
                    // which models the servers on this machine have loaded right now (asked in parallel)
                    let mut bases: Vec<String> = choices
                        .iter()
                        .filter(|r| crate::providers::is_local(&r.base_url))
                        .map(|r| r.base_url.clone())
                        .collect();
                    bases.sort();
                    bases.dedup();
                    let loaded: Vec<(String, Vec<String>)> = bases
                        .into_iter()
                        .map(|b| std::thread::spawn(move || (b.clone(), crate::providers::list_models(&b, None, "").unwrap_or_default())))
                        .collect::<Vec<_>>()
                        .into_iter()
                        .filter_map(|h| h.join().ok())
                        .collect();
                    let bg = cfg.provider.background_route().or_else(|| current.clone());
                    let sub = cfg.provider.delegate_route().or_else(|| current.clone());
                    let list: Vec<Value> = choices
                        .iter()
                        .enumerate()
                        .map(|(i, r)| {
                            let local = crate::providers::is_local(&r.base_url);
                            let up = loaded.iter().find(|(b, _)| *b == r.base_url).map(|(_, m)| m.contains(&r.model));
                            json!({ "n": i + 1, "model": r.model, "host": r.host(), "current": Some(r) == current.as_ref(),
                                    "local": local, "group": crate::providers::provider_name(&r.base_url),
                                    "loaded": local && up == Some(true),
                                    "served": cfg.model_server.serve.contains_key(&r.model),
                                    "background": Some(r) == bg.as_ref(), "delegate": Some(r) == sub.as_ref() })
                        })
                        .collect();
                    let name = |r: &Option<crate::config::Route>| r.as_ref().map(|r| r.model.clone()).unwrap_or_default();
                    // fallbacks at another provider: only ones added on purpose as backups get here
                    let backups: Vec<String> = cfg
                        .provider
                        .chain()
                        .into_iter()
                        .skip(1)
                        .filter(|r| {
                            !crate::providers::is_local(&r.base_url)
                                && current.as_ref().is_none_or(|c| c.host() != r.host())
                        })
                        .map(|r| format!("{} · {}", r.model, r.host()))
                        .collect();
                    json_resp(
                        &s,
                        200,
                        json!({ "models": list, "background": name(&bg), "delegate": name(&sub), "backups": backups }),
                    )
                }
                Err(e) => json_resp(&s, 400, json!({ "error": e })),
            },
            ("POST", "/api/model") => {
                let Some(c) = self.target(&body) else {
                    return json_resp(&s, 400, json!({ "error": "which chat?" }));
                };
                if c.busy.load(Ordering::SeqCst) {
                    return json_resp(&s, 409, json!({ "error": "still answering — stop it first" }));
                }
                let pick = match &body["n"] {
                    Value::Number(n) => n.to_string(),
                    v => v.as_str().unwrap_or("").trim().to_string(),
                };
                if pick.is_empty() {
                    return json_resp(&s, 400, json!({ "error": "which model?" }));
                }
                json_resp(&s, 200, json!({ "ok": c.send(Job::Model(pick)) }))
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
                    Some("approve_all") => {
                        crate::config::load(&self.home).and_then(|cfg| crate::learn::approve(&self.home, &cfg, "all"))
                    }
                    // merge MEMORY.md / USER.md now (a model pass; takes a little while)
                    Some("tidy") => crate::config::load(&self.home)
                        .and_then(|cfg| crate::agent::consolidate(&self.home, &cfg, true)),
                    Some("limits") => (|| {
                        let num = |k: &str, lo: u64, hi: u64| -> Result<Option<String>, String> {
                            match body[k].as_u64() {
                                None => Ok(None),
                                Some(n) if (lo..=hi).contains(&n) => Ok(Some(n.to_string())),
                                Some(_) => Err(format!("{k} must be between {lo} and {hi}")),
                            }
                        };
                        let mut done = Vec::new();
                        for (k, lo, hi) in [
                            ("memory_char_limit", 500, 20_000),
                            ("user_char_limit", 300, 12_000),
                            ("auto_daily_limit", 0, 500),
                        ] {
                            if let Some(v) = num(k, lo, hi)? {
                                crate::config::set_value(&self.home, "learning", k, &v)?;
                                done.push(format!("{k} = {v}"));
                            }
                        }
                        Ok(if done.is_empty() {
                            "Nothing changed.".into()
                        } else {
                            format!("Saved: {}.", done.join(", "))
                        })
                    })(),
                    Some("reject") => crate::learn::reject(&self.home, id, body["note"].as_str().unwrap_or("")),
                    Some("undo") => crate::learn::rollback(&self.home, id),
                    Some("seen") => {
                        crate::learn::mark_seen(&self.home);
                        Ok(String::new())
                    }
                    _ => Err("approve, approve_all, tidy, limits, reject, undo or seen".into()),
                };
                match r {
                    Ok(m) => {
                        self.refresh();
                        json_resp(&s, 200, json!({ "text": m }))
                    }
                    Err(e) => json_resp(&s, 400, json!({ "error": e })),
                }
            }
            // the local model server: how it's doing, start/stop, its main settings
            ("GET", "/api/server") => {
                let cfg = crate::config::load(&self.home).unwrap_or_default();
                let mut v = crate::server::status(&self.home, &cfg);
                v["busy_chats"] = json!(self.live().iter().filter(|c| c.busy.load(Ordering::SeqCst)).count());
                json_resp(&s, 200, v)
            }
            ("POST", "/api/server") => {
                let cfg = crate::config::load(&self.home).unwrap_or_default();
                let r = match body["action"].as_str() {
                    Some("save") => match body["settings"].as_object() {
                        Some(m) => crate::server::save(&cfg.model_server, m),
                        None => Err("which settings?".into()),
                    },
                    Some("start") => crate::server::run(&self.home, &cfg, "start"),
                    Some("stop") => crate::server::run(&self.home, &cfg, "stop"),
                    Some("restart") => crate::server::run(&self.home, &cfg, "stop")
                        .and_then(|a| crate::server::run(&self.home, &cfg, "start").map(|b| format!("{a}\n{b}"))),
                    _ => Err("save, start, stop or restart".into()),
                };
                match r {
                    Ok(t) => {
                        json_resp(&s, 200, json!({ "text": t, "status": crate::server::status(&self.home, &cfg) }))
                    }
                    Err(e) => json_resp(&s, 400, json!({ "error": e })),
                }
            }
            // the Mac app's window has a built-in browser: the browser tool uses it from now on
            ("POST", "/api/browser/hello") => {
                let weak = Arc::downgrade(self);
                crate::browser::set_bridge(Some(Arc::new(move |op: &str, arg: Value| match weak.upgrade() {
                    Some(app) => app.browser_step(op, arg),
                    None => Err("the app closed".into()),
                })));
                json_resp(&s, 200, json!({ "ok": true }))
            }
            // the folders pagurus may read and write outside its workspace
            ("GET", "/api/folders") => {
                let cfg = crate::config::load(&self.home).unwrap_or_default();
                json_resp(
                    &s,
                    200,
                    json!({
                        "read": cfg.tools.read_roots, "write": cfg.tools.write_roots,
                        "workspace": self.home.join("workspace").display().to_string(),
                    }),
                )
            }
            ("POST", "/api/folders") => match set_folder(&self.home, &body) {
                Ok(t) => {
                    self.reload(); // open chats too, from their next step
                    json_resp(&s, 200, json!({ "text": t }))
                }
                Err(e) => json_resp(&s, 400, json!({ "error": e })),
            },
            // which model pagurus uses: local servers found here, cloud providers with a key
            ("GET", "/api/providers") => {
                let cfg = crate::config::load(&self.home).unwrap_or_else(|_| self.cfg.clone());
                json_resp(&s, 200, crate::providers::overview(&cfg))
            }
            ("POST", "/api/providers") => {
                let cfg = crate::config::load(&self.home).unwrap_or_else(|_| self.cfg.clone());
                let r: Result<Value, String> = match body["action"].as_str().unwrap_or("") {
                    "detect" => Ok(json!({ "servers": crate::providers::detect(&cfg) })),
                    "models" => crate::providers::pick(&self.home, &body).and_then(|p| {
                        let key = std::env::var(&p.env).ok().filter(|k| !k.is_empty());
                        let listed = crate::providers::list_models(&p.base, key.as_deref(), &p.api);
                        let fallback = crate::providers::suggested(body["preset"].as_str().unwrap_or(""));
                        match listed {
                            Ok(m) if !m.is_empty() => Ok(json!({ "models": m })),
                            _ if !fallback.is_empty() => Ok(json!({ "models": fallback })),
                            Ok(_) => Err("it has no models".into()),
                            Err(e) => Err(e),
                        }
                    }),
                    "test" => crate::providers::pick(&self.home, &body).and_then(|p| {
                        crate::providers::test(&cfg, &p.base, &p.model, &p.env, &p.api).map(|t| json!({ "text": t }))
                    }),
                    "use" => crate::providers::pick(&self.home, &body)
                        .and_then(|p| crate::providers::use_main(&self.home, &cfg, &p).map(|_| p.model))
                        .map(|m| {
                            // a model with a [model_server.serve] command: swap the server too (in the background)
                            let now = crate::config::load(&self.home).unwrap_or_else(|_| cfg.clone());
                            let served = match now.provider.chain().into_iter().next() {
                                Some(r) => crate::config::follow_server(&self.home, &now, &r, false),
                                None => String::new(),
                            };
                            if self.live().is_empty() {
                                // the first model ever (or every chat had failed): start one
                                if let Ok(snap) = self.new_chat() {
                                    self.push(json!({ "t": "switch", "snapshot": snap }));
                                }
                            } else {
                                self.switch_all(&m);
                            }
                            json!({ "text": format!("pagurus now uses {m}.{}", if served.is_empty() { String::new() } else { format!(" {served}") }) })
                        }),
                    kind @ ("extra" | "backup") => crate::providers::pick(&self.home, &body).and_then(|p| {
                        let k = if kind == "extra" { "option" } else { "fallback" };
                        crate::providers::add(&self.home, &cfg, k, &p)
                            .map(|_| json!({ "text": format!("Added {}.", p.model) }))
                    }),
                    "remove" => crate::providers::remove(
                        &self.home,
                        body["model"].as_str().unwrap_or(""),
                        body["base_url"].as_str().unwrap_or("").trim_end_matches('/'),
                    )
                    .map(|_| json!({ "text": "Removed." })),
                    _ => Err("detect, models, test, use, extra, backup or remove".into()),
                };
                match r {
                    Ok(mut v) => {
                        let cfg = crate::config::load(&self.home).unwrap_or(cfg);
                        v["overview"] = crate::providers::overview(&cfg);
                        json_resp(&s, 200, v)
                    }
                    Err(e) => json_resp(&s, 400, json!({ "error": e })),
                }
            }
            // chat channels (Telegram, Discord, Slack, email) and the background service that runs them
            ("GET", "/api/channels") => {
                let cfg = crate::config::load(&self.home).unwrap_or_else(|_| self.cfg.clone());
                json_resp(&s, 200, crate::connect::overview(&self.home, &cfg))
            }
            ("POST", "/api/channels") => {
                let id = body["id"].as_str().unwrap_or("");
                let cfg = || crate::config::load(&self.home).unwrap_or_else(|_| self.cfg.clone());
                let r: Result<Value, String> = match body["action"].as_str().unwrap_or("") {
                    "save" => crate::connect::save(&self.home, &body).map(|t| json!({ "text": t })),
                    "remove" => crate::connect::remove(&self.home, id).map(|t| json!({ "text": t })),
                    "test" => crate::connect::test(&cfg(), id).map(|t| json!({ "text": t })),
                    "chats" => crate::connect::telegram_chats(&cfg(), body["secret"].as_str()),
                    "restart" => crate::setup::service_restart().map(|t| json!({ "text": t })),
                    _ => Err("save, remove, test, chats or restart".into()),
                };
                match r {
                    Ok(mut v) => {
                        v["overview"] = crate::connect::overview(&self.home, &cfg());
                        json_resp(&s, 200, v)
                    }
                    Err(e) => json_resp(&s, 400, json!({ "error": e })),
                }
            }
            ("POST", "/api/visible") => {
                self.watching.store(body["on"].as_bool().unwrap_or(true), Ordering::SeqCst);
                json_resp(&s, 200, json!({ "ok": true }))
            }
            ("POST", "/api/browser/result") => {
                let id = body["id"].as_u64().unwrap_or(0);
                let tx = self.browser.lock().ok().and_then(|mut w| {
                    let at = w.iter().position(|(i, _)| *i == id)?;
                    Some(w.remove(at).1)
                });
                let r = if body["ok"].as_bool() == Some(true) {
                    Ok(body["value"].clone())
                } else {
                    Err(body["value"].as_str().unwrap_or("the browser couldn't do that").to_string())
                };
                json_resp(&s, 200, json!({ "ok": tx.is_some_and(|tx| tx.send(r).is_ok()) }))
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
                let Some(c) = self.target(&body) else { return json_resp(&s, 200, json!({ "ok": true })) };
                if c.busy.load(Ordering::SeqCst) && !c.cancel.swap(true, Ordering::SeqCst) {
                    self.push_chat(&c, json!({ "t": "stopping" }));
                }
                c.cancel.store(true, Ordering::SeqCst);
                c.give_answer(None);
                // what was waiting goes back to the input box, rather than running after a stop
                self.unqueue_all(&c);
                json_resp(&s, 200, json!({ "ok": true }))
            }
            ("POST", "/api/unqueue") => {
                // take one waiting message back (to edit or delete it)
                let i = body["index"].as_u64().unwrap_or(u64::MAX) as usize;
                let text = body["text"].as_str().unwrap_or("");
                let Some(c) = self.target(&body) else { return json_resp(&s, 409, json!({ "error": "already sent" })) };
                let q = c.inbox.lock().map(|i| i.clone()).unwrap_or_default();
                let taken = q.lock().ok().and_then(|mut q| {
                    let at = if q.get(i).is_some_and(|(t, _)| t == text) {
                        Some(i)
                    } else {
                        q.iter().position(|(t, _)| t == text)
                    };
                    at.map(|at| q.remove(at))
                });
                self.push_queue(&c);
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
                json_resp(&s, 200, json!({ "ok": self.target(&body).is_some_and(|c| c.give_answer(a)) }))
            }
            // switching never waits: a chat that is working keeps working in the background
            ("POST", "/api/new") | ("POST", "/api/resume") => {
                let r = match body["id"].as_str() {
                    Some(id) if path != "/api/new" => self.open_chat(id),
                    _ => self.new_chat(),
                };
                match r {
                    Ok(snap) => json_resp(&s, 200, snap),
                    Err(e) => json_resp(&s, 400, json!({ "error": e })),
                }
            }
            ("GET", "/api/chats") => {
                let q = crate::util::url_decode(query_param(&req.query, "q").unwrap_or(""));
                json_resp(&s, 200, json!({ "sessions": sessions(&self.home, 200, &q) }))
            }
            ("POST", "/api/rewind") => {
                let resend = body["resend"].as_bool() == Some(true);
                let Some(c) = self.target(&body) else { return json_resp(&s, 400, json!({ "error": "which chat?" })) };
                if c.busy.load(Ordering::SeqCst) || (resend && c.busy.swap(true, Ordering::SeqCst)) {
                    return json_resp(&s, 409, json!({ "error": "still answering — stop it first" }));
                }
                let ok = c.send(Job::Rewind { resend });
                if !ok && resend {
                    c.busy.store(false, Ordering::SeqCst);
                }
                json_resp(&s, 200, json!({ "ok": ok }))
            }
            ("POST", "/api/chat/rename") => {
                let id = body["id"].as_str().unwrap_or("");
                if !valid_chat(id) {
                    return json_resp(&s, 400, json!({ "error": "which chat?" }));
                }
                let title = crate::util::one_line(body["title"].as_str().unwrap_or(""), 100);
                let mut st = app_state(&self.home);
                if !st["titles"].is_object() {
                    st["titles"] = json!({});
                }
                if title.trim().is_empty() {
                    st["titles"].as_object_mut().map(|t| t.remove(id));
                } else {
                    st["titles"][id] = json!(title.trim());
                }
                match save_app_state(&self.home, &st) {
                    Ok(()) => json_resp(&s, 200, json!({ "ok": true })),
                    Err(e) => json_resp(&s, 500, json!({ "error": e })),
                }
            }
            ("POST", "/api/chat/delete") | ("POST", "/api/chat/restore") => {
                let id = body["id"].as_str().unwrap_or("");
                if !valid_chat(id) {
                    return json_resp(&s, 400, json!({ "error": "which chat?" }));
                }
                let live = self.home.join("sessions").join(format!("{id}.jsonl"));
                let trash = self.home.join("trash").join("sessions").join(format!("{id}.jsonl"));
                let running = self.find(id);
                let current = self.viewing.lock().map(|g| *g == id).unwrap_or(false);
                if path == "/api/chat/delete" {
                    if running.as_ref().is_some_and(|c| c.busy.load(Ordering::SeqCst)) {
                        return json_resp(&s, 409, json!({ "error": "still answering — stop it first" }));
                    }
                    let moved = trash
                        .parent()
                        .map_or(Ok(()), std::fs::create_dir_all)
                        .and_then(|()| std::fs::rename(&live, &trash))
                        .map_err(|e| e.to_string());
                    if let Err(e) = moved {
                        return json_resp(&s, 400, json!({ "error": e }));
                    }
                    crate::store::forget(&self.home, id);
                    // its worker ends without learning from it; the window's chat becomes a fresh one
                    if let Some(c) = running {
                        self.unqueue_all(&c);
                        c.send(Job::Drop);
                    }
                    let snapshot = if current { self.new_chat().ok() } else { None };
                    json_resp(&s, 200, json!({ "ok": true, "current": current, "snapshot": snapshot }))
                } else {
                    if live.exists() {
                        return json_resp(&s, 409, json!({ "error": "that chat is already back" }));
                    }
                    match std::fs::rename(&trash, &live) {
                        Ok(()) => json_resp(&s, 200, json!({ "ok": true })),
                        Err(e) => json_resp(&s, 400, json!({ "error": e.to_string() })),
                    }
                }
            }
            ("POST", "/api/upload") => {
                // a file for pagurus to read: saved in its workspace (where read_file may read)
                let name = safe_name(&crate::util::url_decode(query_param(&req.query, "name").unwrap_or("")));
                if req.body.is_empty() {
                    return json_resp(&s, 400, json!({ "error": "empty file" }));
                }
                if req.body.len() > MAX_UPLOAD {
                    return json_resp(&s, 413, json!({ "error": "files up to 20 MB" }));
                }
                let dir =
                    self.home.join("workspace").join("uploads").join(format!("{}-{}", crate::util::now(), new_id()));
                let file = dir.join(&name);
                match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&file, &req.body)) {
                    Ok(()) => json_resp(&s, 200, json!({ "path": file.display().to_string(), "size": req.body.len() })),
                    Err(e) => json_resp(&s, 500, json!({ "error": e.to_string() })),
                }
            }
            ("POST", "/api/theme") => {
                let t = body["theme"].as_str().unwrap_or("system");
                let t = if matches!(t, "light" | "dark") { t } else { "system" };
                let mut st = app_state(&self.home);
                st["theme"] = json!(t);
                match save_app_state(&self.home, &st) {
                    Ok(()) => json_resp(&s, 200, json!({ "ok": true, "theme": t })),
                    Err(e) => json_resp(&s, 500, json!({ "error": e })),
                }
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
    fn chats_are_searched_renamed_deleted_and_undone_exchanges_left_out() {
        let home = std::env::temp_dir().join(format!("pagurus-app-{}", new_id()));
        std::fs::create_dir_all(home.join("sessions")).unwrap();
        let m = |role: &str, text: &str| json!({ "t": 1, "m": { "role": role, "content": text } }).to_string();
        let lines = [
            m("user", "fix the Tunnel"),
            m("assistant", "The cloudflared tunnel restarted fine."),
            m("user", "and the kiosk?"),
            m("assistant", "kiosk wrong"),
            m("system", crate::store::UNDONE),
            m("user", "the kiosk please"),
        ];
        std::fs::write(home.join("sessions/1796453009-app-abc.jsonl"), lines.join("\n") + "\n").unwrap();
        std::fs::write(home.join("sessions/1796453010-cli-def.jsonl"), m("user", "weather today") + "\n").unwrap();
        let t = transcript(&home, "1796453009-app-abc");
        let texts: Vec<&str> = t.iter().filter_map(|v| v["text"].as_str()).collect();
        assert_eq!(texts, ["fix the Tunnel", "The cloudflared tunnel restarted fine.", "the kiosk please"]);
        assert!(sessions(&home, 50, "wrong").is_empty(), "taken back");
        let hits = sessions(&home, 50, "CLOUDFLARED");
        assert_eq!(hits.len(), 1);
        assert!(hits[0]["found"].as_str().unwrap().contains("cloudflared tunnel"), "{hits:?}");
        assert_eq!(sessions(&home, 50, "").len(), 2);
        assert!(sessions(&home, 50, "nothing like this").is_empty());
        save_app_state(&home, &json!({ "titles": { "1796453010-cli-def": "Weather" } })).unwrap();
        assert_eq!(sessions(&home, 50, "weath")[0]["title"], "Weather");
        assert!(valid_chat("1796453009-app-abc") && !valid_chat("../x-app-") && !valid_chat("1-run-x"));
        assert_eq!(safe_name("../../.ssh/id_rsa"), "ssh/id_rsa".rsplit('/').next().unwrap());
        assert_eq!(safe_name("a/b/report.pdf"), "report.pdf");
        assert_eq!(safe_name(".."), "file");
        assert_eq!(around("ab cd ÉÉ needle tail", "needle"), "ab cd ÉÉ needle tail");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn events_wait_and_resume_from_a_number() {
        let app = App {
            home: PathBuf::new(),
            cfg: Config::default(),
            token: String::new(),
            hosts: vec![],
            conns: AtomicUsize::new(0),
            events: Mutex::new((0, Vec::new())),
            wake: Condvar::new(),
            chats: Mutex::new(Vec::new()),
            viewing: Mutex::new(String::new()),
            next_key: AtomicU64::new(1),
            running: Mutex::new(0),
            slot: Condvar::new(),
            learning: Mutex::new(()),
            files: Mutex::new(Vec::new()),
            browser: Mutex::new(Vec::new()),
            watching: AtomicBool::new(true),
        };
        app.push(json!({ "t": "a" }));
        app.push(json!({ "t": "b" }));
        let (next, evs) = app.events_after(1, Duration::from_millis(10));
        assert_eq!((next, evs.len(), evs[0]["t"].as_str()), (2, 1, Some("b")));
        let t0 = std::time::Instant::now();
        assert!(app.events_after(2, Duration::from_millis(50)).1.is_empty());
        assert!(t0.elapsed() >= Duration::from_millis(45));
        assert!(app.target(&json!({})).is_none(), "no chat is open");
    }
}
