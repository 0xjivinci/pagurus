use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Config {
    pub provider: Provider,
    pub agent: AgentCfg,
    pub learning: Learning,
    pub tools: ToolsCfg,
    pub daemon: DaemonCfg,
    pub telegram: Option<TelegramCfg>,
    /// More chat channels (`[discord]`, `[slack]`, `[email]`), like Telegram.
    pub discord: Option<crate::channel::discord::DiscordCfg>,
    pub slack: Option<crate::channel::slack::SlackCfg>,
    pub email: Option<crate::channel::email::EmailCfg>,
    /// `[[mcp]]`: external MCP servers whose tools the agent may use.
    pub mcp: Vec<crate::mcp::Server>,
    /// web_search engine: DuckDuckGo with no account, or Brave / Tavily / SearXNG.
    pub search: crate::search::SearchCfg,
    pub voice: crate::voice::VoiceCfg,
    /// `[[host]]`: machines the shell tool may run commands on over ssh.
    #[serde(rename = "host")]
    pub hosts: Vec<crate::remote::Host>,
    /// `[sandbox]`: run commands in a throwaway docker container.
    pub sandbox: crate::remote::Sandbox,
    /// The task board's background worker (inside `pagurus daemon`).
    pub board: BoardCfg,
    /// Other pagurus agents this one works with (`pagurus peer …`).
    pub peer: PeerCfg,
    /// `[art]`: your wallets and weekly budget for art proposals (uge).
    #[cfg(feature = "art")]
    pub art: crate::art_taste::ArtCfg,
    /// `[model_server]`: the local model server the app shows, starts, stops and tunes.
    #[cfg(feature = "app")]
    pub model_server: crate::server::ServerCfg,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct BoardCfg {
    /// Board tasks the daemon runs at once (0 = no board).
    pub workers: u32,
    /// Runs per task before it counts as failed.
    pub max_attempts: u32,
    /// A running task whose worker hasn't checked in for this long is reclaimed.
    pub claim_timeout_minutes: u64,
}

impl Default for BoardCfg {
    fn default() -> Self {
        Self { workers: 1, max_attempts: 2, claim_timeout_minutes: 30 }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct PeerCfg {
    /// Where `pagurus daemon` accepts tasks from paired pagurus agents, e.g.
    /// "192.168.1.20:7717" or a Tailscale address. Empty = off.
    pub listen: String,
    /// How this pagurus introduces itself when pairing (default: hostname).
    pub name: String,
    /// How the others reach this pagurus (sent while pairing), e.g. "http://pi.local:7717".
    pub url: String,
    /// Peer tasks run at once here; more get "busy".
    pub max_tasks: u32,
    /// How long to wait for a peer's report.
    pub timeout_minutes: u64,
    /// Paired peers' names, read from peers.json when the config loads.
    #[serde(skip)]
    pub known: Vec<String>,
}

impl Default for PeerCfg {
    fn default() -> Self {
        Self {
            listen: String::new(),
            name: String::new(),
            url: String::new(),
            max_tasks: 1,
            timeout_minutes: 15,
            known: vec![],
        }
    }
}

/// Any OpenAI-compatible `/chat/completions` endpoint (OpenRouter, OpenAI,
/// Ollama/llama.cpp on another machine, …) or Anthropic's native Messages API.
#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Provider {
    pub base_url: String,
    pub model: String,
    /// Tried in order when the main model is rate-limited, down or missing.
    pub fallback_models: Vec<String>,
    /// Further fallbacks on other providers, tried after `fallback_models`:
    /// `[[provider.fallback]]` with `model` and optional `base_url` / `api_key_env`.
    pub fallback: Vec<Fallback>,
    /// More models you can switch to with /model (not used as fallbacks).
    #[serde(rename = "option")]
    pub options: Vec<Fallback>,
    /// Model for background work (reflection, summaries, heartbeat, tidy,
    /// curator). Unset = the chat model.
    pub background: Option<Fallback>,
    /// Model for delegated sub-agents (hard investigations). Unset = the chat model.
    pub delegate: Option<Fallback>,
    /// The /model choices in config-file order, so numbers stay put after a switch.
    #[serde(skip)]
    pub all: Vec<Route>,
    pub api_key_env: String,
    /// Wire format: "openai" (chat completions), "anthropic" (Messages API), or
    /// empty = auto (anthropic for api.anthropic.com, openai otherwise).
    pub api: String,
    pub max_tokens: u32,
    pub timeout_secs: u64,
    /// Total time for one model call across all fallbacks.
    pub call_budget_secs: u64,
    /// Sampling and thinking for the models on `[provider] base_url`'s server; a
    /// `[[provider.option]]` or fallback may override them. Models elsewhere (another
    /// provider) get only their own settings and the `/think` choice.
    #[serde(flatten)]
    pub knobs: Knobs,
    /// The server (host:port) the knobs above were tuned for. Empty = `base_url`'s server.
    /// Switching the main model to another provider in the app writes the old one here,
    /// so local sampling settings never follow the chat to the cloud.
    pub knobs_host: String,
}

/// Is this address the user's own machine or network (loopback, mDNS, a private LAN or
/// Tailscale range), not a provider? Conversations may fall back to these without asking.
pub fn is_private_url(base: &str) -> bool {
    let rest = base.split("://").nth(1).unwrap_or(base);
    let host = if let Some(v6) = rest.strip_prefix('[') {
        return v6.starts_with("::1]");
    } else {
        rest.split(['/', ':']).next().unwrap_or("")
    };
    if matches!(host, "localhost" | "0.0.0.0") || host.ends_with(".local") {
        return true;
    }
    let o: Vec<u8> = host.split('.').filter_map(|x| x.parse().ok()).collect();
    if o.len() != 4 || host.split('.').count() != 4 {
        return false;
    }
    o[0] == 127
        || o[0] == 10
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 100 && (64..=127).contains(&o[1]))
}

/// How a model writes: sampling and thinking. Unset fields are left to the server.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Knobs {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<u32>,
    pub min_p: Option<f64>,
    pub presence_penalty: Option<f64>,
    /// "low", "medium" or "high": how hard a reasoning model thinks, where the server supports it.
    pub reasoning_effort: Option<String>,
    /// "auto" (the server's default), "on" or "off". `/think` changes it for the running app or chat.
    pub thinking: Option<String>,
}

impl Knobs {
    /// These settings, with `base` filling the gaps.
    pub fn over(&self, base: &Knobs) -> Knobs {
        Knobs {
            temperature: self.temperature.or(base.temperature),
            top_p: self.top_p.or(base.top_p),
            top_k: self.top_k.or(base.top_k),
            min_p: self.min_p.or(base.min_p),
            presence_penalty: self.presence_penalty.or(base.presence_penalty),
            reasoning_effort: self.reasoning_effort.clone().or_else(|| base.reasoning_effort.clone()),
            thinking: self.thinking.clone().or_else(|| base.thinking.clone()),
        }
    }
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Fallback {
    pub model: String,
    /// Defaults to the main provider's.
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    /// Defaults to the main provider's when the endpoint is the same, else auto.
    pub api: Option<String>,
    /// This model's own sampling and thinking, over the provider's.
    #[serde(flatten)]
    pub knobs: Knobs,
}

/// One model on one endpoint, fully spelled out.
#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub model: String,
    pub base_url: String,
    pub api_key_env: String,
    /// "" (auto), "openai" or "anthropic".
    pub api: String,
}

impl Route {
    pub fn fallback(&self) -> Fallback {
        Fallback {
            model: self.model.clone(),
            base_url: Some(self.base_url.clone()),
            api_key_env: Some(self.api_key_env.clone()),
            api: Some(self.api.clone()),
            knobs: Knobs::default(),
        }
    }

    pub fn host(&self) -> &str {
        self.base_url.split("://").nth(1).unwrap_or(&self.base_url).split('/').next().unwrap_or("")
    }
}

impl Provider {
    fn spell(&self, f: &Fallback) -> Route {
        let base_url = f.base_url.clone().unwrap_or_else(|| self.base_url.clone());
        let api =
            f.api.clone().unwrap_or_else(|| if base_url == self.base_url { self.api.clone() } else { String::new() });
        // a key only goes to the server it's for: a model elsewhere without its own
        // api_key_env gets none (not the main provider's key)
        let api_key_env = f.api_key_env.clone().unwrap_or_else(|| {
            if base_url == self.base_url {
                self.api_key_env.clone()
            } else {
                String::new()
            }
        });
        Route { model: f.model.clone(), api_key_env, base_url, api }
    }

    pub fn main_route(&self) -> Route {
        Route {
            model: self.model.clone(),
            base_url: self.base_url.clone(),
            api_key_env: self.api_key_env.clone(),
            api: self.api.clone(),
        }
    }

    /// The model chain in order: main, then fallbacks.
    pub fn chain(&self) -> Vec<Route> {
        let mut v = vec![self.main_route()];
        v.extend(self.fallback_models.iter().map(|m| self.spell(&Fallback { model: m.clone(), ..Default::default() })));
        v.extend(self.fallback.iter().map(|f| self.spell(f)));
        v.retain(|r| !r.model.trim().is_empty());
        v
    }

    /// Everything /model can pick from: the chain plus options, no duplicates.
    pub fn choices(&self) -> Vec<Route> {
        if !self.all.is_empty() {
            return self.all.clone();
        }
        let mut v = self.chain();
        for o in &self.options {
            let r = self.spell(o);
            if !r.model.trim().is_empty() && !v.contains(&r) {
                v.push(r);
            }
        }
        v
    }

    /// This provider with `r` as the chat model. The rest of the chain stays as fallbacks
    /// only where it can't send the conversation to a provider nobody picked: models on
    /// `r`'s own server, and models on this machine or network. (Fallbacks written in
    /// config.toml for its main model are kept as written while that model is in use.)
    pub fn with_main(&self, r: &Route) -> Provider {
        if *r == self.main_route() {
            return self.clone();
        }
        let mut p = self.clone();
        let rest: Vec<Route> = self
            .chain()
            .into_iter()
            .filter(|x| x != r && (x.host() == r.host() || is_private_url(&x.base_url)))
            .collect();
        p.model = r.model.clone();
        p.base_url = r.base_url.clone();
        p.api_key_env = r.api_key_env.clone();
        p.api = r.api.clone();
        p.fallback_models = vec![];
        p.fallback = rest.iter().map(Route::fallback).collect();
        p
    }

    /// The sampling and thinking settings for `r`: its own entry's (an option, fallback,
    /// background or delegate model), over the provider's.
    pub fn knobs_for(&self, r: &Route) -> Knobs {
        let entries = self.fallback.iter().chain(&self.options).chain(&self.background).chain(&self.delegate);
        let all: Vec<&Fallback> = entries.collect();
        let own = all
            .iter()
            .find(|f| self.spell(f) == *r)
            .or_else(|| all.iter().find(|f| f.model == r.model && f.knobs != Knobs::default()));
        // settings tuned for one server's models don't follow the chat to another provider
        let base = if self.knobs_host.is_empty() || r.host() == self.knobs_host {
            self.knobs.clone()
        } else {
            Knobs { thinking: self.knobs.thinking.clone(), ..Knobs::default() }
        };
        match own {
            Some(f) => f.knobs.over(&base),
            None => base,
        }
    }

    pub fn background_route(&self) -> Option<Route> {
        self.background.as_ref().filter(|b| !b.model.trim().is_empty()).map(|b| self.spell(b))
    }

    pub fn delegate_route(&self) -> Option<Route> {
        self.delegate.as_ref().filter(|b| !b.model.trim().is_empty()).map(|b| self.spell(b))
    }
}

impl Config {
    /// The people and chats pagurus answers: never shown to a model (it doesn't need them,
    /// and a cloud model would otherwise learn them from config.toml or a log).
    pub fn private_ids(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        if let Some(t) = &self.telegram {
            v.extend(t.allowed_chat_ids.iter().map(|i| i.to_string()));
        }
        if let Some(d) = &self.discord {
            v.extend(d.allowed_user_ids.iter().chain(&d.channel_ids).map(|i| i.to_string()));
        }
        if let Some(s) = &self.slack {
            v.extend(s.allowed_user_ids.iter().cloned());
        }
        if let Some(e) = &self.email {
            v.extend(e.allowed_senders.iter().chain([&e.username, &e.address]).map(|a| a.trim().to_string()));
        }
        v.retain(|x| !x.is_empty());
        v
    }

    /// The config sub-agents use: the delegate model first, the chat chain as fallbacks.
    pub fn for_delegate(&self) -> Config {
        let mut c = self.clone();
        if let Some(r) = self.provider.delegate_route() {
            c.provider = self.provider.with_main(&r);
        }
        c
    }

    /// The config background work should use: the background model first, the
    /// chat chain as its fallbacks.
    pub fn background(&self) -> Config {
        let mut c = self.clone();
        if let Some(r) = self.provider.background_route() {
            c.provider = self.provider.with_main(&r);
        }
        c
    }
}

/// `/model` choices persist in `$PAGURUS_HOME/model`: "chat <base_url> <model>"
/// and "background <base_url> <model>" lines, applied over config.toml.
pub fn save_model(
    home: &Path,
    chat: Option<&Route>,
    background: Option<&Route>,
    delegate: Option<&Route>,
) -> Result<(), String> {
    let mut lines: Vec<String> = Vec::new();
    for (kind, r) in [("chat", chat), ("background", background), ("delegate", delegate)] {
        if let Some(r) = r {
            lines.push(format!("{kind} {} {} {}", r.base_url, env_word(&r.api_key_env), r.model));
        }
    }
    crate::util::write_atomic(&home.join("model"), &(lines.join("\n") + "\n"))
}

/// A key variable as one word in the `model` file ("-" = no key).
fn env_word(env: &str) -> &str {
    if env.trim().is_empty() {
        "-"
    } else {
        env
    }
}

/// `/think` choices persist in `$PAGURUS_HOME/thinking` (auto, on or off), applied over config.toml.
/// Set `key = value` in `[section]` of config.toml, keeping every comment and the
/// rest of the file as it is (the first change keeps a copy as config.toml.before-app).
/// `value` is TOML (a number, `true`, or a quoted string).
#[cfg_attr(not(feature = "app"), allow(dead_code))]
pub fn set_value(home: &Path, section: &str, key: &str, value: &str) -> Result<(), String> {
    let path = home.join("config.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let backup = home.join("config.toml.before-app");
    if !backup.exists() && !text.is_empty() {
        let _ = std::fs::write(&backup, &text);
    }
    let out = set_in_toml(&text, section, key, value);
    toml::from_str::<Config>(&out).map_err(|e| format!("that would break config.toml: {e}"))?;
    crate::util::write_atomic(&path, &out)
}

/// Take `[section]` (its keys, up to the next header) out of config.toml, keeping a copy
/// of the file as it was in config.toml.before-app (first change) and .bak-app (last).
#[cfg_attr(not(feature = "app"), allow(dead_code))]
pub fn remove_section(home: &Path, section: &str) -> Result<(), String> {
    let path = home.join("config.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let header = format!("[{section}]");
    let Some(start) = lines.iter().position(|l| l.split('#').next().unwrap_or("").trim() == header) else {
        return Ok(());
    };
    let mut end = lines[start + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .map(|i| start + 1 + i)
        .unwrap_or(lines.len());
    // comments just above the next section belong to it
    while end > start + 1 && (lines[end - 1].trim().is_empty() || lines[end - 1].trim_start().starts_with('#')) {
        end -= 1;
    }
    let mut out: Vec<&str> = lines[..start].to_vec();
    out.extend_from_slice(&lines[end..]);
    let out = out.join("\n") + "\n";
    toml::from_str::<Config>(&out).map_err(|e| format!("that would break config.toml: {e}"))?;
    let backup = home.join("config.toml.before-app");
    if !backup.exists() {
        let _ = std::fs::write(&backup, &text);
    }
    let _ = std::fs::write(home.join("config.toml.bak-app"), &text);
    crate::util::write_atomic(&path, &out)
}

#[cfg_attr(not(feature = "app"), allow(dead_code))]
fn set_in_toml(text: &str, section: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let header = format!("[{section}]");
    let start = lines.iter().position(|l| l.trim() == header);
    let Some(start) = start else {
        let mut out = text.trim_end().to_string();
        out.push_str(&format!("\n\n{header}\n{key} = {value}\n"));
        return out;
    };
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .map(|i| start + 1 + i)
        .unwrap_or(lines.len());
    for l in lines.iter_mut().take(end).skip(start + 1) {
        let t = l.trim_start();
        let is_key = t.strip_prefix(key).map(|r| r.trim_start().starts_with('=')).unwrap_or(false);
        if is_key {
            // keep a trailing comment, its `#` in the same column
            let lhs = format!("{key} = {value}");
            *l = match l.find(" #") {
                Some(col) => {
                    // grow for a long value, and come back (to the usual column) when it shrinks
                    let col = col.min((lhs.len() + 1).max(31)).max(lhs.len() + 1);
                    let comment = l[l.find(" #").unwrap_or(0)..].trim_start().to_string();
                    format!("{lhs:<col$} {comment}")
                }
                None => lhs,
            };
            return lines.join("\n") + "\n";
        }
    }
    lines.insert(start + 1, format!("{key} = {value}"));
    lines.join("\n") + "\n"
}

pub fn save_thinking(home: &Path, mode: &str) -> Result<(), String> {
    crate::util::write_atomic(&home.join("thinking"), &format!("{mode}\n"))
}

/// `/think [on | off | auto]`: switch the model's thinking now and for later sessions.
pub fn think_command(home: &Path, cfg: &Config, arg: &str) -> String {
    let now = crate::llm::thinking_override()
        .map(str::to_string)
        .or_else(|| cfg.provider.knobs.thinking.clone())
        .unwrap_or_else(|| "auto".into());
    let arg = arg.trim().to_lowercase();
    let mode = match arg.as_str() {
        "" | "status" => {
            return format!(
                "Thinking is {now}. /think on · /think off · /think auto (auto lets the model's server decide)."
            )
        }
        "on" | "yes" | "true" => "on",
        "off" | "no" | "false" | "none" => "off",
        "auto" | "default" => "auto",
        other => return format!("/think {other}? Use /think on, /think off or /think auto."),
    };
    crate::llm::set_thinking(Some(mode));
    let saved = match save_thinking(home, mode) {
        Ok(()) => String::new(),
        Err(e) => format!(" (not saved for next time: {e})"),
    };
    let what = match mode {
        "on" => "Thinking is on: the model reasons before it answers (slower, better at hard questions).",
        "off" => "Thinking is off: faster answers.",
        _ => "Thinking is auto: the model's server decides.",
    };
    format!("{what}{saved}")
}

pub fn saved_thinking(home: &Path) -> Option<String> {
    let t = std::fs::read_to_string(home.join("thinking")).ok()?;
    let t = t.trim();
    matches!(t, "auto" | "on" | "off").then(|| t.to_string())
}

fn apply_model_file(home: &Path, c: &mut Config) {
    let text = std::fs::read_to_string(home.join("model")).unwrap_or_default();
    for line in text.lines() {
        let mut w = line.split_whitespace();
        let (Some(kind), Some(base), Some(env), Some(model)) = (w.next(), w.next(), w.next(), w.next()) else {
            continue;
        };
        let env = if env == "-" { "" } else { env };
        // the configured choice carries the api mode, which the file doesn't record
        let Some(r) =
            c.provider.choices().into_iter().find(|r| r.model == model && r.base_url == base && r.api_key_env == env)
        else {
            continue; // removed from config.toml since: ignore
        };
        match kind {
            "chat" => c.provider = c.provider.with_main(&r),
            "background" => c.provider.background = Some(r.fallback()),
            "delegate" => c.provider.delegate = Some(r.fallback()),
            _ => {}
        }
    }
}

/// The approval settings changed in the app (Settings → Approvals) live in
/// `state/approvals.json` and win over `[tools]` in config.toml. `state/` is behind
/// the safety floor, so pagurus can't loosen its own approvals.
pub fn approvals_path(home: &Path) -> std::path::PathBuf {
    home.join("state").join("approvals.json")
}

fn apply_approvals(home: &Path, c: &mut Config) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&crate::util::read(&approvals_path(home))) else { return };
    if let Some(a) = v["autonomy"].as_str().filter(|a| matches!(*a, "ask" | "auto" | "full")) {
        c.tools.autonomy = a.to_string();
    }
    let list =
        |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(str::to_string).collect::<Vec<_>>());
    if let Some(l) = list("auto_allow") {
        c.tools.auto_allow = l;
    }
    if let Some(l) = list("shell_deny") {
        c.tools.shell_deny = l;
    }
}

/// Save the app's approval settings (see `approvals_path`).
pub fn save_approvals(home: &Path, autonomy: &str, auto_allow: &[String], shell_deny: &[String]) -> Result<(), String> {
    if !matches!(autonomy, "ask" | "auto" | "full") {
        return Err(format!("unknown approval mode `{autonomy}`"));
    }
    let clean = |l: &[String]| {
        let mut out: Vec<String> = Vec::new();
        for e in l.iter().map(|e| e.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|e| !e.is_empty()) {
            if !out.contains(&e) {
                out.push(e);
            }
        }
        out
    };
    let p = approvals_path(home);
    let _ = std::fs::create_dir_all(p.parent().unwrap_or(home));
    let v =
        serde_json::json!({ "autonomy": autonomy, "auto_allow": clean(auto_allow), "shell_deny": clean(shell_deny) });
    std::fs::write(&p, serde_json::to_string_pretty(&v).unwrap_or_default())
        .map_err(|e| format!("{}: {e}", p.display()))
}

/// `/model …`: list the choices, or switch the chat or background model.
/// Returns the text for the user and, on a switch, the reloaded config.
pub fn model_command(home: &Path, cfg: &Config, args: &str) -> Result<(String, Option<Config>), String> {
    let choices = cfg.provider.choices();
    let current = cfg.provider.chain().into_iter().next();
    let bg = cfg.provider.background_route();
    let sub = cfg.provider.delegate_route();
    let mut words = args.split_whitespace();
    let first = words.next().unwrap_or("");
    let (role, pick) = match first {
        "background" | "bg" => ("background", words.collect::<Vec<_>>().join(" ")),
        "delegate" | "sub" | "subagent" => ("delegate", words.collect::<Vec<_>>().join(" ")),
        _ => ("chat", args.trim().to_string()),
    };
    if pick.is_empty() {
        let mut s = String::from(
            "Models — /model <n>: chat · /model background <n>: reflection, summaries, heartbeat · /model delegate <n>: sub-agents\n",
        );
        // this computer first, then each cloud provider; numbers stay in config order
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        for (i, r) in choices.iter().enumerate() {
            let g = if is_private_url(&r.base_url) { "This computer / network".to_string() } else { r.host().to_string() };
            match groups.iter_mut().find(|(n, _)| *n == g) {
                Some((_, v)) => v.push(i),
                None => groups.push((g, vec![i])),
            }
        }
        groups.sort_by_key(|(n, _)| !n.starts_with("This computer"));
        for (name, idx) in &groups {
            s += &format!("{name}\n");
            for &i in idx {
                let r = &choices[i];
                let mut tags = Vec::new();
                if Some(r) == current.as_ref() {
                    tags.push("chat ✓");
                }
                if Some(r) == bg.as_ref() || (bg.is_none() && Some(r) == current.as_ref()) {
                    tags.push("background");
                }
                if Some(r) == sub.as_ref() || (sub.is_none() && Some(r) == current.as_ref()) {
                    tags.push("sub-agents");
                }
                let tags = if tags.is_empty() { String::new() } else { format!("  [{}]", tags.join(", ")) };
                s += &format!("  {}. {}{tags}\n", i + 1, r.model);
            }
        }
        s += "If the chat model fails, pagurus only tries models at the same provider or on this computer: \
              your conversation never moves to a provider you didn't pick (only a backup you added yourself does). \
              More choices: Settings › Models.";
        return Ok((s, None));
    }
    let chosen = match pick.parse::<usize>() {
        Ok(n) if n >= 1 && n <= choices.len() => choices[n - 1].clone(),
        Ok(_) => return Err(format!("pick 1–{}", choices.len())),
        Err(_) => {
            let hits: Vec<&Route> = choices.iter().filter(|r| r.model == pick || r.model.contains(&pick)).collect();
            match hits.as_slice() {
                [one] => (*one).clone(),
                [] => {
                    return Err(format!(
                        "no model matches `{pick}`; /model lists them (add more as [[provider.option]] in config.toml)"
                    ))
                }
                many => match many.iter().find(|r| r.model == pick) {
                    Some(exact) => (*exact).clone(),
                    None => return Err(format!("`{pick}` matches {} models; use the number", many.len())),
                },
            }
        }
    };
    let (mut chat, mut back, mut dele) = (current.clone(), bg.clone(), sub.clone());
    match role {
        "background" => back = Some(chosen.clone()),
        "delegate" => dele = Some(chosen.clone()),
        _ => {
            // one switch moves everything: background work and sub-agents follow the chat
            // model (so nothing keeps going to a model that isn't running, or to a provider
            // you just left); `/model background <n>` sets them apart again
            chat = Some(chosen.clone());
            back = None;
            dele = None;
        }
    }
    save_model(home, chat.as_ref(), back.as_ref(), dele.as_ref())?;
    let mut new = load(home)?;
    #[cfg(feature = "app")]
    let served = if role == "chat" { follow_server(home, &new, &chosen, true) } else { String::new() };
    #[cfg(not(feature = "app"))]
    let served = String::new();
    if !served.is_empty() {
        new = load(home)?;
    }
    let msg = match role {
        "background" => format!("Background work (reflection, summaries, heartbeat, tidying) now uses {} · {}.", chosen.model, chosen.host()),
        "delegate" => format!(
            "Sub-agents now use {} · {} (the chat chain is their fallback). I'll delegate harder investigations to them.",
            chosen.model,
            chosen.host()
        ),
        _ => format!(
            "Now chatting with {} · {}{}. Background work and sub-agents use it too.",
            chosen.model,
            chosen.host(),
            if is_private_url(&chosen.base_url) { " (this computer)" } else { "" }
        ),
    };
    let msg = if served.is_empty() { msg } else { format!("{msg}\n{served}") };
    Ok((msg, Some(new)))
}

/// After the chat model changed to `chosen`: if `[model_server.serve]` has a command for
/// it, serve it (stopping the one before) and move background work and sub-agents that
/// were on another served model over to it, since only one of them runs at a time.
/// Returns what happened ("" = not a served model).
#[cfg(feature = "app")]
pub fn follow_server(home: &Path, cfg: &Config, chosen: &Route, wait: bool) -> String {
    let serve = &cfg.model_server.serve;
    if !serve.contains_key(&chosen.model) {
        return String::new();
    }
    let elsewhere = |r: &Option<Route>| r.as_ref().is_some_and(|r| r != chosen && serve.contains_key(&r.model));
    let (bg, sub) = (cfg.provider.background_route(), cfg.provider.delegate_route());
    let mut moved = Vec::new();
    if elsewhere(&bg) || elsewhere(&sub) {
        // keep the file's chat line as it is; replace only the roles that move
        let file = home.join("model");
        let mut lines: Vec<String> = crate::util::read(&file)
            .lines()
            .filter(|l| {
                !(l.starts_with("background ") && elsewhere(&bg) || l.starts_with("delegate ") && elsewhere(&sub))
            })
            .map(String::from)
            .collect();
        for (kind, r) in [("background", &bg), ("delegate", &sub)] {
            if elsewhere(r) {
                lines.push(format!("{kind} {} {} {}", chosen.base_url, env_word(&chosen.api_key_env), chosen.model));
                moved.push(if kind == "background" { "background work" } else { "sub-agents" });
            }
        }
        let _ = crate::util::write_atomic(&file, &(lines.join("\n") + "\n"));
    }
    let mut out = match crate::server::switch_to(home, &cfg.model_server, chosen, wait) {
        Ok(t) => t,
        Err(e) => format!("Couldn't start {}: {e}", chosen.model),
    };
    if !moved.is_empty() {
        out += &format!(" {} moved to it too (one local model runs at a time).", moved.join(" and "));
    }
    out.trim().to_string()
}

impl Default for Provider {
    fn default() -> Self {
        Self {
            base_url: "https://openrouter.ai/api/v1".into(),
            model: String::new(),
            fallback_models: vec![],
            fallback: vec![],
            options: vec![],
            background: None,
            delegate: None,
            all: vec![],
            knobs_host: String::new(),
            api_key_env: "PAGURUS_API_KEY".into(),
            api: String::new(),
            max_tokens: 4096,
            timeout_secs: 120,
            call_budget_secs: 150,
            knobs: Knobs::default(),
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct AgentCfg {
    pub max_iterations: u32,
    /// Wall-clock limit for one message, all tool rounds included.
    pub turn_budget_secs: u64,
    /// Tool rounds a delegated sub-agent gets.
    pub delegate_iterations: u32,
    /// Sub-agents one `delegate` call runs at once.
    pub delegate_parallel: u32,
    pub max_history: usize,
    /// Fold messages that fall out of the window into a short running summary.
    pub summarize: bool,
    /// About how many characters of conversation the model sees (~4 chars per token).
    pub context_chars: usize,
}

impl Default for AgentCfg {
    fn default() -> Self {
        Self {
            max_iterations: 16,
            turn_budget_secs: 600,
            delegate_iterations: 8,
            delegate_parallel: 3,
            max_history: 24,
            summarize: true,
            context_chars: 24_000,
        }
    }
}

/// Learning. The agent learns on its own; the user governs the policy and
/// audits the results. Modes:
/// - `auto` (default): changes apply immediately, up to `auto_daily_limit`
///   per 24h; each one is shown in a digest and can be undone; locked files
///   and skills are never touched.
/// - `propose`: every change is queued for `pagurus learn approve`.
/// - `off`: no memory/skill tools, no review pass.
#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Learning {
    pub mode: String,
    pub memory_char_limit: usize,
    pub user_char_limit: usize,
    pub review_every_turns: u32,
    pub review_after_tool_calls: u32,
    /// In auto mode, also apply skills without asking.
    pub auto_skills: bool,
    /// Max self-applied changes per rolling 24h; extra ones queue as proposals. 0 = no cap.
    pub auto_daily_limit: u32,
    /// Daemon: reflect on a chat after it has been quiet this long. 0 = off.
    pub idle_review_minutes: u64,
    /// Daemon: tidy MEMORY.md/USER.md (at most daily) once either is this full. 0 = off.
    pub consolidate_at_percent: u32,
}

impl Default for Learning {
    fn default() -> Self {
        Self {
            mode: "auto".into(),
            memory_char_limit: 5000,
            user_char_limit: 3000,
            review_every_turns: 8,
            review_after_tool_calls: 12,
            auto_skills: true,
            auto_daily_limit: 30,
            idle_review_minutes: 20,
            consolidate_at_percent: 70,
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct ToolsCfg {
    /// `off` | `allowlist` | `ask` (allowlisted run freely; others need a y/N in the terminal)
    pub shell: String,
    pub shell_allow: Vec<String>,
    /// Commands blocked even when approved, on top of the built-in safety floor.
    pub shell_deny: Vec<String>,
    /// `ask` (approve everything not read-only) | `auto` (also run `auto_allow` commands without asking).
    pub autonomy: String,
    /// `auto` mode: commands that may run without asking even though they write (`cargo test`, `make`).
    pub auto_allow: Vec<String>,
    pub shell_timeout_secs: u64,
    pub read_roots: Vec<String>,
    pub write_roots: Vec<String>,
    /// `web_fetch`: read one URL as text.
    pub web: bool,
    /// The skills hub index (`pagurus skills search`, uge): an https URL, or "off".
    #[cfg(feature = "hub")]
    pub skills_hub: String,
    /// Browser automation (uge): "auto" (Lightpanda if installed, else Chromium/Chrome/Brave), "lightpanda", "chromium", a path, or "off".
    #[cfg(feature = "browser")]
    pub browser: String,
}

/// Read-only commands that run without asking (also joined with | and &&).
/// Two-word entries allow only that subcommand.
#[cfg_attr(windows, allow(dead_code))]
pub const SAFE_COMMANDS: &[&str] = &[
    "uptime",
    "df",
    "du",
    "free",
    "date",
    "uname",
    "whoami",
    "id",
    "groups",
    "hostname",
    "ps",
    "pgrep",
    "ls",
    "stat",
    "file",
    "which",
    "cat",
    "head",
    "tail",
    "grep",
    "wc",
    "sort",
    "cut",
    "tr",
    "echo",
    "vcgencmd",
    "lsusb",
    "lsblk",
    "ip",
    "ss",
    "ping",
    "journalctl",
    "systemctl status",
    "systemctl is-active",
    "systemctl is-enabled",
    "systemctl is-failed",
    "systemctl show",
    "systemctl list-units",
    "systemctl list-unit-files",
    "systemctl list-timers",
    "systemctl cat",
    "systemctl --user status",
    "systemctl --user is-active",
    "systemctl --user show",
    "systemctl --user list-units",
    "systemctl --user list-timers",
    "top -b",
];

/// Extra read-only commands on macOS (no `free`, `ip`, `ss` or systemd there).
#[cfg(target_os = "macos")]
pub const SAFE_COMMANDS_MACOS: &[&str] = &[
    "sw_vers",
    "vm_stat",
    "sysctl",
    "memory_pressure",
    "top -l",
    "diskutil list",
    "diskutil info",
    "pmset -g",
    "launchctl list",
    "system_profiler",
    "netstat",
    "ifconfig",
    "lsof -i",
    "log show",
];

/// On Windows the read-only commands are different ones.
#[cfg(windows)]
pub const SAFE_COMMANDS_WINDOWS: &[&str] = &[
    "whoami",
    "hostname",
    "ver",
    "systeminfo",
    "tasklist",
    "ipconfig",
    "netstat",
    "ping",
    "dir",
    "type",
    "findstr",
    "where",
    "echo",
    "date /t",
    "time /t",
    "wmic logicaldisk get",
    "sc query",
    "Get-Process",
];

impl Default for ToolsCfg {
    fn default() -> Self {
        Self {
            shell: "ask".into(),
            #[cfg(not(any(windows, target_os = "macos")))]
            shell_allow: SAFE_COMMANDS.iter().map(|s| s.to_string()).collect(),
            #[cfg(target_os = "macos")]
            shell_allow: SAFE_COMMANDS.iter().chain(SAFE_COMMANDS_MACOS).map(|s| s.to_string()).collect(),
            #[cfg(windows)]
            shell_allow: SAFE_COMMANDS_WINDOWS.iter().map(|s| s.to_string()).collect(),
            shell_deny: vec![],
            autonomy: "ask".into(),
            auto_allow: vec![],
            shell_timeout_secs: 30,
            read_roots: vec!["/".into()],
            web: true,
            #[cfg(feature = "hub")]
            skills_hub: crate::hub_index::HERMES_INDEX.into(),
            #[cfg(feature = "browser")]
            browser: "auto".into(),
            write_roots: vec![],
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct DaemonCfg {
    pub heartbeat_minutes: u64,
}

impl Default for DaemonCfg {
    fn default() -> Self {
        Self { heartbeat_minutes: 60 }
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct TelegramCfg {
    #[serde(default = "default_tg_env")]
    pub token_env: String,
    pub allowed_chat_ids: Vec<i64>,
    /// An answer in the app that took at least this long, finished while you were away
    /// from the window, also pings you here. 0 = never.
    #[serde(default = "default_done_ping")]
    #[cfg_attr(not(feature = "app"), allow(dead_code))]
    pub done_ping_minutes: u64,
}

fn default_tg_env() -> String {
    "PAGURUS_TELEGRAM_TOKEN".into()
}

fn default_done_ping() -> u64 {
    5
}

pub fn load(home: &Path) -> Result<Config, String> {
    let p = home.join("config.toml");
    let s =
        std::fs::read_to_string(&p).map_err(|_| format!("no config at {} — run `pagurus setup` first", p.display()))?;
    let mut c: Config = toml::from_str(&s).map_err(|e| format!("{}: {e}", p.display()))?;
    c.provider.all = c.provider.choices();
    crate::util::set_private_ids(c.private_ids());
    if c.provider.knobs_host.trim().is_empty() {
        c.provider.knobs_host = c.provider.main_route().host().to_string();
    }
    apply_model_file(home, &mut c);
    apply_approvals(home, &mut c);
    if let Some(t) = saved_thinking(home) {
        c.provider.knobs.thinking = Some(t);
    }
    for t in std::iter::once(&c.provider.knobs)
        .chain(c.provider.options.iter().chain(&c.provider.fallback).map(|f| &f.knobs))
        .filter_map(|k| k.thinking.as_deref())
    {
        if !matches!(t, "auto" | "on" | "off") {
            return Err(format!("provider thinking must be auto, on or off (got `{t}`)"));
        }
    }
    if !matches!(c.learning.mode.as_str(), "off" | "propose" | "auto") {
        return Err(format!("learning.mode must be off, propose or auto (got `{}`)", c.learning.mode));
    }
    if !matches!(c.tools.shell.as_str(), "off" | "allowlist" | "ask") {
        return Err(format!("tools.shell must be off, allowlist or ask (got `{}`)", c.tools.shell));
    }
    if !matches!(c.tools.autonomy.as_str(), "ask" | "auto" | "full") {
        return Err(format!(
            "tools.autonomy must be ask, auto or full (got `{}`); yolo is switched on for a while with /yolo",
            c.tools.autonomy
        ));
    }
    crate::mcp::check(&c.mcp)?;
    crate::remote::check(home, &c)?;
    c.peer.known = crate::peer::names(home);
    Ok(c)
}

pub const DEFAULT_TOML: &str = r#"# pagurus configuration

[provider]
# Any OpenAI-compatible endpoint. Examples:
#   OpenRouter     https://openrouter.ai/api/v1
#   OpenAI         https://api.openai.com/v1
#   Anthropic      https://api.anthropic.com/v1   (native Messages API, prompt caching; api_key_env = "ANTHROPIC_API_KEY")
#   Ollama on LAN  http://192.168.1.20:11434/v1   (leave the key env var unset)
base_url = "https://openrouter.ai/api/v1"
model = ""                     # REQUIRED: the model id your endpoint expects
fallback_models = []           # tried in order if the model is rate-limited or down
api_key_env = "PAGURUS_API_KEY" # env var with the key; also read from ~/.pagurus/env (never put the key here)
# api = "anthropic"   # wire format: auto (default: anthropic for api.anthropic.com) | openai | anthropic
max_tokens = 4096      # per answer; reasoning models (Qwen, Gemini, DeepSeek…) think first, so keep it roomy
timeout_secs = 120     # one request
call_budget_secs = 150 # waiting for an answer to start, across all fallbacks (a streamed answer may then run on while it keeps coming)
# thinking = "auto"    # auto (the server decides) | on | off — reasoning models only; /think switches it while you chat
# reasoning_effort = "medium"  # low | medium | high, where the server supports it
# Sampling, left to the server unless set (a [[provider.option]] may set its own):
# temperature = 0.7
# top_p = 0.8
# top_k = 20
# min_p = 0.0
# presence_penalty = 1.5
# Fallbacks on another provider, e.g. Google AI Studio (Gemini) after OpenRouter:
# [[provider.fallback]]
# base_url = "https://generativelanguage.googleapis.com/v1beta/openai"
# model = "gemini-3.5-flash-lite"
# api_key_env = "GEMINI_API_KEY"
#
# More models to switch to with /model (not fallbacks), and per-role models:
# [[provider.option]]
# model = "some/other-model"
# [provider.background]          # reflection, summaries, heartbeat, tidying
# model = "a-fast-cheap-model"
# [provider.delegate]            # sub-agents for hard investigations
# model = "a-stronger-model"

[agent]
max_iterations = 16   # tool rounds per message
turn_budget_secs = 600 # wall-clock limit per message
delegate_iterations = 8 # tool rounds for a delegated sub-agent
delegate_parallel = 3 # sub-agents one delegate call runs at once (1 on a Pi Zero)
max_history = 24      # messages kept in the context window
summarize = true      # older messages become a short summary instead of being dropped
context_chars = 24000 # about how much conversation the model sees (~6k tokens); old tool output is trimmed first

[learning]
# auto     : learns on its own; you audit with `pagurus learn` (digest, undo, lock)
# propose  : the agent only proposes; you approve each change with `pagurus learn`
# off      : never learns
mode = "auto"
auto_skills = true             # auto mode also writes skills (false = skills wait for approval)
auto_daily_limit = 30          # self-applied changes per 24h; the rest queue for you (0 = no cap)
memory_char_limit = 5000       # MEMORY.md budget (~1.3k tokens); when full, pagurus tidies it and retries
user_char_limit = 3000         # USER.md budget (~800 tokens)
review_every_turns = 8         # reflection pass every N user turns (0 = off)
review_after_tool_calls = 12   # ...or after N tool calls (0 = off)
idle_review_minutes = 20       # daemon: reflect when a chat goes quiet (0 = off)
consolidate_at_percent = 70    # daemon: tidy memory (max daily) once a file is this full (0 = off)

[tools]
shell = "ask"                  # off | allowlist | ask
# read-only commands that run without asking; leave this out to get pagurus's default list
# shell_allow = ["uptime", "df", "ps", "journalctl", "systemctl status", …]
# shell_deny = ["git push", "npm publish"]   # never run these, even when approved (on top of the safety floor)
autonomy = "ask"               # ask | auto: also run the auto_allow commands unasked | full: run everything above the floor unasked
# (the app's Settings → Approvals saves to state/approvals.json, which wins over these three settings)
# auto_allow = ["cargo build", "cargo test", "make", "npm test"]
# Never allowed, whoever approves: root (sudo), wiping folders, disk tools, piping downloads into a shell,
# uploading local files, and changing pagurus's own settings, keys or service. `/yolo 30m` lifts approvals
# (not the floor) for a while; every command is logged (`pagurus audit`).
shell_timeout_secs = 30
read_roots = ["/"]             # where read_file may read (files that look like secrets are always refused)
write_roots = []               # extra dirs write_file may write
web = true                     # web_search + web_fetch: find pages and read them as text
# skills_hub = "off"             # the skills index for `pagurus skills search` (default: the public Hermes index)
# browser = "auto"               # uge: Lightpanda if installed, else Chromium/Chrome/Brave; "lightpanda", "chromium", a path, or "off"

[search]                         # web_search engine
provider = "auto"                # auto: Brave or Tavily if their key is in the env file, else SearXNG if set, else DuckDuckGo (no account)
# searxng_url = "http://nas.local:8888"
results = 6

# [art]                        # uge build: your taste, wishlist and weekly art proposals
# wallets = ["tz1…", "0x…"]    # your public addresses (never a seed phrase or private key)
# weekly_budget_xtz = 100
# weekly_budget_eth = 0.1
# picks_per_week = 5
# dashboard = "127.0.0.1:7720" # the art dashboard, served by the daemon on this machine only ("off" to switch off)

[daemon]
heartbeat_minutes = 60         # 0 disables HEARTBEAT.md checks

[board]                          # task board (`pagurus board`, /board): the daemon works ready tasks in the background
workers = 1                      # tasks at once (0 = no board)
max_attempts = 2                 # runs per task before it fails
claim_timeout_minutes = 30       # a task whose worker went silent this long is run again

# Swarm: pagurus agents on other devices hand each other tasks (`pagurus peer pair` / `pagurus peer add`).
# Off unless listen is set; use a LAN or Tailscale address, never a public one.
# [peer]
# listen = "192.168.1.20:7717"   # where `pagurus daemon` accepts tasks from paired pagurus agents
# url = "http://192.168.1.20:7717"   # how the others reach this one
# name = "pi"                    # how this pagurus introduces itself (default: hostname)
# max_tasks = 1                  # peer tasks at once here
# timeout_minutes = 15           # how long to wait for a peer's report

# [telegram]
# token_env = "PAGURUS_TELEGRAM_TOKEN"
# allowed_chat_ids = [123456789]   # required: only these chats are answered
#                                  # (in a group, the sender's own id must be listed too)

# More chat channels, same commands and approvals. Secrets only via env var NAMES
# (put the values in ~/.pagurus/env). Each answers only its allowlist.
# [discord]                        # bot: Gateway WebSocket; enable MESSAGE CONTENT INTENT
# token_env = "PAGURUS_DISCORD_TOKEN"
# allowed_user_ids = [123456789012345678]   # DMs, and @mentions in servers
# channel_ids = []                 # server channels where no @mention is needed
#
# [slack]                          # Socket Mode app (no public URL needed)
# bot_token_env = "PAGURUS_SLACK_BOT_TOKEN"  # xoxb-…
# app_token_env = "PAGURUS_SLACK_APP_TOKEN"  # xapp-… (connections:write)
# allowed_user_ids = ["U012ABCDEF"]         # DMs, and @mentions in channels
#
# [email]                          # plain text; only mail from allowed_senders is read or answered
# imap_host = "imap.fastmail.com"  # TLS, port 993
# smtp_host = "smtp.fastmail.com"
# smtp_port = 465                  # 465 TLS · 587 STARTTLS
# username = "pagurus@example.org"
# password_env = "PAGURUS_EMAIL_PASSWORD"    # an app password
# allowed_senders = ["you@example.org"]
# poll_seconds = 30
# require_auth = true              # only mail your provider marks dmarc/dkim/spf pass for the sender

# MCP servers: their tools appear as mcp_<name>_<tool> (`pagurus mcp list` shows them).
# Each call asks you first (y/N, or /yes on Telegram) unless the tool is in read_only.
# [[mcp]]
# name = "fs"
# command = "npx"                     # stdio: a program and its args …
# args = ["-y", "@modelcontextprotocol/server-filesystem", "/home/pi/notes"]
# env = []                            # names of env vars to pass (values from the environment / ~/.pagurus/env)
# read_only = ["read_*", "list_*", "search_files", "get_file_info"]   # run without asking
# deny = ["move_file"]                # hide these tools (allow = [...] keeps only those)
# approve = "always"                  # always (except read_only) | writes (also trust the server's read-only hint) | never
# timeout_secs = 60
# enabled = true
#
# [[mcp]]
# name = "web"
# url = "https://example.com/mcp"     # … or a Streamable HTTP endpoint
# bearer_env = "EXAMPLE_MCP_TOKEN"    # env var holding the token (never the token itself)

# Voice notes on Telegram (off unless set). With a Gemini key, one line does both
# (needs ffmpeg for the spoken replies):
# [voice]
# provider = "gemini"                          # key from GEMINI_API_KEY (key_env = "…" to change)
# tts_voice = "Kore"                           # Gemini voices: Kore, Puck, Charon, Aoede, Fenrir…
#
# … or any OpenAI-compatible audio endpoint:
# [voice]
# stt_url = "https://api.groq.com/openai/v1"   # speech-to-text: <stt_url>/audio/transcriptions
# stt_model = "whisper-large-v3-turbo"
# stt_key_env = "GROQ_API_KEY"                 # env var with the key (empty for a local server)
# tts_url = "https://api.openai.com/v1"        # optional spoken replies: <tts_url>/audio/speech
# tts_model = "tts-1"
# tts_voice = "alloy"
# tts_key_env = "OPENAI_API_KEY"
# speak = "voice"                              # voice: answer voice notes by voice · always · off
"#;

#[cfg(test)]
mod tests {
    #[test]
    fn model_switch_reorders_the_chain_and_persists() {
        let home = std::env::temp_dir().join(format!("pagurus-model-{}", crate::util::new_id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.toml"),
            "[provider]\nbase_url = \"https://g/v1\"\nmodel = \"lite\"\napi_key_env = \"G\"\n\
             [[provider.fallback]]\nbase_url = \"https://or/v1\"\nmodel = \"free\"\napi_key_env = \"OR\"\n\
             [[provider.option]]\nmodel = \"flash\"\n",
        )
        .unwrap();
        let c = super::load(&home).unwrap();
        let names = |p: &super::Provider| p.chain().iter().map(|r| r.model.clone()).collect::<Vec<_>>();
        assert_eq!(names(&c.provider), vec!["lite", "free"], "options are not fallbacks");
        let choices = c.provider.choices();
        assert_eq!(choices.len(), 3);
        assert_eq!(choices[2].base_url, "https://g/v1", "an option inherits the main endpoint");
        super::save_model(&home, Some(&choices[2]), Some(&choices[0]), Some(&choices[1])).unwrap();
        let c = super::load(&home).unwrap();
        assert_eq!(names(&c.provider), vec!["flash", "lite"], "a backup at another provider isn't followed after a switch");
        assert_eq!(c.provider.choices()[2].model, "flash", "numbering stays in config order");
        assert_eq!(c.provider.background_route().unwrap().model, "lite");
        assert_eq!(names(&c.background().provider)[0], "lite");
        assert_eq!(names(&c.for_delegate().provider), vec!["free"], "sub-agents never fall back to another provider");
    }

    #[test]
    fn conversations_never_fall_back_to_a_provider_nobody_picked() {
        let home = std::env::temp_dir().join(format!("pagurus-private-{}", crate::util::new_id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.toml"),
            "[provider]\nbase_url = \"http://127.0.0.1:8080/v1\"\nmodel = \"local\"\ntop_k = 20\ntemperature = 0.7\n\
             [[provider.option]]\nmodel = \"other-local\"\n\
             [[provider.option]]\nmodel = \"lan\"\nbase_url = \"http://192.168.1.20:11434/v1\"\n\
             [[provider.option]]\nmodel = \"gem\"\nbase_url = \"https://generativelanguage.googleapis.com/v1beta/openai\"\napi_key_env = \"G\"\n\
             [[provider.option]]\nmodel = \"or\"\nbase_url = \"https://openrouter.ai/api/v1\"\napi_key_env = \"OR\"\n",
        )
        .unwrap();
        let c = super::load(&home).unwrap();
        let names = |p: &super::Provider| p.chain().iter().map(|r| r.model.clone()).collect::<Vec<_>>();
        // chat on gemini: it may fall back to this computer, never to OpenRouter
        let (_, c2) = super::model_command(&home, &c, "gem").unwrap();
        let c2 = c2.unwrap();
        assert_eq!(names(&c2.provider), vec!["gem", "local"]);
        // background work and sub-agents came along, and their fallbacks are just as private
        assert_eq!(names(&c2.background().provider)[0], "gem");
        assert_eq!(names(&c2.for_delegate().provider)[0], "gem");
        // set background work apart on a local model: it never reaches gemini through fallbacks
        let (_, c3) = super::model_command(&home, &c2, "background other-local").unwrap();
        let c3 = c3.unwrap();
        assert!(!names(&c3.background().provider).contains(&"gem".to_string()));
        assert!(!names(&c3.background().provider).contains(&"or".to_string()));
        // back to a local model: nothing in the cloud at all
        let (_, c4) = super::model_command(&home, &c3, "lan").unwrap();
        let c4 = c4.unwrap();
        for r in c4.provider.chain() {
            assert!(super::is_private_url(&r.base_url), "{} is not private", r.base_url);
        }
        assert_eq!(names(&c4.background().provider)[0], "lan", "background follows the chat again");
        // the local sampling settings stay with the local server
        let gem = c.provider.choices().into_iter().find(|r| r.model == "gem").unwrap();
        let k = c2.provider.knobs_for(&gem);
        assert_eq!((k.top_k, k.temperature), (None, None));
        let local = c.provider.choices().into_iter().find(|r| r.model == "other-local").unwrap();
        assert_eq!(c2.provider.knobs_for(&local).top_k, Some(20));
    }

    #[test]
    fn a_key_never_goes_to_another_server() {
        let c: super::Config = toml::from_str(
            "[provider]\nbase_url = \"https://g/v1\"\nmodel = \"gem\"\napi_key_env = \"G\"\n\
             [[provider.option]]\nmodel = \"local\"\nbase_url = \"http://127.0.0.1:8080/v1\"\n\
             [[provider.option]]\nmodel = \"gem2\"\n",
        )
        .unwrap();
        let ch = c.provider.choices();
        assert_eq!(ch[1].api_key_env, "", "the local server doesn't get the Gemini key");
        assert_eq!(ch[2].api_key_env, "G", "the same server keeps it");
    }

    #[test]
    fn private_addresses() {
        for a in ["http://127.0.0.1:8080/v1", "http://localhost:11434/v1", "http://[::1]:8080/v1", "http://pi.local:1234/v1",
                  "http://192.168.2.11:8080/v1", "http://10.0.0.5/v1", "http://172.20.1.1/v1", "http://100.101.1.2:7717"] {
            assert!(super::is_private_url(a), "{a}");
        }
        for a in ["https://api.openai.com/v1", "https://generativelanguage.googleapis.com/v1beta/openai", "http://8.8.8.8/v1",
                  "http://172.32.0.1/v1", "http://192.168.evil.com/v1", "https://127.0.0.1.nip.io/v1"] {
            assert!(!super::is_private_url(a), "{a}");
        }
    }

    #[test]
    fn api_mode_follows_its_route() {
        let home = std::env::temp_dir().join(format!("pagurus-api-{}", crate::util::new_id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.toml"),
            "[provider]\nbase_url = \"https://or/v1\"\nmodel = \"a\"\napi = \"openai\"\nfallback_models = [\"b\"]\n\
             [[provider.fallback]]\nbase_url = \"https://proxy/v1\"\nmodel = \"claude\"\napi = \"anthropic\"\n\
             [[provider.fallback]]\nbase_url = \"https://g/v1\"\nmodel = \"g\"\n",
        )
        .unwrap();
        let c = super::load(&home).unwrap();
        let apis: Vec<String> = c.provider.chain().iter().map(|r| r.api.clone()).collect();
        assert_eq!(apis, vec!["openai", "openai", "anthropic", ""], "same endpoint inherits, another one is auto");
        let claude = c.provider.choices()[2].clone();
        super::save_model(&home, Some(&claude), None, None).unwrap();
        let c = super::load(&home).unwrap();
        assert_eq!(c.provider.chain()[0].api, "anthropic", "a /model switch keeps the api mode");
        assert_eq!(c.provider.chain().len(), 1, "no fallback to the other providers");
    }

    #[test]
    fn cross_provider_fallback_parses() {
        let c: super::Config = toml::from_str(
            "[provider]\nmodel = \"a\"\n[[provider.fallback]]\nmodel = \"g\"\nbase_url = \"https://x/v1\"\napi_key_env = \"GEMINI_API_KEY\"\n",
        )
        .unwrap();
        assert_eq!(c.provider.fallback.len(), 1);
        assert_eq!(c.provider.fallback[0].api_key_env.as_deref(), Some("GEMINI_API_KEY"));
    }

    #[test]
    fn sampling_and_thinking_parse_per_model() {
        let c: super::Config = toml::from_str(
            "[provider]\nmodel = \"qwen4\"\nbase_url = \"http://127.0.0.1:8080/v1\"\ntemperature = 0.7\ntop_k = 20\n\
             thinking = \"off\"\nreasoning_effort = \"medium\"\n\
             [[provider.option]]\nmodel = \"big\"\nbase_url = \"http://localhost:1234/v1\"\nthinking = \"on\"\ntemperature = 1.0\n",
        )
        .unwrap();
        let p = &c.provider;
        assert_eq!(p.knobs.top_k, Some(20));
        let main = p.knobs_for(&p.main_route());
        assert_eq!((main.thinking.as_deref(), main.temperature), (Some("off"), Some(0.7)));
        let big = p.knobs_for(&p.choices()[1]);
        assert_eq!((big.thinking.as_deref(), big.temperature, big.top_k), (Some("on"), Some(1.0), Some(20)));
        // after /model big, it keeps its own settings
        let switched = p.with_main(&p.choices()[1]);
        assert_eq!(switched.knobs_for(&switched.main_route()).thinking.as_deref(), Some("on"));
    }

    #[test]
    fn set_value_keeps_comments() {
        let t = "[a]\nx = 1\n[learning]\nmode = \"auto\"\nauto_daily_limit = 12          # per day\n";
        let o = super::set_in_toml(t, "learning", "auto_daily_limit", "30");
        assert!(o.contains("auto_daily_limit = 30          # per day"), "{o}");
        let o = super::set_in_toml(t, "learning", "user_char_limit", "3000");
        assert!(o.contains("[learning]\nuser_char_limit = 3000\nmode"), "{o}");
        let o = super::set_in_toml(t, "app", "k", "1");
        assert!(o.ends_with("[app]\nk = 1\n"), "{o}");
        assert!(o.contains("x = 1"));
    }

    #[test]
    fn default_toml_parses() {
        let c: super::Config = toml::from_str(super::DEFAULT_TOML).unwrap();
        assert_eq!(c.learning.mode, "auto");
        assert_eq!(c.learning.auto_daily_limit, 30);
        assert_eq!(c.learning.memory_char_limit, 5000);
        assert!(c.telegram.is_none());
    }
}
