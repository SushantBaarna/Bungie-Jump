//! Asynchronous waits. Never block the UI thread or overlap two UIA probes.
use crate::controls::{UiNode, UiSnapshot, UiaEngine};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

enum Condition {
    Delay,
    Labels(Vec<String>, bool),
    Change(UiNode, String),
    Navigation(String),
    Text(String),
    Focus(String),
    Window(String),
}
fn is_clock_token(t: &str) -> bool {
    let clean = t.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != ':');
    let parts: Vec<_> = clean.split(':').collect();
    (2..=3).contains(&parts.len())
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 2 && p.bytes().all(|b| b.is_ascii_digit()))
}

fn is_number_token(t: &str) -> bool {
    let clean = t.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | '.' | '·'));
    !clean.is_empty()
        && clean.bytes().any(|b| b.is_ascii_digit())
        && clean
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b',' | b'.'))
}

fn is_percent_token(t: &str) -> bool {
    let clean = t.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | '·'));
    clean
        .strip_suffix('%')
        .is_some_and(is_number_token)
}

fn is_compact_rel_time(t: &str) -> bool {
    let clean = t.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    let low = clean.to_ascii_lowercase();
    for suffix in ["ms", "s", "sec", "secs", "m", "min", "mins", "h", "hr", "hrs"] {
        if let Some(num) = low.strip_suffix(suffix) {
            if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

/// Normalizes volatile live UI text (clocks, playback timers, ARIA media durations,
/// download percentages, transfer speeds, relative timestamps, and live viewer counters)
/// so adaptive settling does not stall on continuously updating chrome.
pub(crate) fn stable_label(label: &str) -> String {
    let label = label.trim();
    if label.is_empty() {
        return String::new();
    }
    let time = label
        .strip_suffix(" AM")
        .or_else(|| label.strip_suffix(" PM"))
        .unwrap_or(label);
    if time.split('/').all(|p| is_clock_token(p.trim())) {
        return "<timer>".into();
    }

    let raw_tokens: Vec<&str> = label.split_whitespace().collect();
    let mut out: Vec<&str> = Vec::with_capacity(raw_tokens.len());
    let mut i = 0;
    while i < raw_tokens.len() {
        let tok = raw_tokens[i];
        let low = tok
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '/' && c != '%')
            .to_ascii_lowercase();

        if is_clock_token(tok) {
            out.push("<timer>");
            // Skip trailing AM/PM attached to a clock
            if raw_tokens
                .get(i + 1)
                .is_some_and(|n| matches!(n.to_ascii_uppercase().as_str(), "AM" | "PM"))
            {
                i += 1;
            }
        } else if is_percent_token(tok) {
            out.push("<pct>");
        } else if is_number_token(tok) {
            let next_low = raw_tokens
                .get(i + 1)
                .map(|n| {
                    n.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '/')
                        .to_ascii_lowercase()
                })
                .unwrap_or_default();
            if matches!(
                next_low.as_str(),
                "second"
                    | "seconds"
                    | "sec"
                    | "secs"
                    | "minute"
                    | "minutes"
                    | "min"
                    | "mins"
                    | "hour"
                    | "hours"
                    | "hr"
                    | "hrs"
            ) {
                out.push("<dur>");
                i += 1;
                if raw_tokens.get(i + 1).is_some_and(|n| {
                    matches!(
                        n.trim_matches(|c: char| !c.is_ascii_alphanumeric())
                            .to_ascii_lowercase()
                            .as_str(),
                        "ago" | "remaining" | "left"
                    )
                }) {
                    i += 1;
                }
            } else if matches!(
                next_low.as_str(),
                "b/s" | "kb/s" | "mb/s" | "gb/s" | "kbps" | "mbps" | "gbps"
            ) {
                out.push("<rate>");
                i += 1;
            } else if matches!(
                next_low.as_str(),
                "watching" | "viewers" | "views" | "listening" | "online" | "likes"
            ) {
                out.push("<count>");
                out.push(raw_tokens[i + 1]);
                i += 1;
            } else {
                out.push(tok);
            }
        } else if is_compact_rel_time(tok)
            && raw_tokens.get(i + 1).is_some_and(|n| {
                matches!(
                    n.trim_matches(|c: char| !c.is_ascii_alphanumeric())
                        .to_ascii_lowercase()
                        .as_str(),
                    "ago" | "remaining" | "left"
                )
            })
        {
            out.push("<dur>");
            i += 1;
        } else if low == "just"
            && raw_tokens
                .get(i + 1)
                .is_some_and(|n| n.eq_ignore_ascii_case("now"))
        {
            out.push("<dur>");
            i += 1;
        } else {
            out.push(tok);
        }
        i += 1;
    }
    out.join(" ")
}

fn signature(s: &UiSnapshot) -> String {
    format!(
        "{}:{}:{:?}",
        s.window.hwnd,
        stable_label(&s.window.title),
        s.nodes
            .iter()
            .filter(|n| n.role != "slider")
            .map(|n| (&n.role, stable_label(&n.name), n.is_enabled))
            .collect::<Vec<_>>()
    )
}
fn value(n: &UiNode) -> String {
    n.value
        .clone()
        .or_else(|| n.state.clone())
        .unwrap_or_else(|| n.name.clone())
}
fn same(a: &UiNode, b: &UiNode) -> bool {
    !b.is_protected
        && a.role == b.role
        && if a.automation_id.is_empty() {
            a.name == b.name && a.rect == b.rect
        } else {
            a.automation_id == b.automation_id
        }
}
pub fn bindings_changed(old: Option<&UiSnapshot>, new: &UiSnapshot, id: &str) -> bool {
    let Some(old) = old else { return true };
    let node = |s: &UiSnapshot| s.nodes.iter().find(|n| n.id == id).cloned();
    old.window.hwnd != new.window.hwnd
        || old.window.pid != new.window.pid
        || !matches!((node(old),node(new)),(Some(a),Some(b)) if same(&a,&b)&&a.name==b.name)
}
pub struct Wait {
    condition: Condition,
    paused_at: Option<Instant>,
    deadline: Instant,
    next: Instant,
    bound: Option<(isize, u32)>,
    last: Option<String>,
    last_epoch: (u64, u64),
    poll_interval_ms: u64,
    pub latest: Option<UiSnapshot>,
    rx: Option<mpsc::Receiver<Result<UiSnapshot>>>,
    pub label: String,
}
pub enum Poll {
    Pending,
    Ready(Option<UiSnapshot>),
    Timeout(Option<UiSnapshot>),
}
impl Wait {
    pub fn new(args: &Value, old: Option<&UiSnapshot>) -> Result<Self> {
        let mut fields = [
            "wait_for",
            "wait_gone",
            "watch_id",
            "expect_text",
            "expect_focus",
            "expect_window",
        ]
        .into_iter()
        .filter(|k| args.get(*k).is_some());
        let Some(field) = fields.next() else {
            ensure!(
                args.get("ms").is_some() || args.as_object().is_some_and(|o| o.is_empty()),
                "Unknown wait condition"
            );
            let ms = args["ms"].as_u64().unwrap_or(400).min(2500);
            return Ok(Self::build(
                Condition::Delay,
                None,
                ms,
                format!("Delay {ms} ms"),
            ));
        };
        ensure!(fields.next().is_none(), "Specify one wait condition");
        let text = args[field].as_str().context("Expected wait string")?.trim();
        ensure!(
            !text.is_empty() && text.len() <= 256,
            "Invalid wait condition"
        );
        let condition = if field == "watch_id" {
            let node = old
                .and_then(|s| s.nodes.iter().find(|n| n.id == text && !n.is_protected))
                .context("Missing watch target")?;
            Condition::Change(
                node.clone(),
                args["baseline"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value(node)),
            )
        } else if field == "expect_text" {
            Condition::Text(text.into())
        } else if field == "expect_focus" {
            Condition::Focus(text.into())
        } else if field == "expect_window" {
            Condition::Window(text.to_lowercase())
        } else {
            let labels: Vec<_> = text
                .split('|')
                .map(|x| x.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            ensure!(!labels.is_empty(), "Missing label");
            Condition::Labels(labels, field == "wait_gone")
        };
        let timeout = args["timeout_ms"]
            .as_u64()
            .unwrap_or(8000)
            .clamp(500, 30000);
        Ok(Self::build(
            condition,
            old,
            timeout,
            format!("{field} {text}"),
        ))
    }
    pub fn navigation(old: Option<&UiSnapshot>) -> Self {
        Self::build(
            Condition::Navigation(old.map(signature).unwrap_or_default()),
            None,
            6000,
            "Waiting for navigation".into(),
        )
    }
    fn build(condition: Condition, old: Option<&UiSnapshot>, ms: u64, label: String) -> Self {
        let now = Instant::now();
        Self {
            condition,
            paused_at: None,
            deadline: now + Duration::from_millis(ms),
            next: now,
            bound: old
                .map(|s| (s.window.hwnd, s.window.pid))
                .filter(|(h, _)| *h != 0),
            last: None,
            last_epoch: crate::controls::desktop_epoch(),
            poll_interval_ms: 100,
            latest: None,
            rx: None,
            label,
        }
    }
    pub fn pause(&mut self, paused: bool) {
        if paused {
            self.paused_at = Some(Instant::now());
        } else if let Some(start) = self.paused_at.take() {
            self.deadline += start.elapsed();
            self.last = None;
            self.rx = None;
        }
    }
    fn matches(&mut self, s: &UiSnapshot) -> bool {
        if s.nodes.is_empty() {
            self.last = None;
            return false;
        }
        let key = match &self.condition {
            Condition::Delay => return true,
            Condition::Labels(labels, gone) => {
                let found = s.nodes.iter().filter(|n| !n.is_protected).find(|n| {
                    let name = n.name.trim().to_lowercase();
                    labels.iter().any(|q| name == *q)
                });
                if (*gone && s.truncated) || found.is_some() == *gone {
                    self.last = None;
                    return false;
                }
                found.map(|n| n.name.clone()).unwrap_or_default()
            }
            Condition::Change(node, base) => {
                let mut hits = s.nodes.iter().filter(|n| same(node, n));
                let Some(n) = hits.next() else {
                    self.last = None;
                    return false;
                };
                if hits.next().is_some() || value(n) == *base {
                    self.last = None;
                    return false;
                }
                value(n)
            }
            Condition::Window(title) => {
                if !s.window.title.to_lowercase().contains(title) {
                    self.last = None;
                    return false;
                }
                format!("{}:{}", s.window.hwnd, s.window.title)
            }
            Condition::Text(q) | Condition::Focus(q) => {
                let focus = matches!(self.condition, Condition::Focus(_));
                let hit = s.nodes.iter().filter(|n| !n.is_protected).find(|n| {
                    if focus {
                        n.has_focus && n.name.eq_ignore_ascii_case(q)
                    } else {
                        n.name == *q || n.value.as_ref() == Some(q)
                    }
                });
                let Some(n) = hit else {
                    self.last = None;
                    return false;
                };
                format!("{}:{}", s.window.hwnd, n.id)
            }
            Condition::Navigation(before) => {
                let key = signature(s);
                if &key == before {
                    self.last = None;
                    return false;
                }
                key
            }
        };
        let stable = self.last.as_ref() == Some(&key);
        self.last = Some(key);
        stable
    }
    pub fn poll(&mut self, hwnd: isize, excluded: &[String]) -> Result<Poll> {
        let now = Instant::now();
        if matches!(self.condition, Condition::Delay) {
            return Ok(if now >= self.deadline {
                Poll::Ready(None)
            } else {
                Poll::Pending
            });
        }
        if let Some((h, _)) = self.bound {
            ensure!(hwnd == h, "Window changed during wait")
        }
        if now >= self.deadline {
            return Ok(Poll::Timeout(self.latest.take()));
        }
        if let Some(rx) = &self.rx {
            let result = match rx.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => return Ok(Poll::Pending),
                Err(_) => anyhow::bail!("UI Automation disconnected"),
            };
            self.rx = None;
            let epoch = crate::controls::desktop_epoch();
            if epoch != self.last_epoch {
                self.last_epoch = epoch;
                self.poll_interval_ms = 100;
            } else {
                self.poll_interval_ms = (self.poll_interval_ms + 30).min(240);
            }
            self.next = now + Duration::from_millis(self.poll_interval_ms);
            if let Ok(s) = result {
                if s.window.hwnd != hwnd || s.window.pid == 0 {
                    self.last = None;
                    return Ok(Poll::Pending);
                }
                if let Some((_, pid)) = self.bound {
                    ensure!(s.window.pid == pid, "Window replaced during wait")
                }
                ensure!(
                    !crate::gate::is_app_excluded(
                        excluded,
                        &s.window.process_name,
                        &s.window.title
                    ),
                    "Excluded window during wait"
                );
                if self.matches(&s) {
                    return Ok(Poll::Ready(Some(s)));
                }
                self.latest = Some(s);
            } else {
                self.last = None;
            }
        } else if hwnd != 0 {
            let epoch = crate::controls::desktop_epoch();
            if epoch != self.last_epoch {
                self.last_epoch = epoch;
                self.poll_interval_ms = 100;
                self.next = now;
            }
            if now >= self.next {
                self.rx = Some(UiaEngine::global().snapshot_async(Some(hwnd), 75)?);
            }
        }
        Ok(Poll::Pending)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn snap(name: &str) -> UiSnapshot {
        UiSnapshot {
            nodes: vec![UiNode {
                id: "e1".into(),
                name: name.into(),
                role: "edit".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }
    #[test]
    fn assertions_and_timers() {
        let mut s = snap("Editor");
        s.window.title = "New - Notepad".into();
        s.nodes[0].value = Some("hello".into());
        s.nodes[0].has_focus = true;
        for args in [
            json!({"expect_text":"hello"}),
            json!({"expect_focus":"Editor"}),
            json!({"expect_window":"Notepad"}),
        ] {
            let mut w = Wait::new(&args, None).unwrap();
            assert!(!w.matches(&s) && w.matches(&s));
        }
        s.nodes[0].is_protected = true;
        let mut w = Wait::new(&json!({"expect_text":"hello"}), None).unwrap();
        assert!(!w.matches(&s) && !w.matches(&s));
        assert_eq!(
            signature(&snap("01:34 / 02:30")),
            signature(&snap("01:35 / 02:30"))
        );
        assert_eq!(
            signature(&snap("1 minute 23 seconds of 12 minutes 45 seconds")),
            signature(&snap("1 minute 24 seconds of 12 minutes 45 seconds"))
        );
        assert_eq!(
            signature(&snap("Downloading 42% (1.2 MB/s) - 3 minutes remaining")),
            signature(&snap("Downloading 43% (1.8 MB/s) - 2 minutes remaining"))
        );
        assert_eq!(
            signature(&snap("1,234 watching · 2m ago")),
            signature(&snap("1,289 watching · 3m ago"))
        );
        assert_ne!(signature(&snap("Save")), signature(&snap("Saved")));
        assert_ne!(signature(&snap("Play")), signature(&snap("Pause")));
    }
    #[test]
    fn labels_and_absence_need_two_valid_samples() {
        let mut w = Wait::new(&json!({"wait_for":"Save|Retry"}), None).unwrap();
        assert!(!w.matches(&snap("Save as")));
        assert!(!w.matches(&snap("retry")));
        assert!(w.matches(&snap("retry")));
        let mut w = Wait::new(&json!({"wait_gone":"Loading"}), None).unwrap();
        assert!(!w.matches(&UiSnapshot::default()));
        let mut partial = snap("Done");
        partial.truncated = true;
        assert!(!w.matches(&partial));
        assert!(!w.matches(&partial));
        assert!(!w.matches(&snap("Loading")));
        assert!(!w.matches(&snap("Done")));
        assert!(w.matches(&snap("Done")));
    }
    #[test]
    fn value_change_requires_same_control() {
        let mut s = snap("Count");
        let mut w = Wait::new(&json!({"watch_id":"e1"}), Some(&s)).unwrap();
        assert!(!w.matches(&snap("Wrong")));
        assert!(!w.matches(&s));
        s.nodes[0].value = Some("2".into());
        assert!(!w.matches(&s));
        assert!(w.matches(&s));
    }
    #[test]
    fn navigation_and_deadlines() {
        let s = snap("A");
        let mut w = Wait::navigation(Some(&s));
        assert!(!w.matches(&s));
        assert!(!w.matches(&snap("B")));
        assert!(w.matches(&snap("B")));
        w.deadline = Instant::now();
        assert!(matches!(w.poll(0, &[]).unwrap(), Poll::Timeout(_)));
        assert!(matches!(
            Wait::new(&json!({"ms":0}), None)
                .unwrap()
                .poll(0, &[])
                .unwrap(),
            Poll::Ready(None)
        ));
    }
}
