//! Models from the app (feature `app`): which model pagurus uses, local servers found
//! on this machine, cloud providers with a key, testing a model, and switching or
//! adding one, so nobody needs a terminal to get going.
//!
//! Keys go to $PAGURUS_HOME/env (mode 600, one variable per provider); config.toml
//! only names the variable. The model never sees any of this: these are app endpoints.

use crate::config::{self, Config, Provider};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub base: &'static str,
    pub env: &'static str,
    pub api: &'static str,
    pub keys_at: &'static str,
    pub note: &'static str,
    /// Suggested when the provider's own list is huge or unavailable.
    pub suggest: &'static [&'static str],
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "openrouter",
        name: "OpenRouter",
        base: "https://openrouter.ai/api/v1",
        env: "PAGURUS_OPENROUTER_KEY",
        api: "",
        keys_at: "https://openrouter.ai/keys",
        note: "Hundreds of models behind one key, some of them free.",
        suggest: &[],
    },
    Preset {
        id: "anthropic",
        name: "Anthropic",
        base: "https://api.anthropic.com/v1",
        env: "PAGURUS_ANTHROPIC_KEY",
        api: "anthropic",
        keys_at: "https://console.anthropic.com/settings/keys",
        note: "Claude models, with prompt caching.",
        suggest: &[],
    },
    Preset {
        id: "openai",
        name: "OpenAI",
        base: "https://api.openai.com/v1",
        env: "PAGURUS_OPENAI_KEY",
        api: "",
        keys_at: "https://platform.openai.com/api-keys",
        note: "GPT models.",
        suggest: &[],
    },
    Preset {
        id: "gemini",
        name: "Google Gemini",
        base: "https://generativelanguage.googleapis.com/v1beta/openai",
        env: "PAGURUS_GEMINI_KEY",
        api: "",
        keys_at: "https://aistudio.google.com/apikey",
        note: "Has a free tier.",
        suggest: &["gemini-3.5-flash-lite", "gemini-3.5-flash"],
    },
    Preset {
        id: "groq",
        name: "Groq",
        base: "https://api.groq.com/openai/v1",
        env: "PAGURUS_GROQ_KEY",
        api: "",
        keys_at: "https://console.groq.com/keys",
        note: "Open models, very fast.",
        suggest: &[],
    },
    Preset {
        id: "deepseek",
        name: "DeepSeek",
        base: "https://api.deepseek.com/v1",
        env: "PAGURUS_DEEPSEEK_KEY",
        api: "",
        keys_at: "https://platform.deepseek.com/api_keys",
        note: "Strong and cheap.",
        suggest: &[],
    },
    Preset {
        id: "other",
        name: "Other",
        base: "",
        env: "PAGURUS_CUSTOM_KEY",
        api: "",
        keys_at: "",
        note: "Any OpenAI-compatible endpoint (its address ends in /v1).",
        suggest: &[],
    },
];

/// A preset's own suggestions, for when its model list can't be read.
pub fn suggested(id: &str) -> Vec<String> {
    PRESETS.iter().find(|p| p.id == id).map(|p| p.suggest.iter().map(|s| s.to_string()).collect()).unwrap_or_default()
}

/// Local servers are looked for here (Ollama, LM Studio, MLX/oMLX/Splash/llama.cpp/vLLM…).
const LOCAL_PORTS: &[u16] = &[11434, 1234, 8080, 8000, 8081, 8001, 5000, 5001];

/// This machine or the home network (no key needed, never "a provider").
pub fn is_local(base: &str) -> bool {
    config::is_private_url(base)
}

/// What to call the provider behind an address: a preset's name, else its host.
pub fn provider_name(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if is_local(base) {
        return "This computer".into();
    }
    PRESETS
        .iter()
        .find(|p| !p.base.is_empty() && base.starts_with(p.base.trim_end_matches('/')))
        .map(|p| p.name.to_string())
        .unwrap_or_else(|| base.split("://").nth(1).unwrap_or(base).split('/').next().unwrap_or(base).to_string())
}

fn key_of(env: &str) -> Option<String> {
    std::env::var(env).ok().filter(|k| !k.trim().is_empty())
}

/// The model in use, every model configured, and whether pagurus can't answer yet.
pub fn overview(cfg: &Config) -> Value {
    let p = &cfg.provider;
    let main = p.chain().into_iter().next();
    let options: Vec<(String, String)> =
        p.options.iter().map(|o| (o.model.clone(), o.base_url.clone().unwrap_or_else(|| p.base_url.clone()))).collect();
    let models: Vec<Value> = p
        .choices()
        .iter()
        .map(|r| {
            let role = if Some(r) == main.as_ref() {
                "main"
            } else if options.contains(&(r.model.clone(), r.base_url.clone())) {
                "extra"
            } else {
                "backup"
            };
            json!({
                "model": r.model, "base_url": r.base_url, "host": r.host(), "role": role,
                "local": is_local(&r.base_url),
                "has_key": is_local(&r.base_url) || key_of(&r.api_key_env).is_some(),
            })
        })
        .collect();
    let presets: Vec<Value> = PRESETS
        .iter()
        .map(|x| {
            json!({ "id": x.id, "name": x.name, "base": x.base, "keys_at": x.keys_at, "note": x.note,
                    "has_key": key_of(x.env).is_some() })
        })
        .collect();
    json!({ "models": models, "presets": presets, "setup_needed": setup_needed(cfg) })
}

/// Nothing to talk to yet: no model, or a cloud one without its key.
pub fn setup_needed(cfg: &Config) -> bool {
    let p = &cfg.provider;
    p.model.trim().is_empty()
        || p.base_url.trim().is_empty()
        || (!is_local(&p.base_url) && key_of(&p.api_key_env).is_none())
}

/// Local model servers answering on the usual ports, with their models.
pub fn detect(cfg: &Config) -> Vec<Value> {
    let handles: Vec<_> = LOCAL_PORTS
        .iter()
        .map(|&port| {
            std::thread::spawn(move || {
                let base = format!("http://127.0.0.1:{port}/v1");
                list_models(&base, None, "").ok().map(|m| (port, base, m))
            })
        })
        .collect();
    let named = |port: u16| -> String {
        match port {
            11434 => "Ollama".into(),
            1234 => "LM Studio".into(),
            _ if !cfg.model_server.name.is_empty() && cfg.model_server.health.contains(&format!(":{port}/")) => {
                cfg.model_server.name.clone()
            }
            _ => format!("Server on port {port}"),
        }
    };
    handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .map(|(port, base, models)| json!({ "name": named(port), "base_url": base, "models": models }))
        .collect()
}

/// The models an endpoint offers (newest and tool-capable first where it says).
pub fn list_models(base: &str, key: Option<&str>, api: &str) -> Result<Vec<String>, String> {
    let base = base.trim_end_matches('/');
    let anthropic = api == "anthropic" || base.contains("api.anthropic.com");
    let local = is_local(base);
    let mut req = ureq::get(&format!("{base}/models")).timeout(Duration::from_millis(if local { 1200 } else { 15000 }));
    if let Some(k) = key {
        req = if anthropic {
            req.set("x-api-key", k).set("anthropic-version", crate::llm::anthropic::VERSION)
        } else {
            req.set("Authorization", &format!("Bearer {k}"))
        };
    }
    let resp = req.call().map_err(|e| match e {
        ureq::Error::Status(401 | 403, _) => "the key was refused".to_string(),
        ureq::Error::Status(c, _) => format!("the server answered {c}"),
        ureq::Error::Transport(_) => "couldn't reach it".to_string(),
    })?;
    let v: Value = resp.into_json().map_err(|_| "it didn't send a model list".to_string())?;
    let mut items: Vec<(bool, u64, String)> = v["data"]
        .as_array()
        .or(v["models"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["id"].as_str().or(m["name"].as_str())?.trim_start_matches("models/").to_string();
            let tools = m["supported_parameters"].as_array().is_none_or(|a| a.iter().any(|p| p == "tools"));
            let skip = ["embed", "whisper", "tts", "dall-e", "image", "moderation", "rerank", "audio", "transcribe"]
                .iter()
                .any(|w| id.to_lowercase().contains(w));
            (!skip).then(|| (tools, m["created"].as_u64().unwrap_or(0), id))
        })
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    Ok(items.into_iter().take(400).map(|x| x.2).collect())
}

/// The provider settings for one model on one endpoint (for a test call).
fn provider_for(cfg: &Config, base: &str, model: &str, env: &str, api: &str) -> Provider {
    let mut p = cfg.provider.clone();
    p.base_url = base.trim_end_matches('/').to_string();
    p.model = model.to_string();
    p.api_key_env = env.to_string();
    p.api = api.to_string();
    p.fallback_models.clear();
    p.fallback.clear();
    p.options.clear();
    p.max_tokens = p.max_tokens.max(1024);
    p.call_budget_secs = p.call_budget_secs.clamp(30, 180);
    p
}

/// Ask the model for one word: does it answer, and how fast.
pub fn test(cfg: &Config, base: &str, model: &str, env: &str, api: &str) -> Result<String, String> {
    let p = provider_for(cfg, base, model, env, api);
    let t0 = std::time::Instant::now();
    let llm = crate::llm::Llm::new(&p)?;
    let r =
        llm.chat(&[crate::llm::Msg::system("Reply with exactly: ok"), crate::llm::Msg::user("ping")], &json!([]))?;
    let said = r.content.unwrap_or_default();
    Ok(format!("It answered in {:.1} s: \"{}\"", t0.elapsed().as_secs_f64(), crate::util::clip(said.trim(), 60)))
}

/// What the app asked for: a preset (or a local server) plus a model and maybe a key.
pub struct Pick {
    pub base: String,
    pub model: String,
    pub env: String,
    pub api: String,
    /// A key came with this request (so its preset's variable is the one to use).
    pub new_key: bool,
}

/// Read a request body into a Pick, saving a new key first (to env, and to this process).
pub fn pick(home: &Path, body: &Value) -> Result<Pick, String> {
    let model = body["model"].as_str().unwrap_or("").trim().to_string();
    let preset = PRESETS.iter().find(|p| Some(p.id) == body["preset"].as_str());
    let base = body["base_url"]
        .as_str()
        .filter(|b| !b.trim().is_empty())
        .map(|b| b.trim().trim_end_matches('/').to_string())
        .or_else(|| preset.map(|p| p.base.to_string()).filter(|b| !b.is_empty()))
        .ok_or("which address?")?;
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err("the address starts with http:// or https://".into());
    }
    let local = is_local(&base);
    let env = match preset {
        Some(p) => p.env.to_string(),
        None if local => "PAGURUS_LOCAL_KEY".into(),
        None => "PAGURUS_CUSTOM_KEY".into(),
    };
    let api = preset.map(|p| p.api).unwrap_or("").to_string();
    let key = body["key"].as_str().map(str::trim).filter(|k| !k.is_empty());
    if let Some(k) = key {
        if k.contains(char::is_whitespace) || k.len() > 400 {
            return Err("that doesn't look like a key".into());
        }
        crate::util::set_env_value(home, &env, k)?;
        std::env::set_var(&env, k);
    }
    Ok(Pick { base, model, env, api, new_key: key.is_some() })
}

/// Make this the model pagurus uses (config.toml's [provider]); the old one stays
/// as an extra choice so switching back is one click.
pub fn use_main(home: &Path, cfg: &Config, p: &Pick) -> Result<(), String> {
    if p.model.is_empty() {
        return Err("which model?".into());
    }
    // what config.toml says itself, without a /model choice laid over it
    let raw: Config = toml::from_str(&std::fs::read_to_string(home.join("config.toml")).unwrap_or_default())
        .map_err(|e| format!("config.toml: {e}"))?;
    let old = &raw.provider;
    let same = |m: &str, b: &str, model: &str, base: &str| m == model && b.trim_end_matches('/') == base;
    // a model already in the list keeps its own key variable and api, unless a key came with this pick
    let known = cfg.provider.choices().into_iter().find(|r| same(&r.model, &r.base_url, &p.model, &p.base));
    let (env, api) = match &known {
        Some(r) if !p.new_key && !r.api_key_env.is_empty() => (r.api_key_env.clone(), r.api.clone()),
        Some(r) if !p.new_key => (p.env.clone(), r.api.clone()),
        _ => (p.env.clone(), p.api.clone()),
    };
    let old_base = old.base_url.trim_end_matches('/').to_string();
    let moved = old_base != p.base;
    if !old.model.is_empty() && !same(&old.model, &old_base, &p.model, &p.base) {
        let listed = old
            .options
            .iter()
            .any(|o| same(&o.model, o.base_url.as_deref().unwrap_or(&old_base), &old.model, &old_base));
        if !listed {
            add_block(home, "option", &old.model, &old_base, &old.api_key_env, &old.api)?;
        }
    }
    remove_block(home, "option", &p.model, &p.base);
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    config::set_value(home, "provider", "base_url", &q(&p.base))?;
    config::set_value(home, "provider", "model", &q(&p.model))?;
    if env != old.api_key_env {
        config::set_value(home, "provider", "api_key_env", &q(&env))?;
    }
    if api != old.api {
        config::set_value(home, "provider", "api", &q(&api))?;
    }
    if moved {
        // model ids from the old provider would only fail on the new one
        config::set_value(home, "provider", "fallback_models", "[]")?;
        // the sampling settings stay with the server they were tuned for
        let k = &old.knobs;
        let tuned = k.temperature.is_some()
            || k.top_p.is_some()
            || k.top_k.is_some()
            || k.min_p.is_some()
            || k.presence_penalty.is_some()
            || k.reasoning_effort.is_some();
        if tuned && old.knobs_host.trim().is_empty() {
            let host = old_base.split("://").nth(1).unwrap_or(&old_base).split('/').next().unwrap_or("");
            config::set_value(home, "provider", "knobs_host", &q(host))?;
        }
    }
    if is_local(&p.base) && old.max_tokens < 8192 {
        config::set_value(home, "provider", "max_tokens", "8192")?;
    }
    // a /model choice saved earlier would win over config.toml: drop it, background work and
    // sub-agents included, so they follow the new model instead of staying on the old one
    let file = home.join("model");
    if file.exists() {
        crate::util::write_atomic(&file, "")?;
    }
    config::load(home).map(|_| ())
}

/// Add a model as an extra choice (`option`) or a backup tried when the main one fails (`fallback`).
pub fn add(home: &Path, cfg: &Config, kind: &str, p: &Pick) -> Result<(), String> {
    if p.model.is_empty() {
        return Err("which model?".into());
    }
    if cfg.provider.choices().iter().any(|r| r.model == p.model && r.base_url.trim_end_matches('/') == p.base) {
        return Err("that model is already in the list".into());
    }
    add_block(home, kind, &p.model, &p.base, &p.env, &p.api)?;
    config::load(home).map(|_| ())
}

pub fn remove(home: &Path, model: &str, base: &str) -> Result<(), String> {
    let a = remove_block(home, "option", model, base);
    let b = remove_block(home, "fallback", model, base);
    if !a && !b {
        return Err("only extra and backup models can be removed".into());
    }
    config::load(home).map(|_| ())
}

fn add_block(home: &Path, kind: &str, model: &str, base: &str, env: &str, api: &str) -> Result<(), String> {
    let path = home.join("config.toml");
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    let mut block =
        format!("\n[[provider.{kind}]]\nmodel = {}\nbase_url = {}\napi_key_env = {}\n", q(model), q(base), q(env));
    if !api.is_empty() {
        block += &format!("api = {}\n", q(api));
    }
    let out = text.trim_end().to_string() + "\n" + &block;
    toml::from_str::<Config>(&out).map_err(|e| format!("that would break config.toml: {e}"))?;
    backup(home, &text);
    crate::util::write_atomic(&path, &out)
}

/// Drop the `[[provider.<kind>]]` block for this model and address. True if one went.
fn remove_block(home: &Path, kind: &str, model: &str, base: &str) -> bool {
    let path = home.join("config.toml");
    let Ok(text) = std::fs::read_to_string(&path) else { return false };
    let header = format!("[[provider.{kind}]]");
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<&str> = Vec::new();
    let mut gone = false;
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == header {
            let next = (i + 1..lines.len()).find(|&j| lines[j].trim_start().starts_with('[')).unwrap_or(lines.len());
            // comments and blank lines at its end belong to what comes next: they stay
            let mut end = next;
            while end > i + 1 && (lines[end - 1].trim().is_empty() || lines[end - 1].trim_start().starts_with('#')) {
                end -= 1;
            }
            let block = &lines[i..end];
            let val = |k: &str| {
                block.iter().find_map(|l| {
                    let (a, b) = l.split_once('=')?;
                    (a.trim() == k).then(|| b.split('#').next().unwrap_or("").trim().trim_matches('"').to_string())
                })
            };
            let same_base = val("base_url").map(|b| b.trim_end_matches('/').to_string()).unwrap_or_default() == base;
            if !gone && val("model").as_deref() == Some(model) && same_base {
                gone = true;
                while out.last().is_some_and(|l| l.trim().is_empty()) {
                    out.pop();
                }
                i = end;
                // keep one blank line before what follows
                while i < lines.len() && lines[i].trim().is_empty() {
                    i += 1;
                }
                if i < lines.len() && !out.is_empty() {
                    out.push("");
                }
                continue;
            }
        }
        out.push(lines[i]);
        i += 1;
    }
    if gone {
        backup(home, &text);
        let _ = crate::util::write_atomic(&path, &(out.join("\n") + "\n"));
    }
    gone
}

fn backup(home: &Path, text: &str) {
    let b = home.join("config.toml.before-app");
    if !b.exists() {
        let _ = std::fs::write(b, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_to_a_listed_model_keeps_comments_and_its_key() {
        let home = std::env::temp_dir().join(format!("pagurus-prov2-{}", crate::util::new_id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.toml"),
            "[provider]\nbase_url = \"http://localhost:8080/v1\"\nmodel = \"qwen4\"\napi_key_env = \"HERMIT_API_KEY\" # note\n\n\
             [[provider.option]]\nmodel = \"qwen3.8\"\nbase_url = \"http://localhost:1234/v1\"\n\n\
             # Qwen4 via oMLX on 8080\n[[provider.option]]\nmodel = \"qwen4\"\nbase_url = \"http://localhost:8080/v1\"\n\n[agent]\nmax_iterations = 10\n",
        )
        .unwrap();
        let cfg = config::load(&home).unwrap();
        let p = Pick {
            base: "http://localhost:1234/v1".into(),
            model: "qwen3.8".into(),
            env: "PAGURUS_LOCAL_KEY".into(),
            api: String::new(),
            new_key: false,
        };
        use_main(&home, &cfg, &p).unwrap();
        let text = std::fs::read_to_string(home.join("config.toml")).unwrap();
        assert!(text.contains("# Qwen4 via oMLX on 8080\n[[provider.option]]\nmodel = \"qwen4\""), "{text}");
        assert_eq!(text.matches("model = \"qwen4\"").count(), 1, "not listed twice: {text}");
        // the old main's key isn't carried to another server; a local one gets the local variable
        assert!(text.contains("api_key_env = \"PAGURUS_LOCAL_KEY\""), "{text}");
        assert!(!text.contains("api = "), "{text}");
        let cfg = config::load(&home).unwrap();
        assert_eq!(cfg.provider.model, "qwen3.8");
        assert_eq!(cfg.provider.options.len(), 1);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn local_addresses() {
        assert!(is_local("http://localhost:11434/v1") && is_local("http://127.0.0.1:8080/v1"));
        assert!(is_local("http://studio.local:1234/v1") && !is_local("https://api.openai.com/v1"));
    }

    #[test]
    fn switching_keeps_the_old_model_and_comments() {
        let home = std::env::temp_dir().join(format!("pagurus-prov-{}", crate::util::new_id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.toml"),
            "[provider]\nbase_url = \"http://localhost:8080/v1\"   # local\nmodel = \"qwen4\"\napi_key_env = \"PAGURUS_API_KEY\"\n",
        )
        .unwrap();
        let cfg = config::load(&home).unwrap();
        let p = Pick {
            base: "https://api.anthropic.com/v1".into(),
            model: "claude-sonnet-5-5".into(),
            env: "PAGURUS_ANTHROPIC_KEY".into(),
            api: "anthropic".into(),
            new_key: true,
        };
        use_main(&home, &cfg, &p).unwrap();
        let cfg = config::load(&home).unwrap();
        assert_eq!(cfg.provider.model, "claude-sonnet-5-5");
        assert_eq!(cfg.provider.api, "anthropic");
        assert_eq!(cfg.provider.options[0].model, "qwen4", "the old model stays as an extra");
        let text = std::fs::read_to_string(home.join("config.toml")).unwrap();
        assert!(text.contains("# local"), "{text}");
        // and back: qwen4 is main again and no longer listed twice
        let back = Pick {
            base: "http://localhost:8080/v1".into(),
            model: "qwen4".into(),
            env: "PAGURUS_LOCAL_KEY".into(),
            api: String::new(),
            new_key: false,
        };
        use_main(&home, &cfg, &back).unwrap();
        let cfg = config::load(&home).unwrap();
        assert_eq!(cfg.provider.model, "qwen4");
        assert_eq!(cfg.provider.options.len(), 1);
        assert_eq!(cfg.provider.options[0].model, "claude-sonnet-5-5");
        add(&home, &cfg, "fallback", &p).unwrap_err(); // already listed
        remove(&home, "claude-sonnet-5-5", "https://api.anthropic.com/v1").unwrap();
        assert!(config::load(&home).unwrap().provider.options.is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
