<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/pagurus-lockup-dark.svg">
    <img src="assets/pagurus-lockup-light.svg" alt="pagurus" width="200">
  </picture>
</p>

<p align="center"><b>An always-on AI agent that stays out of your way.</b><br>
One small binary (2.5–6 MB, about 7 MB of RAM). Runs on your laptop, a server or a Raspberry Pi.</p>

<p align="center">
  <a href="https://github.com/0xjivinci/pagurus/releases/latest"><img src="https://img.shields.io/github/v/release/0xjivinci/pagurus?color=111&label=release" alt="latest release"></a>
  <img src="https://img.shields.io/badge/platforms-Linux%20·%20macOS%20·%20Windows%20preview-111" alt="Linux, macOS, Windows preview">
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-111" alt="MIT or Apache-2.0">
</p>

<p align="center">
  <a href="https://0xjivinci.github.io/pagurus/">Website</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#choosing-a-model">Models</a> ·
  <a href="#two-ways-to-talk-to-it">Terminal and app</a> ·
  <a href="#where-to-run-it">Where to run it</a> ·
  <a href="#documentation">Docs</a>
</p>

---

Most agents are something you open, use and close. pagurus keeps running in the background: it watches your
machines, reminds you of things, answers you from the terminal, a desktop app or Telegram, and gets better at your
tasks over time. It is one small file with nothing else to install, so leaving it on costs almost nothing, on a
MacBook, a home server, a VPS or a Pi.

You bring the model: a cloud API key, or a local model in LM Studio, Ollama or llama.cpp. pagurus brings the tools,
memory, schedules and safety rules, and sends your conversations only to the model you picked.

<p align="center">
  <img src="docs/assets/cli-dark.png" alt="The pagurus terminal chat: a welcome panel with the pagurus mark, tools and skills, then a question about disk and CPU answered after one command" width="760">
</p>

## Quick start

### 1. Install

**macOS** (Apple Silicon)

```sh
curl -fsSL https://raw.githubusercontent.com/0xjivinci/pagurus/main/install.sh | sh -s -- --uge
```

This installs the full build, the one you want on a Mac you use every day. For the desktop app, download
`Pagurus-macos.zip` from the [latest release](https://github.com/0xjivinci/pagurus/releases/latest) and move
**Pagurus.app** to Applications. Intel Macs aren't supported yet.

**Linux** (PC, server, VPS, Raspberry Pi: x86_64, arm64, armv7, armv6)

```sh
curl -fsSL https://raw.githubusercontent.com/0xjivinci/pagurus/main/install.sh | sh            # smol (lite)
curl -fsSL https://raw.githubusercontent.com/0xjivinci/pagurus/main/install.sh | sh -s -- --uge # uge (full: x86_64, arm64)
```

The installer picks the right binary for your machine and checks its SHA-256 before installing.

**Windows** (preview, not yet tested on a real Windows PC). In PowerShell:

```powershell
Invoke-WebRequest https://github.com/0xjivinci/pagurus/releases/latest/download/pagurus-windows-x86_64.exe -OutFile pagurus.exe
.\pagurus.exe
```

For the best experience on Windows today, use [WSL](https://learn.microsoft.com/windows/wsl/install) and follow the
Linux steps.

### 2. Start it

```sh
pagurus                    # the first time, it walks you through picking a model; then you're in the chat
pagurus service install    # keep it running: starts at login or boot, restarts after a crash
pagurus doctor             # check config, keys, channels and memory use
```

`pagurus setup` runs the same walkthrough again any time, for example to connect Telegram. On Windows there is no
`service install` yet: run `pagurus daemon` in a terminal you leave open, or use WSL.

Not sure which build to pick? See [Two builds](#two-builds).

### What the installer does

The install script is short and you can [read it first](install.sh). It:

1. looks at your system (`uname`) and picks the matching file from the
   [latest release](https://github.com/0xjivinci/pagurus/releases/latest), such as `pagurus-uge-macos-arm64` or
   `pagurus-linux-armv6` for a Pi Zero;
2. downloads it over https together with `SHA256SUMS`, and stops if the checksum doesn't match;
3. puts the single `pagurus` file in `/usr/local/bin` if it can write there, otherwise in `~/.local/bin` (it tells
   you if that folder isn't on your PATH yet).

That's all: no root, no packages, no background service until you ask for one. Your settings, memory and chats are
created in `~/.pagurus` the first time you run it.

- **Update:** run the same install line again; `~/.pagurus` stays as it is.
- **A specific version or folder:** `PAGURUS_VERSION=v0.1.4` or `PAGURUS_BIN_DIR=/opt/bin` before `sh`.
- **Rather download by hand?** Every file is on the releases page with its checksum. Manual steps and building from
  source: [docs/install.md](docs/install.md).
- **Remove it:** `pagurus service remove`, then delete the `pagurus` file (and `~/.pagurus` if you want your data
  gone too).

## Choosing a model

pagurus doesn't come with a model; you connect one. The first `pagurus` (or `pagurus setup` later) asks which kind,
and the app has the same choice under Settings › Models. Pick a model that supports **tool calls**: pagurus works by
calling tools, and models without them can only chat.

**On your own computer: free and private.** Nothing leaves your machine, and no key is needed.

| Server | Get it running | In setup |
|---|---|---|
| [LM Studio](https://lmstudio.ai) | Download a model (Qwen works well), then Developer tab › Start Server, or `lms server start` | *LM Studio* |
| [Ollama](https://ollama.com) | `ollama pull qwen3`, then `ollama serve` (the app usually runs it already) | *Ollama / llama.cpp* |
| llama.cpp, MLX servers, vLLM | Start the server, then give its address, e.g. `http://localhost:8080/v1` | *Other* |

If no server is running, setup says so and lets you start it and try again. In the app, servers on the usual ports
show up by themselves, and under Settings › Server pagurus can start and stop your local model server for you (one
command per model, so switching models swaps the server). Local models need memory: a 4B model runs on most laptops,
30B-class models want 24 GB or more.

**In the cloud, with a free tier.** Make an account, create an API key, paste it when setup asks.

| Provider | Key from | Notes |
|---|---|---|
| OpenRouter | [openrouter.ai/keys](https://openrouter.ai/keys) | Hundreds of models behind one key, some free |
| Google AI Studio | [aistudio.google.com](https://aistudio.google.com) | Gemini, with a free tier |
| OrcaRouter | [orcarouter.ai](https://orcarouter.ai) | Free models |

**Paid APIs.** OpenAI, Anthropic (Claude, over its own API with prompt caching), Groq, DeepSeek, or any other
OpenAI-compatible endpoint (its address ends in `/v1`). You pay the provider per use; pagurus itself is free.

**Where keys go.** Keys are kept in `~/.pagurus/env` (readable only by you), never in chats or `config.toml`, and a
key is only ever sent to its own service.

**More than one model.** Keep a main model, *extra* models you can switch to with `/model` or the menu in the app,
and *backups* that take over when the main one is busy or down. You can also give background work (reflection,
summaries) and sub-agents their own model, for example a local model for the chat and a stronger cloud model for big
jobs. Backups never send your conversation to a provider you didn't add yourself. Everything about models, including
thinking and sampling settings: [docs/models.md](docs/models.md).

## Two ways to talk to it

**The terminal.** `pagurus` opens a chat that shows what it can do at a glance: the model, your folder, its tools by
group and the skills it has learned. Answers stream in as they are written. Every command it runs gets its own line
in the margin with how it went, and a line under each answer shows the model, tokens, speed and how full the context
is. Ctrl-C stops an answer without leaving the chat. Put your own quotes in `~/.pagurus/quotes.txt` and it greets you
with one. On small terminals, and when you pipe it, it stays plain.

**The desktop app** *(uge build)*. `pagurus app`, or **Pagurus.app** in the Dock on a Mac, puts the same agent in a
window:

- Chats side by side, with search, rename, copy, retry and edit, and attachments of any file or folder
- Each step shown as it happens; commands wait for your Allow, and you choose how much to allow
- Settings for everything without a config file: personality, memory, skills, what it learned, approvals,
  **models** (pick, test and switch, cloud or local), **channels** (connect and test Telegram, Discord, Slack and
  email) and the **local model server** (start and stop it, change its settings)
- A browser panel on the Mac that pagurus drives while you watch
- Messages you send while it works wait in a queue and join at the next step

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/app-dark.png">
  <img src="docs/assets/app-light.png" alt="The pagurus desktop app: a chat with tool steps, an approved command and an attached PDF">
</picture>

The terminal, the app and Telegram share one memory and one set of skills: what you tell it in one place, it knows in
the others.

## Where to run it

pagurus runs wherever you can leave a process running. Your data lives in `~/.pagurus` and moves with you.

| Where | How it runs | Good for |
|---|---|---|
| **Your Mac** | launchd agent, starts at login. **Pagurus.app** in the Dock. | A personal assistant on the machine you use every day, with a local model if you like. |
| **Linux desktop or laptop** | systemd user service, starts at boot. | The same, plus watching the machine itself. |
| **Home server or VPS** | systemd user service. | Monitoring, reminders and Telegram chat around the clock, even when your laptop is closed. |
| **Raspberry Pi** (Zero to 5) | systemd user service. | A cheap, silent box that's always on. |
| **Your phone** | Not on the phone: run it on one of the above and chat via Telegram. | Talking to it on the go. |

**Models:** a free tier (OpenRouter, Google AI Studio), a paid API (any OpenAI-compatible one, or Anthropic), or a
local model in LM Studio, Ollama, llama.cpp or an MLX server. With a local model, nothing leaves your machine.
Details: [docs/install.md](docs/install.md) · [docs/service.md](docs/service.md) · [docs/models.md](docs/models.md)

## What it does

| | |
|---|---|
| **Does the work, asks first** | Runs read-only commands (`ps`, `df`, `journalctl`, `cat`…), reads files and web pages on its own. Anything that changes something waits for your yes. A floor holds whatever you approve: never root, never wiping disks, never `curl \| sh`. Everything is logged (`/audit`). |
| **Watches without burning tokens** | Checks like "disk over 90%" or "service down" run locally with no model calls and message you only when something changes. Reminders and daily tasks too. |
| **Reachable anywhere** | Terminal, desktop app and Telegram, from one background service. It answers only the people you allow, and a conversation carries on after restarts and updates. |
| **Learns your setup** | Remembers facts about you and your machines, writes reusable skills for procedures that worked, and reflects on its conversations. [More below](#how-it-learns). |
| **Any model, your choice** | Cloud or local, with backups when one is busy. Switch from the chat (`/model`) or the app. |
| **Reaches further** | Web search (no account needed), MCP servers, your other machines over ssh. |
| **Sees** | Send it a photo or screenshot (with a model that can see images). |
| **Codes** *(uge)* | Edit, search, test and commit in a project, from the terminal or from Telegram. |
| **Browses** *(uge)* | A headless browser for JavaScript pages, forms, screenshots and PDFs, using Lightpanda, Chrome, Chromium, Brave or Edge if you have one. |

## How it learns

Everything pagurus learns is a plain file you can read, edit, undo or lock:

- **Memory:** short notes about you (`USER.md`) and your setup (`MEMORY.md`), with size limits so it doesn't pile up.
- **Skills:** procedures that worked, saved as `skills/<name>/SKILL.md` in the open agentskills.io format. A skill
  counts as trusted only after it has worked several times. Skills it wrote itself that keep failing or go unused are
  retired, and that can be undone.

```
$ pagurus learn
  a14aa2  user   + Prefers short answers.
  51ce7e  skill  + check-backup: is last night's restic run done?
$ pagurus learn undo 51ce7e     # exact rollback
$ pagurus learn lock user       # never touch USER.md again
```

Every change is scanned for planted instructions and secrets before it's saved. Set `mode = "propose"` to approve
each change yourself, or `off` to turn learning off. Coming from another agent that uses the same file format?
`pagurus import` brings your memory and skills along. [docs/learning.md](docs/learning.md)

## Two builds

**Not sure? Pick by what you'll do with it.**

- **smol (lite)** is the agent itself: chat, memory and learning, checks, reminders, Telegram, MCP, ssh. It's for
  always-on boxes you mostly talk to from your phone, like a server, a VPS or a Pi, and runs on the smallest hardware.
- **uge (full)** is smol plus what you want on the computer you sit at: the richer terminal, the desktop app, coding
  in your projects and a headless browser. Pick it for your laptop or desktop.

Both use the same `~/.pagurus` and the same safety rules. Switch any time by reinstalling with or without `--uge`.

| | **smol** (default) | **uge** |
|---|---|---|
| Download | 2.5–3.6 MB | 4.0–5.7 MB |
| Memory, learning, checks, reminders, Telegram, MCP, ssh | ✓ | ✓ |
| Terminal | plain | welcome panel, streaming answers, line editor, live tool steps, status line |
| Desktop app (`pagurus app`, Pagurus.app) | | ✓ |
| Coding mode, headless browser | | ✓ |
| Platforms | Linux x86_64 / arm64 / armv7 / armv6, macOS, Windows (preview) | Linux x86_64 / arm64, macOS |

### Measured

On an Apple Silicon Mac (M1 Max), uge build:

| | |
|---|---|
| Background service, after 15 hours | 6.9 MB of RAM, 0% CPU when idle |
| Terminal chat | ready in 15 ms; 4.6 MB of RAM at the prompt, 5.4 MB during an answer |
| `pagurus --version` | 5 ms |
| Binary | smol 2.5 MB, uge 4.0 MB |

The model's own memory and speed come on top, on whatever machine runs the model.

## Experimental

These work but have seen little real-world use yet. Feedback welcome.

- Discord, Slack and email channels
- Parallel sub-agents, a background task board, and pagurus on several machines handing each other tasks
- A throwaway Docker sandbox
- The Windows build (not yet tested on a real Windows PC)
- Bundled skill packs, such as [Tezos art research](docs/art.md) *(uge)*

## Good to know

- **Your data goes to the model you picked, and nowhere else.** Your messages, and what pagurus reads to answer
  them, go to that model. Backups only take over on the same server or your own network, unless you add one
  yourself. Memory, skills and transcripts stay on your machine.
- **The people it talks to stay private.** Chat ids and email addresses are replaced with `[hidden]` before
  anything reaches a model.
- **Secrets stay out.** `~/.ssh`, keys, tokens and `.env` files are never read. API keys live in `~/.pagurus/env`
  (mode 600), a key is only ever sent to its own service, and outgoing text is redacted.
- **It writes only in its own workspace** and saves a checkpoint before every edit (`/rollback`).
- **Maturity:** version 0.1, with about 230 tests. Young software: expect rough edges, and tell us about them.

## Documentation

| Page | What's in it |
|---|---|
| [Install](docs/install.md) | Every platform, both builds, building from source |
| [Run it as a service](docs/service.md) | launchd, systemd, Raspberry Pi notes |
| [Models](docs/models.md) | Providers, local models, backups, the chat / background / sub-agent roles |
| [Talking to pagurus](docs/usage.md) | The terminal, the app, commands, approvals, photos; channel setup |
| [Tools](docs/tools.md) | Every tool, MCP, ssh, sandbox, coding, browser |
| [Monitoring](docs/monitoring.md) | Checks, reminders and daily tasks |
| [Learning](docs/learning.md) | Memory, skills, the safety scan, evals, importing |
| [Big jobs](docs/big-jobs.md) | Sub-agents, the task board, several machines |
| [Configuration](docs/configuration.md) | Settings and files in `~/.pagurus` |
| [Development](docs/development.md) | Tests, cross-builds |

## Credits & license

Thanks to [Hermes Agent](https://github.com/NousResearch/hermes-agent) by Nous Research for early inspiration.
pagurus is an independent project, not affiliated with Nous Research.

MIT or Apache-2.0, at your option. The name comes from a genus of hermit crab: it carries its home and settles
wherever it fits.
