//! Channels from the app (feature `app`): connect Telegram, Discord, Slack and email
//! without editing config.toml, test a connection, and restart the background service
//! so the daemon picks the change up.
//!
//! Tokens and passwords go to $PAGURUS_HOME/env (mode 600); config.toml only names the
//! variable. Nothing here is ever shown to the model, and secrets are never sent back
//! to the page: it only learns whether one is set.

use crate::config::{self, Config};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const TG_ENV: &str = "PAGURUS_TELEGRAM_TOKEN";
const DC_ENV: &str = "PAGURUS_DISCORD_TOKEN";
const SL_BOT_ENV: &str = "PAGURUS_SLACK_BOT_TOKEN";
const SL_APP_ENV: &str = "PAGURUS_SLACK_APP_TOKEN";
const EM_ENV: &str = "PAGURUS_EMAIL_PASSWORD";

fn has(env: &str) -> bool {
    std::env::var(env).is_ok_and(|v| !v.trim().is_empty())
}

fn secret(env: &str) -> Result<String, String> {
    std::env::var(env).ok().filter(|v| !v.trim().is_empty()).ok_or_else(|| "save the token first".to_string())
}

fn join<T: ToString>(v: &[T]) -> String {
    v.iter().map(T::to_string).collect::<Vec<_>>().join(", ")
}

/// Every channel: connected or not, whether its secret is set, its settings (no secrets),
/// the last problem the daemon logged for it, and the background service's state.
pub fn overview(home: &Path, cfg: &Config) -> Value {
    let log = recent_log(home);
    let problem = |words: &[&str]| -> String {
        log.iter()
            .rev()
            .find(|l| words.iter().any(|w| l.contains(w)) && (l.contains("fail") || l.contains("error") || l.contains("refus")))
            .map(|l| crate::util::one_line(l.trim_start_matches("pagurus: "), 200))
            .unwrap_or_default()
    };
    let tg = cfg.telegram.as_ref();
    let dc = cfg.discord.as_ref();
    let sl = cfg.slack.as_ref();
    let em = cfg.email.as_ref();
    let (installed, running) = crate::setup::service_state();
    json!({
        "service": { "installed": installed, "running": running },
        "channels": [
            {
                "id": "telegram", "name": "Telegram", "on": tg.is_some(),
                "secret_set": has(tg.map(|c| c.token_env.as_str()).unwrap_or(TG_ENV)),
                "allowed": tg.map(|c| join(&c.allowed_chat_ids)).unwrap_or_default(),
                "problem": if tg.is_some() { problem(&["tg ", "telegram"]) } else { String::new() },
            },
            {
                "id": "discord", "name": "Discord", "on": dc.is_some(),
                "secret_set": has(dc.map(|c| c.token_env.as_str()).unwrap_or(DC_ENV)),
                "allowed": dc.map(|c| join(&c.allowed_user_ids)).unwrap_or_default(),
                "channels": dc.map(|c| join(&c.channel_ids)).unwrap_or_default(),
                "problem": if dc.is_some() { problem(&["discord"]) } else { String::new() },
            },
            {
                "id": "slack", "name": "Slack", "on": sl.is_some(),
                "secret_set": has(sl.map(|c| c.bot_token_env.as_str()).unwrap_or(SL_BOT_ENV)),
                "secret2_set": has(sl.map(|c| c.app_token_env.as_str()).unwrap_or(SL_APP_ENV)),
                "allowed": sl.map(|c| c.allowed_user_ids.join(", ")).unwrap_or_default(),
                "problem": if sl.is_some() { problem(&["slack"]) } else { String::new() },
            },
            {
                "id": "email", "name": "Email", "on": em.is_some(),
                "secret_set": has(em.map(|c| c.password_env.as_str()).filter(|e| !e.is_empty()).unwrap_or(EM_ENV)),
                "allowed": em.map(|c| c.allowed_senders.join(", ")).unwrap_or_default(),
                "imap_host": em.map(|c| c.imap_host.clone()).unwrap_or_default(),
                "smtp_host": em.map(|c| c.smtp_host.clone()).unwrap_or_default(),
                "smtp_port": em.map(|c| c.smtp_port).unwrap_or(465),
                "username": em.map(|c| c.username.clone()).unwrap_or_default(),
                "problem": if em.is_some() { problem(&["email", "imap", "smtp"]) } else { String::new() },
            },
        ]
    })
}

/// The daemon's log since it last started (the last few hundred lines).
fn recent_log(home: &Path) -> Vec<String> {
    let text = crate::util::read(&home.join("daemon.log"));
    let lines: Vec<&str> = text.lines().collect();
    let tail = &lines[lines.len().saturating_sub(400)..];
    let start = tail.iter().rposition(|l| l.starts_with("pagurus daemon ·")).unwrap_or(0);
    tail[start..].iter().map(|l| l.to_string()).collect()
}

/// Save a secret from the page (if one came) into env and this process.
fn save_secret(home: &Path, env: &str, v: &Value) -> Result<(), String> {
    let Some(k) = v.as_str().map(str::trim).filter(|k| !k.is_empty()) else { return Ok(()) };
    if k.len() > 500 || k.contains(['\n', '\r', '\0']) {
        return Err("that doesn't look like a token".into());
    }
    crate::util::set_env_value(home, env, k)?;
    std::env::set_var(env, k);
    Ok(())
}

/// "1, 2 3" → [1, 2, 3]; anything that isn't a number is refused.
fn ids<T: std::str::FromStr + ToString>(s: &str, what: &str) -> Result<Vec<T>, String> {
    s.split([',', ' ', '\n'])
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(|x| x.parse::<T>().map_err(|_| format!("`{x}` isn't a {what}")))
        .collect()
}

fn toml_list<T: ToString>(v: &[T], quoted: bool) -> String {
    let items: Vec<String> = v
        .iter()
        .map(|x| if quoted { serde_json::to_string(&x.to_string()).unwrap_or_default() } else { x.to_string() })
        .collect();
    format!("[{}]", items.join(", "))
}

fn words(s: &str) -> Vec<String> {
    s.split([',', ' ', '\n']).map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect()
}

/// Connect (or update) one channel from the page's fields.
pub fn save(home: &Path, body: &Value) -> Result<String, String> {
    let s = |k: &str| body[k].as_str().unwrap_or("").trim().to_string();
    let q = |v: &str| serde_json::to_string(v).unwrap_or_default();
    match body["id"].as_str().unwrap_or("") {
        "telegram" => {
            let allowed: Vec<i64> = ids(&s("allowed"), "chat id")?;
            if allowed.is_empty() || allowed.contains(&0) {
                return Err("add your chat id: pagurus only answers the chats listed".into());
            }
            save_secret(home, TG_ENV, &body["secret"])?;
            if !has(TG_ENV) {
                return Err("paste the bot token from @BotFather".into());
            }
            config::set_value(home, "telegram", "token_env", &q(TG_ENV))?;
            config::set_value(home, "telegram", "allowed_chat_ids", &toml_list(&allowed, false))?;
        }
        "discord" => {
            let allowed: Vec<u64> = ids(&s("allowed"), "Discord user id")?;
            let chans: Vec<u64> = ids(&s("channels"), "channel id")?;
            if allowed.is_empty() {
                return Err("add your Discord user id: pagurus only answers the people listed".into());
            }
            save_secret(home, DC_ENV, &body["secret"])?;
            if !has(DC_ENV) {
                return Err("paste the bot token".into());
            }
            config::set_value(home, "discord", "token_env", &q(DC_ENV))?;
            config::set_value(home, "discord", "allowed_user_ids", &toml_list(&allowed, false))?;
            config::set_value(home, "discord", "channel_ids", &toml_list(&chans, false))?;
        }
        "slack" => {
            let allowed = words(&s("allowed"));
            if allowed.is_empty() || allowed.iter().any(|u| !u.starts_with('U') && !u.starts_with('W')) {
                return Err("add your Slack member id (it starts with U)".into());
            }
            if body["secret"].as_str().is_some_and(|t| !t.trim().is_empty() && !t.trim().starts_with("xoxb-")) {
                return Err("the bot token starts with xoxb-".into());
            }
            if body["secret2"].as_str().is_some_and(|t| !t.trim().is_empty() && !t.trim().starts_with("xapp-")) {
                return Err("the app-level token starts with xapp-".into());
            }
            save_secret(home, SL_BOT_ENV, &body["secret"])?;
            save_secret(home, SL_APP_ENV, &body["secret2"])?;
            if !has(SL_BOT_ENV) || !has(SL_APP_ENV) {
                return Err("Slack needs both tokens: the bot token (xoxb-) and the app-level token (xapp-)".into());
            }
            config::set_value(home, "slack", "bot_token_env", &q(SL_BOT_ENV))?;
            config::set_value(home, "slack", "app_token_env", &q(SL_APP_ENV))?;
            config::set_value(home, "slack", "allowed_user_ids", &toml_list(&allowed, true))?;
        }
        "email" => {
            let allowed = words(&s("allowed"));
            if allowed.is_empty() || allowed.iter().any(|a| !a.contains('@')) {
                return Err("add the address(es) pagurus may read and answer".into());
            }
            let (imap, smtp, user) = (s("imap_host"), s("smtp_host"), s("username"));
            if imap.is_empty() || smtp.is_empty() || user.is_empty() {
                return Err("email needs the IMAP server, the SMTP server and the username".into());
            }
            let port = body["smtp_port"].as_u64().or_else(|| s("smtp_port").parse().ok()).unwrap_or(465);
            save_secret(home, EM_ENV, &body["secret"])?;
            if !has(EM_ENV) {
                return Err("paste the (app) password".into());
            }
            config::set_value(home, "email", "imap_host", &q(&imap))?;
            config::set_value(home, "email", "smtp_host", &q(&smtp))?;
            config::set_value(home, "email", "smtp_port", &port.to_string())?;
            config::set_value(home, "email", "username", &q(&user))?;
            config::set_value(home, "email", "password_env", &q(EM_ENV))?;
            config::set_value(home, "email", "allowed_senders", &toml_list(&allowed, true))?;
        }
        other => return Err(format!("unknown channel `{other}`")),
    }
    config::load(home).map(|_| "Saved. Restart the background service to connect.".to_string())
}

/// Disconnect a channel: its section leaves config.toml and its secret leaves env.
pub fn remove(home: &Path, id: &str) -> Result<String, String> {
    let envs: &[&str] = match id {
        "telegram" => &[TG_ENV],
        "discord" => &[DC_ENV],
        "slack" => &[SL_BOT_ENV, SL_APP_ENV],
        "email" => &[EM_ENV],
        other => return Err(format!("unknown channel `{other}`")),
    };
    config::remove_section(home, id)?;
    for e in envs {
        crate::util::remove_env_value(home, e)?;
        std::env::remove_var(e);
    }
    Ok("Disconnected, and its token deleted. Restart the background service to stop it.".into())
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).build()
}

/// Is the token (and login) right? Asks the service who the bot is; sends nothing to anyone.
pub fn test(cfg: &Config, id: &str) -> Result<String, String> {
    let get = |r: ureq::Request| -> Result<Value, String> {
        r.call()
            .map_err(|e| match e {
                ureq::Error::Status(401 | 403, _) => "the token was refused".to_string(),
                ureq::Error::Status(c, _) => format!("the server answered {c}"),
                ureq::Error::Transport(_) => "couldn't reach it (offline?)".to_string(),
            })?
            .into_json::<Value>()
            .map_err(|_| "unreadable answer".to_string())
    };
    match id {
        "telegram" => {
            let env = cfg.telegram.as_ref().map(|c| c.token_env.clone()).unwrap_or(TG_ENV.into());
            let v = get(agent().get(&format!("https://api.telegram.org/bot{}/getMe", secret(&env)?)))?;
            match v["result"]["username"].as_str() {
                Some(u) => Ok(format!("Connected to @{u}.")),
                None => Err("Telegram didn't recognise the token".into()),
            }
        }
        "discord" => {
            let env = cfg.discord.as_ref().map(|c| c.token_env.clone()).unwrap_or(DC_ENV.into());
            let v = get(
                agent().get("https://discord.com/api/v10/users/@me").set("Authorization", &format!("Bot {}", secret(&env)?)),
            )?;
            Ok(format!("Connected to {}.", v["username"].as_str().unwrap_or("the bot")))
        }
        "slack" => {
            let (b, a) = cfg
                .slack
                .as_ref()
                .map(|c| (c.bot_token_env.clone(), c.app_token_env.clone()))
                .unwrap_or((SL_BOT_ENV.into(), SL_APP_ENV.into()));
            let v = get(agent().post("https://slack.com/api/auth.test").set("Authorization", &format!("Bearer {}", secret(&b)?)))?;
            if v["ok"] != true {
                return Err(format!("bot token: {}", v["error"].as_str().unwrap_or("refused")));
            }
            // the app-level token: asking for a Socket Mode address proves it (nothing connects)
            let w = get(
                agent()
                    .post("https://slack.com/api/apps.connections.open")
                    .set("Authorization", &format!("Bearer {}", secret(&a)?)),
            )?;
            if w["ok"] != true {
                return Err(format!("app-level token: {}", w["error"].as_str().unwrap_or("refused")));
            }
            Ok(format!(
                "Connected to {} as {}.",
                v["team"].as_str().unwrap_or("the workspace"),
                v["user"].as_str().unwrap_or("the bot")
            ))
        }
        "email" => {
            let c = cfg.email.as_ref().ok_or("save the email settings first")?;
            let pass = secret(&c.password_env)?;
            let tls = crate::channel::connect_tls(&c.imap_host, c.imap_port, Duration::from_secs(20))?;
            let mut imap = crate::channel::email::Imap::new(tls)?;
            imap.login(&c.username, &pass)?;
            let _ = imap.cmd("LOGOUT");
            Ok(format!("Signed in to {} as {}.", c.imap_host, c.username))
        }
        other => Err(format!("unknown channel `{other}`")),
    }
}

/// Telegram: the chats that wrote to the bot lately, so you needn't look up your id.
/// (Send the bot a message first.)
/// `token`: one pasted in the page but not saved yet (else the saved one).
pub fn telegram_chats(cfg: &Config, token: Option<&str>) -> Result<Value, String> {
    let env = cfg.telegram.as_ref().map(|c| c.token_env.clone()).unwrap_or(TG_ENV.into());
    let token = match token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) if t.contains(['/', '?', '#', ' ', '\n']) => return Err("that doesn't look like a bot token".into()),
        Some(t) => t.to_string(),
        None => secret(&env)?,
    };
    let url = format!("https://api.telegram.org/bot{token}/getUpdates?timeout=0");
    let v: Value = agent()
        .get(&url)
        .call()
        .map_err(|e| match e {
            // the running daemon is already reading this bot's messages
            ureq::Error::Status(409, _) => {
                "the background service is reading this bot already; stop it or look your id up with @userinfobot".to_string()
            }
            ureq::Error::Status(401 | 404, _) => "the token was refused".to_string(),
            _ => "couldn't reach Telegram".to_string(),
        })?
        .into_json()
        .map_err(|_| "unreadable answer".to_string())?;
    let mut out: Vec<Value> = Vec::new();
    for u in v["result"].as_array().into_iter().flatten() {
        let chat = &u["message"]["chat"];
        let Some(id) = chat["id"].as_i64() else { continue };
        if out.iter().any(|c| c["id"] == id) {
            continue;
        }
        let name = chat["title"]
            .as_str()
            .or(chat["username"].as_str())
            .or(chat["first_name"].as_str())
            .unwrap_or("a chat")
            .to_string();
        out.push(json!({ "id": id, "name": name }));
    }
    if out.is_empty() {
        return Err("no messages yet: send your bot any message in Telegram, then try again".into());
    }
    Ok(json!({ "chats": out }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> std::path::PathBuf {
        let h = std::env::temp_dir().join(format!("pagurus-connect-{}", crate::util::new_id()));
        std::fs::create_dir_all(&h).unwrap();
        std::fs::write(
            h.join("config.toml"),
            "[provider]\nmodel = \"m\"\n\n[telegram]\nallowed_chat_ids = [1]\ndone_ping_minutes = 7\n\n# the daemon\n[daemon]\nheartbeat_minutes = 60\n",
        )
        .unwrap();
        h
    }

    #[test]
    fn connect_and_disconnect_keep_the_rest_of_the_config() {
        let h = home();
        // a bad id is refused before anything is written
        let e = save(&h, &json!({ "id": "discord", "secret": "tok", "allowed": "me" })).unwrap_err();
        assert!(e.contains("isn't a Discord user id"), "{e}");
        assert!(!crate::util::read(&h.join("env")).contains("DISCORD"));
        // no allowlist: refused
        assert!(save(&h, &json!({ "id": "discord", "secret": "tok", "allowed": "" })).is_err());
        save(&h, &json!({ "id": "discord", "secret": "tok-123", "allowed": "11, 22", "channels": "" })).unwrap();
        let c = config::load(&h).unwrap();
        assert_eq!(c.discord.as_ref().unwrap().allowed_user_ids, vec![11, 22]);
        assert!(crate::util::read(&h.join("env")).contains("PAGURUS_DISCORD_TOKEN=tok-123"));
        // the page learns that a secret is set, never the secret
        let ov = overview(&h, &c).to_string();
        assert!(!ov.contains("tok-123"));
        // updating Telegram keeps its other settings
        std::env::set_var(TG_ENV, "1:abc");
        save(&h, &json!({ "id": "telegram", "allowed": "447, 448" })).unwrap();
        let c = config::load(&h).unwrap();
        assert_eq!(c.telegram.as_ref().unwrap().allowed_chat_ids, vec![447, 448]);
        assert_eq!(c.telegram.as_ref().unwrap().done_ping_minutes, 7);
        // disconnecting takes the section and the token out, and nothing else
        remove(&h, "discord").unwrap();
        let c = config::load(&h).unwrap();
        assert!(c.discord.is_none() && c.telegram.is_some());
        assert_eq!(c.daemon.heartbeat_minutes, 60);
        assert!(!crate::util::read(&h.join("env")).contains("DISCORD"));
        assert!(crate::util::read(&h.join("config.toml")).contains("# the daemon"), "a comment above the next section stays");
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn slack_and_email_check_their_fields() {
        let h = home();
        let e = save(&h, &json!({ "id": "slack", "secret": "xapp-1", "secret2": "xapp-2", "allowed": "U1" })).unwrap_err();
        assert!(e.contains("xoxb-"), "{e}");
        let e = save(&h, &json!({ "id": "email", "imap_host": "imap.x", "smtp_host": "smtp.x", "username": "a@x", "secret": "pw", "allowed": "nobody" }))
            .unwrap_err();
        assert!(e.contains("address"), "{e}");
        save(&h, &json!({ "id": "email", "imap_host": "imap.x", "smtp_host": "smtp.x", "smtp_port": "587", "username": "a@x", "secret": "pw", "allowed": "me@x" }))
            .unwrap();
        let c = config::load(&h).unwrap();
        let em = c.email.unwrap();
        assert_eq!((em.smtp_port, em.allowed_senders), (587, vec!["me@x".to_string()]));
        let _ = std::fs::remove_dir_all(&h);
    }
}
