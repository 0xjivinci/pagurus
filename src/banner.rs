//! The look of `pagurus chat`: the welcome panel, the dithered voxel crab mark in braille
//! dots, the version and model beside it, and a short quote.
//! Your own quotes go in `quotes.txt` in the pagurus home, one per line.

use std::path::Path;

/// The V3 mark, the same 1-bit dithered pixels as the logo kit
/// (~/logos/pagurus/v3, 81×71), as braille: one dot per pixel, 2×4 per cell.
const MARK: [&str; 18] = [
    "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢀⣠⣴⣾⣷⣦⢄⡀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢀⣠⣴⣾⢝⢽⢿⢿⠿⠟⠟⢅⢷⣦⣄⡀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢽⢽⢿⢿⣿⣿⢝⣵⢕⣥⣵⣿⡿⢟⠟⢕⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠀⠀⢀⣠⣴⣾⢝⢽⢝⢽⢝⢽⢿⢿⡿⢟⠟⢅⠕⢅⠕⢅⢷⣦⢄⡀⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠀⠀⢝⢽⢿⢿⣿⣿⢝⣕⢝⢵⢝⢽⠕⢕⠕⢅⢕⣵⣵⣿⡿⢟⠟⠅⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⢀⣠⢴⣾⠍⠕⠝⢵⢝⢽⢿⢿⢿⣷⣝⣵⢕⣥⣵⣿⠿⠝⠟⢅⠕⠅⠁⠁⢷⣦⣄⡀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⢝⢽⢿⢿⣷⣧⣅⡅⠍⠕⠝⢵⢝⢽⢿⢿⡿⢟⠟⢅⠕⠅⠁⠁⢀⣠⢴⣾⡿⢟⠟⢅⠀⠀⠀⠀",
    "⠀⠀⠀⠀⢝⢕⢝⢽⢝⢽⢿⢿⢷⣧⣅⡅⠍⠕⠝⢽⠕⠅⠁⠁⢀⣠⢴⣾⠿⠟⠟⠅⠕⠅⠕⢅⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠉⠕⠙⢵⢝⢝⢝⢵⢝⢽⢿⢽⢷⣧⣅⡅⢀⣠⢴⣾⡿⢟⠏⠅⠕⠅⠕⠅⠕⠅⠁⠁⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠁⠅⠅⠉⠕⠙⢵⢝⢝⢝⢕⢝⣽⣿⣿⢿⣽⣟⡅⠕⠅⠕⢅⠅⠅⠁⠁⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠕⢅⢕⢅⠅⠅⠍⠕⠙⢕⣿⣿⢟⢽⢿⣿⢟⢵⠕⠅⠁⠁⠀⠀⠀⠄⠅⠅⠀⠀⠀⠀⠀⠀",
    "⢀⢠⢴⣼⠷⠄⠑⢕⢕⣵⢕⣕⠕⢅⠅⠅⢝⢝⠍⠅⠝⢝⠉⠅⠀⠀⠀⠄⢁⢥⢅⡄⠁⠄⠴⢼⢵⢤⢄⡀",
    "⢝⢝⢿⢽⠷⠅⢴⣼⠿⠝⠏⠅⢕⢕⠕⢕⢝⢕⠁⠅⢕⢕⠅⠅⠁⠄⠁⠅⢝⢝⠿⢽⢷⣤⢵⢽⠿⠝⠏⠅",
    "⠕⢕⠕⢕⠁⠅⠏⠅⠁⠅⠁⠁⢀⢱⢕⢅⢕⢕⢕⢕⠁⠕⠁⠅⢁⢤⢅⠀⠀⠑⠑⢕⠝⢝⠕⢕⠁⠅⠅⠅",
    "⠀⠑⠑⢕⠁⠅⠁⠁⠀⠀⠴⢼⢿⢽⢽⢽⢿⢵⢕⢕⢅⢥⢵⢽⢿⢽⢽⢽⠷⠄⠀⠀⠀⠑⠑⢕⠁⠅⠁⠁",
    "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠑⢕⠝⢝⠉⠅⢝⢽⢍⠁⢝⢽⢍⠅⠝⢝⠋⠅⠁⠅⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠑⠁⠀⠝⢝⠉⠅⠝⢝⠉⠅⠀⠑⠁⠁⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠁⠁⠀⠀⠁⠁⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀",
];
const MARK_W: usize = 40;

/// The mark as terminal lines, bright when `color`.
fn mark_lines(color: bool) -> Vec<String> {
    MARK.iter().map(|l| if color { format!("\x1b[1m{l}\x1b[0m") } else { l.to_string() }).collect()
}

const QUOTES: &[&str] = &[
    "Carry what you need. Leave the rest on the beach.",
    "A small shell, well kept, goes further than a big one.",
    "Outgrow the shell, never the habit of learning.",
    "Slow claws, sure grip.",
    "Every tide brings something worth remembering.",
    "Home is wherever the shell fits.",
    "Do one thing, then the next. The sea is patient.",
    "Small enough to run anywhere, curious enough to try.",
    "Sideways is still forward.",
    "The best tool is the one already in your claw.",
    "Try, note what worked, try again a little better.",
    "Quiet hours are for tidying the shell.",
    "Ask before you pinch.",
    "A crab that remembers the rocks walks faster.",
    "Light shell, long walk.",
];

/// Built-in quotes plus the user's own (`quotes.txt`, one per line, `#` comments).
fn quotes(home: &Path) -> Vec<String> {
    let mut all: Vec<String> = QUOTES.iter().map(|q| q.to_string()).collect();
    if let Ok(text) = std::fs::read_to_string(home.join("quotes.txt")) {
        all.extend(
            text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from),
        );
    }
    all
}

/// A different pick each start: clock and process id through splitmix64
/// (the low bits of the clock alone repeat too often).
fn pick(n: usize, salt: u64) -> usize {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64 ^ (std::process::id() as u64).rotate_left(32))
        .unwrap_or(0);
    let mut z = seed.wrapping_add(salt).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z % n.max(1) as u64) as usize
}

/// A quote for this session: a different one each start.
pub fn quote(home: &Path) -> String {
    let all = quotes(home);
    all[pick(all.len(), 0)].clone()
}

const TIPS: &[&str] = &[
    "Alt-Enter or Ctrl-J starts a new line; Enter sends.",
    "Ctrl-C stops an answer without leaving the chat.",
    "/model switches the model for this chat.",
    "/learn shows what pagurus learned and what waits for your OK.",
    "/edit writes a long message in your editor.",
    "/copy puts the last answer on the clipboard.",
    "/status shows the model, tokens and context used so far.",
    "/tools lists everything pagurus can use right now.",
    "Your own quotes go in quotes.txt in the pagurus home, one per line.",
    "↑ brings back earlier messages; Tab completes / commands.",
    "pagurus run \"…\" asks one thing from a script or cron job.",
];

/// A tip for this session.
pub fn tip() -> &'static str {
    TIPS[pick(TIPS.len(), 7)]
}

/// How a tool is grouped on the welcome screen, and its mark in tool lines.
pub fn tool_group(name: &str) -> (&'static str, &'static str) {
    match name {
        "read_file" | "write_file" | "edit_file" | "list_dir" | "send_file" | "view_image" => ("files", "▤"),
        "shell" | "process" => ("shell", "$"),
        "web_search" | "web_fetch" | "browser" => ("web", "◎"),
        "memory" | "session_search" | "todo" | "clarify" => ("memory", "◇"),
        "skill_view" | "skill_propose" | "skill_hub" => ("skills", "✦"),
        "delegate" | "ask_peer" | "board" | "heartbeat" => ("team", "⇄"),
        n if n.contains("__") || n.starts_with("mcp") => ("mcp", "⊕"),
        n if n.starts_with("art") => ("art", "◐"),
        _ => ("other", "•"),
    }
}

/// What the welcome screen shows besides the mark.
pub struct Info<'a> {
    pub model: &'a str,
    pub learning: &'a str,
    pub cwd: String,
    pub tools: Vec<String>,
    pub skills: Vec<String>,
}

/// Characters on screen, escape codes left out (everything drawn here is one column wide).
fn vis(s: &str) -> usize {
    let mut n = 0;
    let mut esc = false;
    for c in s.chars() {
        match (esc, c) {
            (false, '\x1b') => esc = true,
            (true, 'm') => esc = false,
            (true, _) => {}
            _ => n += 1,
        }
    }
    n
}

/// One line of at most `w` characters, cut with "…".
pub fn fit(s: &str, w: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= w {
        return s;
    }
    let mut out: String = s.chars().take(w.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn pad(s: &str, w: usize) -> String {
    format!("{s}{}", " ".repeat(w.saturating_sub(vis(s))))
}

/// Names joined with ", " in lines of at most `w`, at most `rows` lines; "+N more" at the end.
fn pack(names: &[String], w: usize, rows: usize) -> Vec<String> {
    let mut lines: Vec<Vec<&str>> = vec![Vec::new()];
    let len = |l: &Vec<&str>| l.iter().map(|n| n.chars().count()).sum::<usize>() + 2 * l.len().saturating_sub(1);
    let mut shown = 0;
    for n in names {
        let last = lines.last_mut().unwrap();
        let extra = if last.is_empty() { 0 } else { 2 };
        if last.is_empty() || len(last) + extra + n.chars().count() <= w {
            last.push(n);
            shown += 1;
        } else if lines.len() < rows {
            lines.push(vec![n]);
            shown += 1;
        } else {
            break;
        }
    }
    let mut out: Vec<String> = lines.iter().filter(|l| !l.is_empty()).map(|l| l.join(", ")).collect();
    if shown < names.len() {
        // make room for "+N more" on the last line
        let last = lines.last_mut().unwrap();
        loop {
            let more = format!("+{} more", names.len() - shown);
            if len(last) + 2 + more.len() <= w || last.len() <= 1 {
                *out.last_mut().unwrap() = format!("{}, {more}", last.join(", "));
                break;
            }
            last.pop();
            shown -= 1;
        }
    }
    out.into_iter().map(|l| fit(&l, w)).collect()
}

/// Local hour (0–23), where the build can tell.
fn local_hour() -> Option<i32> {
    #[cfg(all(feature = "tui", unix))]
    {
        let mut t: libc::time_t = 0;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            libc::time(&mut t);
            !libc::localtime_r(&t, &mut tm).is_null()
        };
        if ok {
            return Some(tm.tm_hour);
        }
    }
    None
}

fn greeting() -> &'static str {
    let Some(hour) = local_hour() else { return "Hello" };
    match hour {
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        18..=22 => "Good evening",
        _ => "Up late",
    }
}

/// The welcome screen. A framed panel on wide terminals (the mark, model and
/// folder on the left; tools and skills on the right), the mark with a few lines
/// beside it on medium ones, and one plain line without the rich chat
/// (pipes, logs, `PAGURUS_PLAIN`) or below 70 columns.
pub fn welcome(home: &Path, info: &Info, rich: bool, width: usize, color: bool) -> String {
    let version = crate::util::version();
    let (model, learning) = (info.model, info.learning);
    if !rich || width < MARK_W + 30 {
        return format!("pagurus {version} · {model} · learning: {learning} · /help");
    }
    let st = |code: &str, s: &str| if color { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() };
    let q = quote(home);
    let after = format!(
        "  {}. {}\n  {} {}\n",
        greeting(),
        st("3", &fit(&format!("“{q}”"), width.saturating_sub(24))),
        st("2", "✦ Tip:"),
        st("2", &fit(tip(), width.saturating_sub(12)))
    );
    if width < 96 {
        let room = width.saturating_sub(MARK_W + 4).max(20);
        let f = |s: &str| fit(s, room);
        let text = [
            format!("{} {}", st("1", "pagurus"), st("2", &fit(version, room.saturating_sub(8)))),
            st("2", &f(&format!("{model} · learning: {learning}"))),
            st("2", &f(&info.cwd)),
            String::new(),
            st("2", &f(&format!("{} tools · {} skills · /help", info.tools.len(), info.skills.len()))),
        ];
        let mark = mark_lines(color);
        let top = (mark.len().saturating_sub(text.len()) + 1) / 2;
        let mut out = String::from("\n");
        for (i, m) in mark.iter().enumerate() {
            let t = i.checked_sub(top).and_then(|j| text.get(j)).map_or("", String::as_str);
            out.push_str(&format!("  {m}  {t}\n"));
        }
        return out + "\n" + &after + "\n";
    }

    // the panel
    let w = width.min(116);
    let inner = w - 2;
    let rw = inner - 2 - MARK_W - 4 - 2; // right column
    let mut left = mark_lines(color);
    left.push(String::new());
    left.push(st("1", &fit(model, MARK_W)));
    left.push(st("2", &format!("learning: {learning}")));
    left.push(st("2", &fit(&info.cwd, MARK_W)));

    let mut right = vec![String::new(), st("1", "Tools")];
    let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
    for t in &info.tools {
        let g = tool_group(t).0;
        match groups.iter_mut().find(|(n, _)| *n == g) {
            Some((_, v)) => v.push(t.clone()),
            None => groups.push((g, vec![t.clone()])),
        }
    }
    let order = ["files", "shell", "web", "memory", "skills", "team", "art", "mcp", "other"];
    groups.sort_by_key(|(g, _)| order.iter().position(|o| o == g).unwrap_or(99));
    for (g, names) in &groups {
        let body = pack(names, rw - 9, 1).into_iter().next().unwrap_or_default();
        right.push(format!("{} {}", st("2", &format!("{g:<8}")), body));
    }
    right.push(String::new());
    right.push(st("1", "Skills"));
    if info.skills.is_empty() {
        right.push(st("2", "none yet: pagurus writes them as it learns"));
    } else {
        right.extend(pack(&info.skills, rw, 5));
    }
    right.push(String::new());
    right.push(st("2", &format!("{} tools · {} skills · /help for commands", info.tools.len(), info.skills.len())));

    let b = |s: &str| st("2", s);
    let title = format!(" pagurus {version} ");
    let mut out = String::from("\n");
    out += &format!(
        "{}{}{}\n",
        b("╭─"),
        st("1", &title),
        b(&format!("{}╮", "─".repeat(inner.saturating_sub(1 + vis(&title)))))
    );
    let rows = left.len().max(right.len());
    for i in 0..rows {
        let l = left.get(i).map_or("", String::as_str);
        let r = right.get(i).map_or("", String::as_str);
        let row = format!("  {}    {}", pad(l, MARK_W), pad(r, rw));
        out += &format!("{}{}{}\n", b("│"), pad(&row, inner), b("│"));
    }
    out += &b(&format!("╰{}╯", "─".repeat(inner)));
    out + "\n" + &after + "\n"
}

/// The line when the chat ends.
pub fn goodbye() -> &'static str {
    const BYE: &[&str] = &[
        "Shell closed. See you at the next tide.",
        "Back to the rocks. Until next time.",
        "Scuttling off. Bye for now.",
    ];
    BYE[pick(BYE.len(), 3)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_rows_are_whole_cells() {
        for row in MARK {
            assert_eq!(row.chars().count(), MARK_W);
            assert!(row.chars().all(|c| ('\u{2800}'..='\u{28FF}').contains(&c)));
        }
        assert!(mark_lines(false).iter().all(|l| !l.contains('\x1b')));
    }

    #[test]
    fn own_quotes_join_the_pool() {
        let dir = std::env::temp_dir().join(format!("pagurus-quotes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("quotes.txt"), "# mine\n\nMine only.\n").unwrap();
        let all = quotes(&dir);
        assert_eq!(all.len(), QUOTES.len() + 1);
        assert_eq!(all.last().unwrap(), "Mine only.");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn info() -> Info<'static> {
        Info {
            model: "m",
            learning: "auto",
            cwd: "~/x".into(),
            tools: ["read_file", "shell", "web_search", "memory", "mcp__gh__issues"].map(String::from).to_vec(),
            skills: (0..40).map(|i| format!("skill-{i}")).collect(),
        }
    }

    #[test]
    fn plain_and_narrow_stay_one_line() {
        let home = Path::new("/nonexistent");
        assert_eq!(welcome(home, &info(), false, 200, true).lines().count(), 1);
        assert_eq!(welcome(home, &info(), true, 30, true).lines().count(), 1);
        for width in [70, 80, 95] {
            let medium = welcome(home, &info(), true, width, false);
            assert!(medium.contains("pagurus") && medium.contains("learning: auto"));
            assert!(!medium.contains('\x1b'));
            assert!(medium.lines().all(|l| vis(l) <= width), "a line runs past {width} columns");
        }
    }

    #[test]
    fn the_panel_is_a_closed_box() {
        let home = Path::new("/nonexistent");
        for width in [96, 120, 200] {
            let out = welcome(home, &info(), true, width, true);
            let boxed: Vec<&str> = out.lines().filter(|l| l.contains('│') || l.contains('╭') || l.contains('╰')).collect();
            let w = vis(boxed[0]);
            assert!(w <= width, "{w} > {width}");
            assert!(boxed.iter().all(|l| vis(l) == w), "rows differ in width at {width}");
            assert!(out.contains("+") && out.contains("more"), "skills are cut short with +N more");
            assert!(out.contains("mcp") && out.contains("files"));
        }
    }

    #[test]
    fn packing_keeps_to_the_width() {
        let names: Vec<String> = (0..30).map(|i| format!("name{i}")).collect();
        let lines = pack(&names, 30, 2);
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| vis(l) <= 30), "{lines:?}");
        assert!(lines[1].ends_with("more"));
        assert_eq!(pack(&names[..2], 30, 2), vec!["name0, name1".to_string()]);
    }
}
