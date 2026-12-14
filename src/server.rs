//! The local model server, seen from the app (feature `app`): is it up, how fast
//! is it, start and stop it, and change its main settings.
//!
//! pagurus doesn't own the server. The person's own scripts stay the source of truth,
//! so the terminal and the app never disagree:
//!
//! ```toml
//! [model_server]
//! name = "Splash"
//! launcher = "~/LocalModels/start-splash-qwen4-4bit.sh"  # ends in `exec <server> serve --flag value …`
//! start = "~/LocalModels/start-splash-qwen4-bg.sh"        # starts it in the background
//! stop = "~/LocalModels/stop-splash-qwen4.sh"
//! health = "http://127.0.0.1:8080/health"
//! ```
//!
//! Or, for several local models that don't fit in memory together (or need different
//! servers), one command per model; switching models then swaps the server too:
//!
//! ```toml
//! [model_server]
//! health = "http://127.0.0.1:8080/health"
//! [model_server.serve]
//! qwen4 = "~/LocalModels/start-splash-qwen4.sh"   # a launcher script works too
//! inkling2 = "mtplx serve --model ~/models/Inkling-2-Mini --model-id inkling2 --port 8080"
//! ```
//!
//! Settings are the launcher's flags. Only a short list of them can be changed here,
//! and only to plain values (a number, a size, a duration), so an edit can't put
//! anything else into the script. The model itself can't use any of this: these are
//! app endpoints, for the person (pagurus's floor already keeps the model off its own
//! settings and services).

use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct ServerCfg {
    pub name: String,
    pub launcher: String,
    pub start: String,
    pub stop: String,
    pub health: String,
    /// `[model_server.serve]`: model → the command that serves it (runs in the
    /// foreground; pagurus puts it in the background). With these, switching models
    /// (app, /model, `pagurus model`) stops the server pagurus started and starts the
    /// new one, for when only one model fits in memory or models need different servers.
    pub serve: std::collections::BTreeMap<String, String>,
}

/// Plain values only: a number with an optional unit, or one word from a list.
#[derive(Clone, Copy)]
enum Kind {
    /// digits, then optionally one of these units
    Num(&'static str),
    /// a number with an optional unit, or one of these words
    NumOr(&'static str, &'static [&'static str]),
    Word(&'static [&'static str]),
}

impl Kind {
    fn ok(self, v: &str) -> bool {
        let num = |units: &str| {
            let digits = v.trim_end_matches(|c: char| units.contains(c));
            let unit_len = v.len() - digits.len();
            !digits.is_empty() && digits.len() <= 7 && digits.chars().all(|c| c.is_ascii_digit()) && unit_len <= 1
        };
        match self {
            Kind::Num(u) => num(u),
            Kind::NumOr(u, words) => num(u) || words.contains(&v),
            Kind::Word(words) => words.contains(&v),
        }
    }
}

/// The flags the app may change: (flag, label, help, allowed values).
const EDITABLE: &[(&str, &str, &str, Kind)] = &[
    ("--max-context", "Context", "Longest conversation the model holds, e.g. 64K.", Kind::Num("KkMm")),
    (
        "--idle-release",
        "Unload after idle",
        "Free the model's memory after this long without a request (e.g. 45m), or off. The next request reloads it (about 40 s).",
        Kind::NumOr("smh", &["off"]),
    ),
    (
        "--thinking-token-budget",
        "Thinking budget",
        "Most thinking tokens per answer before it must answer. Keeps big replies from running out of room.",
        Kind::Num(""),
    ),
    ("--max-memory", "Memory budget", "GPU memory for the model, e.g. 24G (this Mac's limit is about 24G).", Kind::Num("KMG")),
    (
        "--max-cache-disk",
        "SSD cache",
        "Room on the SSD for saved prompts, so long chats don't re-read everything (e.g. 16G; 0 turns it off).",
        Kind::NumOr("KMG", &["auto"]),
    ),
    (
        "--default-reasoning-effort",
        "Default effort",
        "Effort when a request doesn't say: none, minimal, low, medium, high, xhigh or max.",
        Kind::Word(&["none", "off", "minimal", "low", "medium", "high", "xhigh", "max"]),
    ),
];

/// Flags without a value that the app can switch: (flag, label, help, on when the flag is absent).
const SWITCHES: &[(&str, &str, &str, bool)] = &[(
    "--language-only",
    "Images and PDFs",
    "Let the model see pictures, screenshots and PDFs (its vision part loads too: a little more memory).",
    true,
)];

fn path(p: &str) -> PathBuf {
    crate::util::expand(p)
}

/// The `exec … serve …` block of the launcher: (its first and last line index, flags in order).
/// A launcher's flags in order: `--flag` and its value, if it has one.
type Flags = Vec<(String, Option<String>)>;

fn exec_block(script: &str) -> Option<(usize, usize, Flags)> {
    let lines: Vec<&str> = script.lines().collect();
    let start = lines.iter().position(|l| l.trim_start().starts_with("exec "))?;
    let mut end = start;
    while end + 1 < lines.len() && lines[end].trim_end().ends_with('\\') {
        end += 1;
    }
    let joined: String =
        lines[start..=end].iter().map(|l| l.trim_end().trim_end_matches('\\')).collect::<Vec<_>>().join(" ");
    let words = shell_words(&joined);
    let mut flags = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let w = &words[i];
        if w.starts_with("--") {
            let val = words.get(i + 1).filter(|n| !n.starts_with("--") && !n.starts_with('>')).cloned();
            if val.is_some() {
                i += 1;
            }
            flags.push((w.clone(), val));
        }
        i += 1;
    }
    Some((start, end, flags))
}

/// Split a shell line into words, honouring "double" and 'single' quotes (enough for a launcher).
fn shell_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut any = false;
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The log file the launcher writes (`LOG="…"`).
fn log_path(script: &str) -> Option<PathBuf> {
    script.lines().find_map(|l| {
        let v = l.trim().strip_prefix("LOG=")?;
        Some(path(v.trim_matches('"').trim_matches('\'')))
    })
}

/// What the app shows: settings, whether it answers, and how it has been doing.
pub fn status(home: &Path, c: &crate::config::Config) -> Value {
    let cfg = &c.model_server;
    let chat = c.provider.chain().into_iter().next();
    let served = chat.as_ref().filter(|r| cfg.serve.contains_key(&r.model));
    // with one command per model, the flags shown are the chat model's launcher (if it has one)
    let launcher = if cfg.serve.is_empty() {
        cfg.launcher.clone()
    } else {
        served.and_then(|r| entry_script(&cfg.serve[&r.model])).unwrap_or_default()
    };
    if launcher.is_empty() && cfg.serve.is_empty() {
        return json!({ "configured": false });
    }
    let script = crate::util::read(&path(&launcher));
    let flags = exec_block(&script).map(|(_, _, f)| f).unwrap_or_default();
    let editable: Vec<Value> = EDITABLE
        .iter()
        .map(|(flag, label, help, _)| {
            let v = flags.iter().find(|(f, _)| f == flag).and_then(|(_, v)| v.clone());
            json!({ "flag": flag, "label": label, "help": help, "value": v })
        })
        .collect();
    let switches: Vec<Value> = SWITCHES
        .iter()
        .map(|(flag, label, help, inverted)| {
            let present = flags.iter().any(|(f, _)| f == flag);
            json!({ "flag": flag, "label": label, "help": help, "on": present != *inverted })
        })
        .collect();
    let other: Vec<String> = flags
        .iter()
        .filter(|(f, _)| !EDITABLE.iter().any(|(e, ..)| e == f) && !SWITCHES.iter().any(|(e, ..)| e == f))
        .map(|(f, v)| match v {
            Some(v) => format!("{f} {v}"),
            None => f.clone(),
        })
        .collect();
    let up = match served {
        Some(r) => answers(&r.base_url, &r.model),
        None => !cfg.health.is_empty() && health_ok(&cfg.health),
    };
    let run = serving(home);
    let log = match served {
        Some(r) => Some(serve_log(home, cfg, &r.model)),
        None => log_path(&script),
    };
    let up_other = served.is_none() && !cfg.serve.is_empty();
    json!({
        "configured": true,
        "name": if cfg.name.is_empty() { "Model server" } else { cfg.name.as_str() },
        "up": up,
        "model": served.map(|r| r.model.clone()),
        "models": cfg.serve.keys().collect::<Vec<_>>(),
        "loading": !up && served.is_some_and(|r| run["model"].as_str() == Some(r.model.as_str())),
        "not_served": up_other.then(|| chat.as_ref().map(|r| r.model.clone())).flatten(),
        "launcher": launcher,
        "log": log.as_ref().map(|p| p.display().to_string()),
        "settings": if launcher.is_empty() { vec![] } else { editable },
        "problem": if launcher.is_empty() { None } else { problem(&path(&launcher)) },
        "switches": if launcher.is_empty() { vec![] } else { switches },
        "other": other,
        "stats": log.map(|p| stats(&tail(&p, 400_000))).unwrap_or(Value::Null),
        "can_start": !cfg.start.is_empty() || served.is_some(),
        "can_stop": !cfg.stop.is_empty() || !cfg.serve.is_empty(),
    })
}

fn health_ok(url: &str) -> bool {
    ureq::get(url)
        .timeout(Duration::from_secs(2))
        .call()
        .ok()
        .and_then(|r| r.into_string().ok())
        .is_some_and(|b| b.contains("ok"))
}

/// Why the start script couldn't run the launcher, if it couldn't (its errors go nowhere).
fn problem(launcher: &Path) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(launcher) {
        Err(_) => Some(format!("The launcher {} doesn't exist.", launcher.display())),
        Ok(m) if m.permissions().mode() & 0o111 == 0 => Some(format!(
            "The launcher can't be run (it isn't executable), so Start won't work. Fix: chmod +x {}",
            launcher.display()
        )),
        Ok(_) => None,
    }
}

fn tail(p: &Path, max: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(p) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(max)));
    let mut s = String::new();
    let _ = f.read_to_string(&mut s);
    s
}

fn num(line: &str, key: &str) -> Option<f64> {
    let i = line.find(key)? + key.len();
    let rest = line[i..].trim_start();
    let n: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == ',' || *c == '.').collect();
    n.replace(',', "").parse().ok()
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(v[v.len() / 2])
}

/// The last answers in the log: speed, wait for the first word, prompt reuse, unloads, errors.
/// Lines look like `13:46:41 Done · request 158 · input 17,120 · cached 16,832 · output 73 · TTFT 0.6s · 62.6 tok/s`.
fn stats(log: &str) -> Value {
    let done: Vec<&str> = log.lines().filter(|l| l.contains(" Done · ")).collect();
    let recent: Vec<&str> = done.iter().rev().take(30).copied().collect();
    // MTPLX writes one JSON line per answer instead
    let mtplx: Vec<Value> = log
        .lines()
        .filter(|l| l.contains("\"mtplx_openai_generation\""))
        .filter_map(|l| serde_json::from_str::<Value>(&l[l.find('{')?..]).ok())
        .filter(|v| matches!(v["finish_reason"].as_str(), Some("stop" | "length")))
        .collect();
    let mtplx: Vec<&Value> = mtplx.iter().rev().take(30).collect();
    if recent.is_empty() && !mtplx.is_empty() {
        return json!({
            "answers": mtplx.len(),
            "tok_s": median(mtplx.iter().filter_map(|v| v["tok_s"].as_f64()).collect()),
            "ttft": Value::Null,
            "cache_hit": Value::Null,
            "slow_starts": Value::Null,
            "ready": Value::Null,
            "released": Value::Null,
            "errors": Vec::<String>::new(),
        });
    }
    let tps = median(
        recent
            .iter()
            .filter_map(|l| {
                l.split(" · ").find(|p| p.ends_with("tok/s"))?.trim_end_matches("tok/s").trim().parse().ok()
            })
            .collect(),
    );
    let ttft = median(recent.iter().filter_map(|l| num(l, "TTFT")).collect());
    let (inp, cached) = recent
        .iter()
        .fold((0.0, 0.0), |(i, c), l| (i + num(l, "input").unwrap_or(0.0), c + num(l, "cached").unwrap_or(0.0)));
    let slow = recent.iter().filter(|l| num(l, "TTFT").is_some_and(|t| t > 10.0)).count();
    let last =
        |needle: &str| log.lines().rev().find(|l| l.contains(needle)).map(|l| l.chars().take(160).collect::<String>());
    let errors: Vec<String> =
        log.lines().filter(|l| l.contains(" Error ")).rev().take(3).map(|l| l.chars().take(160).collect()).collect();
    json!({
        "answers": recent.len(),
        "tok_s": tps,
        "ttft": ttft,
        "cache_hit": if inp > 0.0 { Some((cached / inp * 100.0).round()) } else { None },
        "slow_starts": slow,
        "ready": last(" Ready · "),
        "released": last("Weights released"),
        "errors": errors,
    })
}

const DROP: &str = "\u{0}drop";

/// Change the launcher's editable flags. `changes`: flag → value ("" removes the flag).
/// Keeps a copy as <launcher>.before-app the first time.
pub fn save(cfg: &ServerCfg, changes: &serde_json::Map<String, Value>) -> Result<String, String> {
    let file = path(&cfg.launcher);
    let script = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let (start, end, flags) = exec_block(&script).ok_or("the launcher has no `exec … serve` line to change")?;
    let mut lines: Vec<String> = script.lines().map(String::from).collect();
    let mut done = Vec::new();
    for (flag, v) in changes {
        if let Some((_, label, _, inverted)) = SWITCHES.iter().find(|(f, ..)| f == flag) {
            let on = v.as_bool().ok_or(format!("{flag}: on or off"))?;
            let want = on != *inverted; // whether the flag should be in the launcher
            let has = flags.iter().any(|(f, _)| f == flag);
            if want == has {
                continue;
            }
            let end = end.min(lines.len() - 1);
            if want {
                lines.insert(end, format!("  {flag} \\"));
            } else if let Some(l) =
                lines.iter_mut().take(end + 1).skip(start).find(|l| l.split_whitespace().any(|w| w == flag))
            {
                let out: Vec<&str> = l.split_whitespace().filter(|w| w != flag).collect();
                let indent: String = l.chars().take_while(|c| c.is_whitespace()).collect();
                *l = if out.iter().all(|w| *w == "\\") { DROP.into() } else { format!("{indent}{}", out.join(" ")) };
            }
            done.push(format!("{label} {}", if on { "on" } else { "off" }));
            continue;
        }
        let Some((_, _, _, kind)) = EDITABLE.iter().find(|(f, ..)| f == flag) else {
            return Err(format!("{flag} can't be changed here"));
        };
        let v = v.as_str().unwrap_or("").trim();
        if !v.is_empty() && !kind.ok(v) {
            return Err(format!("{flag}: `{v}` isn't a valid value"));
        }
        let old = flags.iter().find(|(f, _)| f == flag).and_then(|(_, v)| v.clone());
        if old.as_deref() == Some(v) || (old.is_none() && v.is_empty()) {
            continue;
        }
        let (s, e) = (start, end.min(lines.len() - 1));
        let mut found = false;
        for l in lines.iter_mut().take(e + 1).skip(s) {
            let words: Vec<&str> = l.split_whitespace().collect();
            if let Some(i) = words.iter().position(|w| w == flag) {
                found = true;
                let has_val =
                    words.get(i + 1).is_some_and(|n| !n.starts_with("--") && *n != "\\" && !n.starts_with('>'));
                let mut out: Vec<String> = Vec::new();
                for (k, w) in words.iter().enumerate() {
                    if k == i {
                        if !v.is_empty() {
                            out.push(flag.clone());
                            out.push(v.to_string());
                        }
                    } else if k == i + 1 && has_val {
                        continue;
                    } else {
                        out.push(w.to_string());
                    }
                }
                let indent: String = l.chars().take_while(|c| c.is_whitespace()).collect();
                // a line left with only its `\` goes: an empty line would end the command
                *l = if out.iter().all(|w| w == "\\") { DROP.into() } else { format!("{indent}{}", out.join(" ")) };
                break;
            }
        }
        if !found && !v.is_empty() {
            // a new line just before the last one of the block (which sends the output to the log)
            lines.insert(e, format!("  {flag} {v} \\"));
        }
        done.push(if v.is_empty() { format!("{flag} removed") } else { format!("{flag} {v}") });
    }
    if done.is_empty() {
        return Ok("Nothing changed.".into());
    }
    let text = lines.into_iter().filter(|l| l != DROP).collect::<Vec<_>>().join("\n") + "\n";
    if exec_block(&text).is_none() {
        return Err("that would break the launcher; nothing was changed".into());
    }
    let backup = PathBuf::from(format!("{}.before-app", file.display()));
    if !backup.exists() {
        let _ = std::fs::write(&backup, &script);
    }
    // a new file: keep the launcher's mode (it must stay executable, or the start
    // script can't run it)
    let mode = std::fs::metadata(&file).map(|m| m.permissions()).ok();
    crate::util::write_atomic(&file, &text)?;
    if let Some(m) = mode {
        std::fs::set_permissions(&file, m).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(format!("Saved: {}. Restart the server to use it.", done.join(", ")))
}

/// Run the start or stop script and return what it printed.
/// Start or stop: the `[model_server.serve]` command for the chat model when there is
/// one, the `start` / `stop` scripts otherwise.
pub fn run(home: &Path, c: &crate::config::Config, what: &str) -> Result<String, String> {
    let cfg = &c.model_server;
    let chat = c.provider.chain().into_iter().next();
    let served = chat.filter(|r| cfg.serve.contains_key(&r.model));
    match (what, served) {
        ("start", Some(r)) if cfg.start.is_empty() => return switch_to(home, cfg, &r, false),
        ("stop", _) if cfg.stop.is_empty() && !cfg.serve.is_empty() => {
            let base = c.provider.chain().into_iter().next().map(|r| r.base_url).unwrap_or_default();
            return stop_served(home, cfg, &base).map(|t| if t.is_empty() { "Nothing was running.".into() } else { t });
        }
        _ => {}
    }
    run_script(cfg, what)
}

// ---- one command per model: [model_server.serve] ----

/// The model that serves `base`'s answers, if it answers at all: GET <base>/models.
fn served_ids(base: &str) -> Option<Vec<String>> {
    let v: Value = ureq::get(&format!("{}/models", base.trim_end_matches('/')))
        .timeout(Duration::from_secs(2))
        .call()
        .ok()?
        .into_json()
        .ok()?;
    Some(v["data"].as_array()?.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect())
}

fn answers(base: &str, model: &str) -> bool {
    served_ids(base).is_some_and(|ids| ids.iter().any(|i| i == model))
}

/// host:port of an http(s) address.
fn port_of(base: &str) -> Option<u16> {
    let rest = base.split("://").nth(1)?;
    let host = rest.split('/').next()?;
    match host.rsplit_once(':') {
        Some((_, p)) => p.parse().ok(),
        None => Some(if base.starts_with("https") { 443 } else { 80 }),
    }
}

/// Processes listening on this local port (lsof is on macOS and most Linux systems).
fn listeners(port: u16) -> Vec<String> {
    std::process::Command::new("lsof")
        .args(["-nP", "-t", &format!("-iTCP:{port}"), "-sTCP:LISTEN"])
        .env("PATH", search_path())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Ask nicely, then insist: `target` is a pid, or `-pid` for its process group.
fn terminate(targets: &[String], check: &[String]) {
    let send = |sig: &str| {
        let _ = std::process::Command::new("kill")
            .arg(sig)
            .arg("--")
            .args(targets)
            .stderr(std::process::Stdio::null())
            .status();
    };
    send("-TERM");
    for _ in 0..60 {
        if !check.iter().any(|p| alive(p)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    send("-KILL");
}

/// The servers pagurus starts run with a PATH that also has the usual install places,
/// since the background service often gets a bare one.
fn search_path() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut parts: Vec<String> = std::env::var("PATH").unwrap_or_default().split(':').map(str::to_string).collect();
    for p in [
        format!("{home}/.local/bin"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/usr/bin".into(),
        "/bin".into(),
        "/usr/sbin".into(),
        "/sbin".into(),
    ] {
        if !parts.contains(&p) {
            parts.push(p);
        }
    }
    parts.retain(|p| !p.is_empty());
    parts.join(":")
}

fn state_file(home: &Path) -> PathBuf {
    home.join("state").join("serve.json")
}

/// The script a serve entry runs, when it is one (its flags can then be edited here).
fn entry_script(cmd: &str) -> Option<String> {
    let first = cmd.split_whitespace().next()?;
    let p = path(first);
    (cmd.split_whitespace().count() == 1 && p.is_file()).then(|| first.to_string())
}

/// Where a served model's output goes: the script's own LOG=, else ~/.pagurus/logs.
fn serve_log(home: &Path, cfg: &ServerCfg, model: &str) -> PathBuf {
    cfg.serve
        .get(model)
        .and_then(|c| entry_script(c))
        .and_then(|s| log_path(&crate::util::read(&path(&s))))
        .unwrap_or_else(|| home.join("logs").join(format!("serve-{}.log", safe_name(model))))
}

fn safe_name(model: &str) -> String {
    model.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect()
}

/// Stop whatever serves `base`: the server pagurus started (its whole process group),
/// then anything still listening on that port. Returns what it did ("" = nothing ran).
pub fn stop_served(home: &Path, cfg: &ServerCfg, base: &str) -> Result<String, String> {
    let mut did = Vec::new();
    let st: Value = serde_json::from_str(&crate::util::read(&state_file(home))).unwrap_or(Value::Null);
    if let Some(pid) = st["pid"].as_u64().map(|p| p.to_string()).filter(|p| alive(p)) {
        terminate(&[format!("-{pid}")], std::slice::from_ref(&pid));
        did.push(format!("Stopped {}.", st["model"].as_str().unwrap_or("the model server")));
    }
    let _ = std::fs::remove_file(state_file(home));
    let Some(port) = port_of(base) else { return Ok(did.join(" ")) };
    let left = listeners(port);
    if !left.is_empty() {
        // started some other way (a terminal, a script): its stop script, or the listener itself
        if !cfg.stop.is_empty() {
            run_script(cfg, "stop")?;
        } else {
            terminate(&left, &left);
        }
        did.push(format!("Stopped the server on port {port}."));
    }
    for _ in 0..60 {
        if listeners(port).is_empty() {
            return Ok(did.join(" "));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(format!("port {port} is still in use; stop that server first"))
}

/// Serve `r` with its `[model_server.serve]` command: stop the one that runs now,
/// start this one, and (with `wait`) wait until it answers. No entry: nothing to do.
pub fn switch_to(home: &Path, cfg: &ServerCfg, r: &crate::config::Route, wait: bool) -> Result<String, String> {
    let Some(cmd) = cfg.serve.get(&r.model) else { return Ok(String::new()) };
    if answers(&r.base_url, &r.model) {
        return Ok(format!("{} is running.", r.model));
    }
    let stopped = stop_served(home, cfg, &r.base_url)?;
    let log = serve_log(home, cfg, &r.model);
    if let Some(dir) = log.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let out = std::fs::File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    use std::os::unix::process::CommandExt;
    let mut child = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("exec {cmd}"))
        .current_dir(crate::util::expand("~/"))
        .env("PATH", search_path())
        .stdin(std::process::Stdio::null())
        .stdout(out)
        .stderr(err)
        .process_group(0) // its own group: stopping it stops what it started too
        .spawn()
        .map_err(|e| format!("{cmd}: {e}"))?;
    let pid = child.id();
    let _ = std::fs::create_dir_all(home.join("state"));
    let _ = crate::util::write_atomic(
        &state_file(home),
        &json!({ "model": r.model, "pid": pid, "base_url": r.base_url, "log": log, "since": crate::util::now() })
            .to_string(),
    );
    let lead = if stopped.is_empty() { String::new() } else { format!("{stopped} ") };
    if !wait {
        std::thread::spawn(move || child.wait());
        return Ok(format!("{lead}Starting {} (log: {}).", r.model, log.display()));
    }
    let t0 = std::time::Instant::now();
    while t0.elapsed() < Duration::from_secs(600) {
        if let Ok(Some(status)) = child.try_wait() {
            let tail = crate::util::tail(&crate::util::read(&log), 600);
            return Err(format!("{} stopped while loading ({status}). Log {}:\n{tail}", r.model, log.display()));
        }
        if answers(&r.base_url, &r.model) {
            std::thread::spawn(move || child.wait());
            return Ok(format!("{lead}{} is running ({} s to load).", r.model, t0.elapsed().as_secs()));
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    std::thread::spawn(move || child.wait());
    Err(format!("{} didn't answer within 10 minutes; see {}", r.model, log.display()))
}

/// The started server's state, for the app: which model, still loading or not.
fn serving(home: &Path) -> Value {
    let st: Value = serde_json::from_str(&crate::util::read(&state_file(home))).unwrap_or(Value::Null);
    match st["pid"].as_u64() {
        Some(pid) if alive(&pid.to_string()) => st,
        _ => Value::Null,
    }
}

fn run_script(cfg: &ServerCfg, what: &str) -> Result<String, String> {
    let script = match what {
        "start" => &cfg.start,
        "stop" => &cfg.stop,
        _ => return Err("start or stop".into()),
    };
    if script.is_empty() {
        return Err(format!("no `{what}` script in [model_server]"));
    }
    let out = std::process::Command::new("/bin/zsh")
        .arg(path(script))
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("{script}: {e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let text = text.trim().chars().rev().take(1500).collect::<Vec<_>>().into_iter().rev().collect::<String>();
    if out.status.success() {
        Ok(text)
    } else {
        Err(if text.is_empty() { format!("{what} failed") } else { text })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAUNCHER: &str = "#!/bin/zsh\nset -e\nLOG=\"/tmp/x.log\"\nexec splash-m1 serve \\\n  --model m --model-dir \"/Volumes/Extreme Pro/m\" \\\n  --port 8080 --language-only \\\n  --max-memory 24G --max-context 64K \\\n  --idle-release 45m --thinking-token-budget 4096 \\\n  > \"$LOG\" 2>&1\n";

    #[test]
    fn reads_flags() {
        let (_, _, f) = exec_block(LAUNCHER).unwrap();
        assert!(f.contains(&("--model-dir".into(), Some("/Volumes/Extreme Pro/m".into()))));
        assert!(f.contains(&("--language-only".into(), None)));
        assert!(f.contains(&("--idle-release".into(), Some("45m".into()))));
        assert_eq!(log_path(LAUNCHER), Some(PathBuf::from("/tmp/x.log")));
    }

    #[test]
    fn values_are_checked() {
        let k = |f: &str| EDITABLE.iter().find(|e| e.0 == f).unwrap().3;
        assert!(k("--max-context").ok("64K") && k("--max-context").ok("65536"));
        assert!(
            !k("--max-context").ok("64K; rm -rf ~") && !k("--max-context").ok("64KK") && !k("--max-context").ok("K")
        );
        assert!(k("--idle-release").ok("off") && k("--idle-release").ok("45m") && !k("--idle-release").ok("$(id)"));
        assert!(k("--max-cache-disk").ok("16G") && !k("--max-cache-disk").ok("16 G"));
        assert!(k("--default-reasoning-effort").ok("low") && !k("--default-reasoning-effort").ok("lowest"));
    }

    #[test]
    fn saves_in_place() {
        let dir = std::env::temp_dir().join(format!("pagurus-srv-{}", crate::util::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("start.sh");
        std::fs::write(&f, LAUNCHER).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cfg = ServerCfg { launcher: f.display().to_string(), ..Default::default() };
        let mut ch = serde_json::Map::new();
        ch.insert("--idle-release".into(), json!("60m"));
        ch.insert("--max-cache-disk".into(), json!("16G"));
        save(&cfg, &ch).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o755, "still executable");
        }
        let s = std::fs::read_to_string(&f).unwrap();
        assert!(s.contains("--idle-release 60m --thinking-token-budget 4096 \\"), "{s}");
        assert!(s.contains("  --max-cache-disk 16G \\\n  > \"$LOG\""), "{s}");
        assert!(s.contains("\"/Volumes/Extreme Pro/m\""), "quotes kept: {s}");
        let mut sw = serde_json::Map::new();
        sw.insert("--language-only".into(), json!(true));
        save(&cfg, &sw).unwrap();
        let s = std::fs::read_to_string(&f).unwrap();
        assert!(!s.contains("--language-only") && s.contains("  --port 8080 \\\n"), "{s}");
        sw.insert("--language-only".into(), json!(false));
        save(&cfg, &sw).unwrap();
        let s = std::fs::read_to_string(&f).unwrap();
        assert!(s.contains("--language-only \\\n  > \"$LOG\""), "{s}");
        let mut bad = serde_json::Map::new();
        bad.insert("--max-context".into(), json!("64K; rm -rf ~"));
        assert!(save(&cfg, &bad).is_err());
        bad.clear();
        bad.insert("--model".into(), json!("evil"));
        assert!(save(&cfg, &bad).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn serve_entries() {
        assert_eq!(port_of("http://127.0.0.1:8080/v1"), Some(8080));
        assert_eq!(port_of("https://api.example.com/v1"), Some(443));
        assert_eq!(safe_name("org/model:q4"), "org_model_q4");
        let dir = std::env::temp_dir().join(format!("pagurus-serve-{}", crate::util::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("start.sh");
        std::fs::write(&f, "#!/bin/sh\nLOG=\"/tmp/own.log\"\nexec x serve --port 8080 > \"$LOG\"\n").unwrap();
        let script = f.display().to_string();
        assert_eq!(entry_script(&script), Some(script.clone()));
        assert_eq!(entry_script(&format!("{script} --extra")), None, "a command line, not a bare script");
        assert_eq!(entry_script("mtplx serve --model m"), None);
        let mut cfg = ServerCfg::default();
        cfg.serve.insert("a".into(), script);
        cfg.serve.insert("b/c".into(), "mtplx serve --model m".into());
        assert_eq!(serve_log(&dir, &cfg, "a"), PathBuf::from("/tmp/own.log"), "the script's own log");
        assert_eq!(serve_log(&dir, &cfg, "b/c"), dir.join("logs").join("serve-b_c.log"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn serves_a_model_and_stops_it() {
        // a tiny stand-in server: answers GET /v1/models with one id
        let dir = std::env::temp_dir().join(format!("pagurus-serve-run-{}", crate::util::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let py = format!(
            "import http.server,json\nclass H(http.server.BaseHTTPRequestHandler):\n def do_GET(s):\n  b=json.dumps({{'data':[{{'id':'tiny'}}]}}).encode();s.send_response(200);s.end_headers();s.wfile.write(b)\n def log_message(s,*a):pass\nhttp.server.HTTPServer(('127.0.0.1',{port}),H).serve_forever()\n"
        );
        std::fs::write(dir.join("srv.py"), py).unwrap();
        if std::process::Command::new("python3").arg("--version").output().is_err() {
            return; // no python here: nothing to serve with
        }
        let mut cfg = ServerCfg::default();
        cfg.serve.insert("tiny".into(), format!("python3 '{}'", dir.join("srv.py").display()));
        let r = crate::config::Route {
            model: "tiny".into(),
            base_url: format!("http://127.0.0.1:{port}/v1"),
            api_key_env: String::new(),
            api: String::new(),
        };
        let t = switch_to(&dir, &cfg, &r, true).unwrap();
        assert!(t.contains("tiny is running"), "{t}");
        assert!(serving(&dir)["model"] == "tiny");
        assert_eq!(switch_to(&dir, &cfg, &r, true).unwrap(), "tiny is running.", "already up: left alone");
        let t = stop_served(&dir, &cfg, &r.base_url).unwrap();
        assert!(t.contains("Stopped tiny"), "{t}");
        assert!(!answers(&r.base_url, "tiny") && serving(&dir).is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_an_mtplx_log() {
        let log = "{\"event\": \"mtplx_openai_generation\", \"finish_reason\": \"stop\", \"tok_s\": 30.0}\n\
                   {\"event\": \"mtplx_openai_generation\", \"finish_reason\": \"error\", \"tok_s\": 0.0}\n\
                   {\"event\": \"mtplx_openai_generation\", \"finish_reason\": \"length\", \"tok_s\": 20.0}\n";
        let s = stats(log);
        assert_eq!(s["answers"], 2);
        assert_eq!(s["tok_s"], 30.0);
    }

    #[test]
    fn reads_the_log() {
        let log = "13:46:41 Done · request 158 · input 17,120 · cached 16,832 · output 73 · TTFT 0.6s · 62.6 tok/s · 4.2 tok/cycle\n\
                   16:12:18 Done · request 161 · input 17,630 · cached 0 · output 15,200 · TTFT 82.8s · 41.8 tok/s · 2.4 tok/cycle\n";
        let s = stats(log);
        assert_eq!(s["answers"], 2);
        assert_eq!(s["slow_starts"], 1);
        assert_eq!(s["cache_hit"], 48.0);
    }
}
