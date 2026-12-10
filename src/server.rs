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
pub fn status(cfg: &ServerCfg) -> Value {
    if cfg.launcher.is_empty() {
        return json!({ "configured": false });
    }
    let script = crate::util::read(&path(&cfg.launcher));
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
    let up = !cfg.health.is_empty()
        && ureq::get(&cfg.health)
            .timeout(Duration::from_secs(2))
            .call()
            .ok()
            .and_then(|r| r.into_string().ok())
            .is_some_and(|b| b.contains("ok"));
    let log = log_path(&script);
    json!({
        "configured": true,
        "name": if cfg.name.is_empty() { "Model server" } else { cfg.name.as_str() },
        "up": up,
        "launcher": cfg.launcher,
        "log": log.as_ref().map(|p| p.display().to_string()),
        "settings": editable,
        "problem": problem(&path(&cfg.launcher)),
        "switches": switches,
        "other": other,
        "stats": log.map(|p| stats(&tail(&p, 400_000))).unwrap_or(Value::Null),
        "can_start": !cfg.start.is_empty(),
        "can_stop": !cfg.stop.is_empty(),
    })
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
pub fn run(cfg: &ServerCfg, what: &str) -> Result<String, String> {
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
    fn reads_the_log() {
        let log = "13:46:41 Done · request 158 · input 17,120 · cached 16,832 · output 73 · TTFT 0.6s · 62.6 tok/s · 4.2 tok/cycle\n\
                   16:12:18 Done · request 161 · input 17,630 · cached 0 · output 15,200 · TTFT 82.8s · 41.8 tok/s · 2.4 tok/cycle\n";
        let s = stats(log);
        assert_eq!(s["answers"], 2);
        assert_eq!(s["slow_starts"], 1);
        assert_eq!(s["cache_hit"], 48.0);
    }
}
