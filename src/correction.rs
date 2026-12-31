//! Only correct command targets, never search terms or dictated content.
use crate::{
    controls::{self, UiSnapshot},
    desktop::Target,
    speech::Settings,
};
use std::{collections::BTreeMap, time::Duration};
#[derive(Default)]
pub struct Context {
    apps: Vec<String>,
    labels: Vec<String>,
    tabs: Vec<String>,
}
fn key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<_> = b.chars().collect();
    let mut row: Vec<_> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, &y) in b.iter().enumerate() {
            let prev = row[j + 1];
            row[j + 1] = (diag + usize::from(x != y)).min(prev + 1).min(row[j] + 1);
            diag = prev;
        }
    }
    row[b.len()]
}
fn closest<'a>(raw: &str, candidates: impl Iterator<Item = &'a str>) -> Option<(&'a str, bool)> {
    if raw.chars().any(|c| !c.is_alphabetic() && c != ' ') || raw.len() > 72 {
        return None;
    }
    let query = key(raw);
    let limit = match query.chars().count() {
        0..=4 => 0,
        5..=9 => 1,
        _ => 2,
    };
    let mut ranked = BTreeMap::new();
    for c in candidates {
        if c.is_empty() || c.len() > 72 || c.chars().any(|v| !v.is_alphabetic() && v != ' ') {
            continue;
        }
        let name = key(c);
        if name.is_empty() || name.len().abs_diff(query.len()) > limit {
            continue;
        }
        let cost = distance(&query, &name);
        if cost <= limit {
            ranked.entry((cost, name)).or_insert(c);
        }
    }
    let mut it = ranked.into_iter();
    let ((score, _), candidate) = it.next()?;
    if it.next().is_some_and(|((s, _), _)| s == score) {
        return None;
    }
    Some((candidate, score > 0))
}
fn parts(s: &str) -> Option<(&str, &str, &str)> {
    let text = s.trim();
    let low = text.to_ascii_lowercase();
    let mut offset = 0;
    for p in ["hey bungie ", "could you ", "can you ", "please "] {
        if low[offset..].starts_with(p) {
            offset += p.len()
        }
    }
    let verb = [
        "open ",
        "launch ",
        "start ",
        "switch to ",
        "focus ",
        "click on ",
        "click ",
        "select ",
        "highlight ",
    ]
    .into_iter()
    .find(|p| low[offset..].starts_with(p))?;
    let start = offset + verb.len();
    let end = [" and ", " then ", ", "]
        .iter()
        .filter_map(|p| low[start..].find(p))
        .min()
        .map_or(text.len(), |n| start + n);
    let end = text[..end]
        .trim_end_matches(['.', ',', '?', '!', ' '])
        .len();
    if end <= start {
        return None;
    }
    Some((&text[..start], &text[start..end], &text[end..]))
}
fn app(prefix: &str) -> bool {
    ["open ", "launch ", "start "]
        .iter()
        .any(|v| prefix.to_ascii_lowercase().ends_with(v))
}
impl Context {
    pub fn collect(cfg: &Settings, target: &Target, text: &str) -> Self {
        let mut ctx = Self::default();
        if !cfg.context_correction || !cfg.accuracy {
            return ctx;
        }
        let Some((prefix, _, _)) = parts(text) else {
            return ctx;
        };
        if app(prefix) {
            ctx.apps = controls::catalog().keys().cloned().collect();
            ctx.apps.extend(cfg.vocabulary.lines().map(|line| {
                line.split_once('=')
                    .map_or(line, |(_, v)| v)
                    .trim()
                    .to_string()
            }));
            ctx.apps.extend(
                [
                    "LinkedIn",
                    "Codex",
                    "WhatsApp",
                    "OpenAI",
                    "Excalidraw",
                    "Calculator",
                    "Notepad",
                    "File Explorer",
                    "Paint",
                    "YouTube",
                    "Gmail",
                    "GitHub",
                    "Google",
                    "ChatGPT",
                    "Spotify",
                    "Chrome",
                    "Edge",
                    "VS Code",
                    "Rider",
                    "Downloads",
                    "Documents",
                ]
                .map(String::from),
            );
            return ctx;
        }
        if target.id == 0
            || crate::gate::is_app_excluded(&cfg.excluded_apps, &target.process_name, &target.title)
        {
            return ctx;
        }
        ctx.tabs
            .extend(target.title.split(" - ").map(|s| s.trim().to_string()));
        if let Ok(rx) = controls::UiaEngine::global().context_labels(target.id) {
            if let Ok(Ok(s)) = rx.recv_timeout(Duration::from_millis(200)) {
                if s.window.hwnd == target.id
                    && s.window.pid == target.pid
                    && !crate::gate::is_app_excluded(
                        &cfg.excluded_apps,
                        &s.window.process_name,
                        &s.window.title,
                    )
                {
                    ctx.read(&s);
                }
            }
        }
        ctx
    }
    fn read(&mut self, s: &UiSnapshot) {
        for n in &s.nodes {
            if n.is_protected || !n.is_enabled || !n.is_interactive() || n.role == "edit" {
                continue;
            }
            if n.role == "tab" {
                self.tabs.push(n.name.clone())
            }
            self.labels.push(n.name.clone());
        }
    }
    pub fn correct(&self, cfg: &Settings, raw: &str) -> (String, bool) {
        let original = cfg.correct(raw);
        if !cfg.context_correction
            || !cfg.accuracy
            || cfg.aliases.contains_key(&Settings::phrase(raw))
        {
            return (original, false);
        }
        let Some((prefix, name, tail)) = parts(raw) else {
            return (original, false);
        };
        let low = prefix.to_ascii_lowercase();
        if app(prefix) && name.chars().all(|ch| ch.is_alphabetic() || ch == ' ') {
            let entries = cfg
                .vocabulary
                .lines()
                .filter_map(|v| v.split_once('='))
                .chain([
                    ("get hub", "GitHub"),
                    ("x cali draw", "Excalidraw"),
                    ("ex cali draw", "Excalidraw"),
                    ("code ex", "Codex"),
                    ("chat gee pee tee", "ChatGPT"),
                    ("you tub", "YouTube"),
                    ("what's app", "WhatsApp"),
                    ("note pad", "Notepad"),
                    ("vee ess code", "VS Code"),
                    ("visual studio code", "VS Code"),
                ]);
            for (heard, actual) in entries {
                let actual = actual.trim();
                if heard.trim().eq_ignore_ascii_case(name)
                    && !actual.is_empty()
                    && actual.len() <= 72
                    && actual.chars().all(|c| c.is_alphabetic() || c == ' ')
                    && !actual.to_ascii_lowercase().contains(" then ")
                    && !actual.to_ascii_lowercase().contains(" and ")
                {
                    return (format!("{prefix}{actual}{tail}"), key(name) != key(actual));
                }
            }
        }
        let candidates = if app(prefix) {
            &self.apps
        } else if low.ends_with("focus ") || low.ends_with("switch to ") {
            &self.tabs
        } else {
            &self.labels
        };
        let Some((exact, fuzzy)) = closest(name, candidates.iter().map(String::as_str)) else {
            return (original, false);
        };
        if name.eq_ignore_ascii_case(exact) {
            return (original, false);
        }
        (format!("{prefix}{exact}{tail}"), fuzzy)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn ctx() -> Context {
        Context {
            apps: vec!["YouTube".into(), "Google Chrome".into(), "Notepad".into()],
            labels: vec!["Settings".into()],
            tabs: vec!["Calendar".into()],
        }
    }
    #[test]
    fn only_changes_the_target() {
        let c = ctx();
        let s = Settings::default();
        assert_eq!(
            c.correct(&s, "Open you tube and search for You Tub clips."),
            ("Open YouTube and search for You Tub clips.".into(), false)
        );
        assert_eq!(
            c.correct(&s, "Open Gogle Chrome."),
            ("Open Google Chrome.".into(), true)
        );
        assert_eq!(c.correct(&s, "Click Setings").0, "Click Settings");
        assert_eq!(c.correct(&s, "Switch to Calender").0, "Switch to Calendar");
        for raw in [
            "Type Open Gogle Chrome",
            "Take a note open you tube",
            "Search Google for Setings",
            "Click number 12",
            "Click Send",
            "Open \"notepadd\"",
            "open file-23",
        ] {
            assert_eq!(c.correct(&s, raw).0, raw)
        }
    }
    #[test]
    fn personal_names_do_not_rewrite_payloads() {
        let mut cfg = Settings::default();
        cfg.vocabulary = "pie charm = PyCharm".into();
        let c = ctx();
        assert_eq!(
            c.correct(&cfg, "Open pie charm then type pie charm"),
            ("Open PyCharm then type pie charm".into(), true)
        );
        assert_eq!(c.correct(&cfg, "Open get hub").0, "Open GitHub");
        assert_eq!(c.correct(&cfg, "Type get hub").0, "Type get hub");
        cfg.context_correction = false;
        assert_eq!(c.correct(&cfg, "Open get hub").0, "Open get hub");
    }
    #[test]
    fn ambiguity_and_aliases() {
        assert!(closest("prefers", ["preferx", "preferz"].into_iter()).is_none());
        let mut s = Settings::default();
        s.aliases
            .insert("open notepadd".into(), "Open Paint".into());
        assert_eq!(ctx().correct(&s, "Open Notepadd.").0, "Open Paint");
    }
}
