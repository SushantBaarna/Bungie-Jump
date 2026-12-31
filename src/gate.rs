use crate::controls::{UiNode, UiSnapshot};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::Instant;

const CONSEQUENTIAL_WORDS: &[&str] = &[
    "delete",
    "remove",
    "erase",
    "format",
    "destroy",
    "wipe",
    "uninstall",
    "send",
    "post",
    "publish",
    "tweet",
    "reply",
    "submit",
    "pay",
    "purchase",
    "buy",
    "checkout",
    "order",
    "transfer",
    "confirm payment",
    "sign out",
    "log out",
    "deactivate",
    "close account",
];

const SHELL_APPS: &[&str] = &[
    "cmd",
    "powershell",
    "pwsh",
    "wscript",
    "cscript",
    "mshta",
    "regedit",
    "bash",
    "sh",
    "zsh",
    "wsl",
    "rundll32",
    "certutil",
];

const EXECUTABLE_EXTS: &[&str] = &[
    ".exe", ".bat", ".cmd", ".com", ".msi", ".ps1", ".vbs", ".js", ".reg", ".sh",
];

const SENSITIVE_PATHS: &[&str] = &[
    "bungiejumprust/",
    "/.ssh/",
    "/.aws/",
    "/.gnupg/",
    "/.env",
    "/.npmrc",
    "/.pypirc",
    "id_rsa",
    "id_ed25519",
    "credentials",
    "secret",
    "token.json",
];

pub fn default_excluded_apps() -> Vec<String> {
    vec![
        "1password.exe".into(),
        "bitwarden.exe".into(),
        "keepass.exe".into(),
        "keepassxc.exe".into(),
        "credentialuibroker.exe".into(),
    ]
}

pub fn is_app_excluded(excluded: &[String], process_name: &str, title: &str) -> bool {
    let proc = process_name.to_ascii_lowercase();
    let tit = title.to_ascii_lowercase();
    excluded.iter().any(|item| {
        let k = item.trim().to_ascii_lowercase();
        !k.is_empty() && (proc == k || proc.contains(&k) || tit.contains(&k))
    })
}

pub fn is_consequential_label(label: &str) -> bool {
    let low = label.trim().to_ascii_lowercase();
    !low.is_empty()
        && CONSEQUENTIAL_WORDS
            .iter()
            .any(|w| low == *w || low.contains(w))
}

pub fn is_navigation_tool(tool: &str) -> bool {
    matches!(
        tool,
        "open_url" | "open_app" | "open_path" | "focus_window" | "switch_tab"
    )
}

fn is_shell_app(app: &str) -> bool {
    let stem = app
        .trim()
        .trim_matches('"')
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let stem = stem.strip_suffix(".exe").unwrap_or(&stem);
    SHELL_APPS.contains(&stem)
}

fn is_executable_path(raw: &str) -> bool {
    let low = raw.trim().trim_matches('"').to_ascii_lowercase();
    EXECUTABLE_EXTS.iter().any(|e| low.ends_with(e))
}

fn is_sensitive_path(raw: &str) -> bool {
    let norm = raw
        .trim()
        .trim_matches('"')
        .replace('\\', "/")
        .to_ascii_lowercase();
    SENSITIVE_PATHS.iter().any(|p| norm.contains(p))
}

fn find_target_node<'a>(args: &Value, snap: Option<&'a UiSnapshot>) -> Option<&'a UiNode> {
    let s = snap?;
    if let Some(id) = args.get("id").and_then(Value::as_str) {
        if let Some(n) = s.nodes.iter().find(|n| n.id == id) {
            return Some(n);
        }
    }
    if let Some(name) = args.get("name").and_then(Value::as_str) {
        if let Some(n) = s
            .nodes
            .iter()
            .find(|n| n.name.eq_ignore_ascii_case(name.trim()))
        {
            return Some(n);
        }
    }
    if let (Some(x), Some(y)) = (args.get("x").and_then(Value::as_i64), args.get("y").and_then(Value::as_i64)) {
        return s
            .nodes
            .iter()
            .filter(|n| n.rect.contains_point(x as i32, y as i32))
            .min_by_key(|n| n.rect.area());
    }
    None
}

/// Resolves the REAL target control under `id`, `name`, `(x,y)`, or `#N` and returns
/// `Some(label)` whenever explicit human confirmation is required.
pub fn approval_label(
    tool: &str,
    args: &Value,
    snap: Option<&UiSnapshot>,
    som_label: Option<&str>,
) -> Option<String> {
    match tool {
        "wait"
        | "inspect"
        | "screenshot"
        | "scroll"
        | "annotate_screen"
        | "clear_annotations"
        | "show_numbers"
        | "hide_numbers"
        | "app_control"
        | "focus_window"
        | "switch_tab"
        | "list_windows"
        | "done"
        | "answer"
        | "ask"
        | "note"
        | "draw_strokes" => None,

        "click_number" => som_label
            .filter(|l| is_consequential_label(l))
            .map(|l| format!("Click numbered control \"{l}\"")),

        "click" | "toggle" | "select" | "expand" => {
            if let Some(node) = find_target_node(args, snap) {
                if node.is_protected {
                    return Some(format!("Protected password field \"{}\"", node.name));
                }
                if node.role == "edit" {
                    return None;
                }
                if is_consequential_label(&node.name) {
                    return Some(format!("{tool} \"{}\"", node.name));
                }
            }
            if let Some(name) = args.get("name").and_then(Value::as_str) {
                if is_consequential_label(name) {
                    return Some(format!("{tool} \"{name}\""));
                }
            }
            None
        }

        "type_text" => {
            if args["dictated"]==true{
                return Some(format!("Type into the selected window: {}",args["text"].as_str().unwrap_or("")));
            }
            let enters = args["press_enter"] == true
                || args["pressEnter"] == true
                || args["text"].as_str().is_some_and(|t| t.contains('\n'));
            if !enters {
                return None;
            }
            let focused_label = snap
                .and_then(|s| s.nodes.iter().find(|n| n.has_focus).map(|n| n.name.as_str()))
                .or_else(|| snap.map(|s| s.window.title.as_str()))
                .unwrap_or("");
            let low = focused_label.to_ascii_lowercase();
            if ["whatsapp", "slack", "discord", "teams", "mail", "message", "chat", "compose"]
                .iter()
                .any(|k| low.contains(k))
            {
                return Some(format!("Send message via Enter in \"{focused_label}\""));
            }
            None
        }

        "hotkey" | "key" => {
            let keys = args["keys"].as_str().unwrap_or("").to_ascii_lowercase();
            if matches!(
                keys.as_str(),
                "ctrl+enter" | "ctrl+return" | "shift+delete" | "shift+del"
            ) {
                return Some(format!("Send shortcut \"{keys}\""));
            }
            None
        }

        "open_url" => {
            let url = args["url"].as_str().unwrap_or("").trim().to_ascii_lowercase();
            let safe = !url.contains(':') || url.starts_with("https://") || url.starts_with("http://");
            (!safe).then(|| format!("Open non-HTTP URL \"{}\"", url.chars().take(48).collect::<String>()))
        }

        "open_app" => {
            let app = args["app"].as_str().unwrap_or("").trim();
            let has_args = args["args"].as_str().is_some_and(|s| !s.trim().is_empty());
            if is_shell_app(app) || (has_args && is_executable_path(app)) {
                Some(format!("Launch \"{app}\""))
            } else {
                None
            }
        }

        "open_path" => {
            let p = args["path"].as_str().unwrap_or("").trim();
            if is_executable_path(p) || is_sensitive_path(p) {
                Some(format!("Open \"{p}\""))
            } else {
                None
            }
        }

        "clipboard_read" => Some("Read clipboard contents".into()),

        other => Some(format!("Run unrecognized tool \"{other}\"")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ActionKey {
    pub run_id: u64,
    pub plan_revision: u64,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateVerdict {
    Allow,
    RejectStaleCancel,
    RejectStaleIntent,
    RejectDuplicate,
    RejectWindowChanged { expected: String, actual: String },
    HoldNavigationBarrier,
    RequireConsent { label: String },
    HoldNoRetry { label: String },
}

/// Single Desktop Execution Gate.
#[derive(Debug, Default)]
pub struct ExecutionGate {
    plan_revision: u64,
    dom_generation: u64,
    nav_dirty: bool,
    executed_keys: HashSet<ActionKey>,
    attempted_consequential: HashSet<String>,
    uncertain_actions: HashSet<String>,
}

fn action_fingerprint(run_id: u64, tool: &str, args: &Value) -> String {
    let target = args["id"]
        .as_str()
        .or_else(|| args["name"].as_str())
        .map(str::to_owned)
        .or_else(|| args["number"].as_u64().map(|n| format!("#{n}")))
        .or_else(|| {
            args["x"]
                .as_i64()
                .zip(args["y"].as_i64())
                .map(|(x, y)| format!("@{x},{y}"))
        })
        .or_else(|| args["text"].as_str().map(|t| t.chars().take(48).collect()))
        .or_else(|| args["keys"].as_str().map(str::to_owned))
        .unwrap_or_default();
    format!("{run_id}:{tool}:{target}")
}

impl ExecutionGate {
    pub fn next_plan_revision(&mut self) -> u64 {
        self.plan_revision += 1;
        self.plan_revision
    }

    pub fn dom_generation(&self) -> u64 {
        self.dom_generation
    }

    pub fn note_dom_refreshed(&mut self) -> u64 {
        self.dom_generation += 1;
        self.nav_dirty = false;
        self.dom_generation
    }

    pub fn on_cancel(&mut self) {
        self.nav_dirty = false;
        self.plan_revision += 1;
    }

    /// Marks an already-dispatched action whose visual/UIA outcome was uncertain so
    /// recovery never automatically resubmits the same mutation.
    pub fn mark_uncertain(&mut self, run_id: u64, tool: &str, args: &Value) {
        self.uncertain_actions
            .insert(action_fingerprint(run_id, tool, args));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn check_and_commit(
        &mut self,
        key: ActionKey,
        action_cancel: u64,
        current_cancel: u64,
        action_intent: u64,
        current_intent: u64,
        action_dom_gen: u64,
        tool: &str,
        args: &Value,
        bound_hwnd: isize,
        current_hwnd: isize,
        bound_title: &str,
        current_title: &str,
        snap: Option<&UiSnapshot>,
        som_label: Option<&str>,
        consequential_authorized: bool,
    ) -> GateVerdict {
        if action_cancel != current_cancel {
            return GateVerdict::RejectStaleCancel;
        }
        if action_intent != current_intent {
            return GateVerdict::RejectStaleIntent;
        }
        if self.executed_keys.contains(&key) {
            return GateVerdict::RejectDuplicate;
        }
        if bound_hwnd != 0
            && current_hwnd != 0
            && bound_hwnd != current_hwnd
            && !is_navigation_tool(tool)
            && !matches!(tool, "screenshot" | "wait" | "clear_annotations" | "app_control")
        {
            return GateVerdict::RejectWindowChanged {
                expected: bound_title.to_string(),
                actual: current_title.to_string(),
            };
        }
        let uses_eid = args
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if uses_eid && (self.nav_dirty || action_dom_gen < self.dom_generation) {
            return GateVerdict::HoldNavigationBarrier;
        }
        if matches!(
            tool,
            "click" | "click_number" | "toggle" | "select" | "type_text" | "hotkey" | "key"
        ) {
            let fp = action_fingerprint(key.run_id, tool, args);
            if self.uncertain_actions.contains(&fp) && !consequential_authorized {
                return GateVerdict::HoldNoRetry {
                    label: format!("Uncertain prior {tool} — will not resubmit automatically"),
                };
            }
        }
        if let Some(label) = approval_label(tool, args, snap, som_label) {
            let sig = format!("{}:{tool}:{label}", key.run_id);
            if self.attempted_consequential.contains(&sig) {
                return GateVerdict::HoldNoRetry { label };
            }
            if !consequential_authorized {
                return GateVerdict::RequireConsent { label };
            }
            self.attempted_consequential.insert(sig);
        }

        self.executed_keys.insert(key);
        if is_navigation_tool(tool) {
            self.nav_dirty = true;
        }
        GateVerdict::Allow
    }
}

#[derive(Debug, Clone)]
pub struct TraceEvent {
    pub offset_ms: u128,
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct TraceRun {
    pub id: u64,
    pub goal: String,
    pub provider: String,
    pub started_at: Instant,
    pub total_ms: u128,
    pub finished: bool,
    pub success: bool,
    pub summary: String,
    pub events: Vec<TraceEvent>,
}

impl TraceRun {
    pub fn new(id: u64, goal: impl Into<String>, provider: impl Into<String>) -> Self {
        Self {
            id,
            goal: goal.into(),
            provider: provider.into(),
            started_at: Instant::now(),
            total_ms: 0,
            finished: false,
            success: false,
            summary: String::new(),
            events: Vec::new(),
        }
    }

    pub fn push(&mut self, kind: impl Into<String>, detail: impl Into<String>) {
        self.events.push(TraceEvent {
            offset_ms: self.started_at.elapsed().as_millis(),
            kind: kind.into(),
            detail: detail.into(),
        });
    }

    pub fn finish(&mut self, success: bool, summary: impl Into<String>) {
        self.finished = true;
        self.success = success;
        self.summary = summary.into();
        self.total_ms = self.started_at.elapsed().as_millis();
        self.push(if success { "done" } else { "stopped" }, self.summary.clone());
    }

    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "# Bungie Jump Run #{}\n- **Goal:** {}\n- **Provider:** {}\n- **Status:** {} ({} ms)\n- **Summary:** {}\n\n| Offset | Event | Detail |\n|---:|---|---|\n",
            self.id,
            self.goal,
            self.provider,
            if self.success { "Success" } else { "Stopped" },
            self.total_ms,
            self.summary
        );
        for e in &self.events {
            out.push_str(&format!(
                "| +{} ms | `{}` | {} |\n",
                e.offset_ms,
                e.kind,
                e.detail.replace('|', "\\|")
            ));
        }
        out
    }

    pub fn to_json(&self) -> String {
        let evts: Vec<Value> = self
            .events
            .iter()
            .map(|e| json!({ "offset_ms": e.offset_ms, "kind": e.kind, "detail": e.detail }))
            .collect();
        serde_json::to_string_pretty(&json!({
            "id": self.id,
            "goal": self.goal,
            "provider": self.provider,
            "success": self.success,
            "total_ms": self.total_ms,
            "summary": self.summary,
            "events": evts
        }))
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{Rect, WindowInfo};

    #[test]
    fn gate_fences_duplicates_consent_and_navigation() {
        let mut gate = ExecutionGate::default();
        let snap = UiSnapshot {
            truncated: false,
            window: WindowInfo {
                hwnd: 42,
                title: "Account".into(),
                process_name: "app.exe".into(),
                ..Default::default()
            },
            nodes: vec![
                UiNode {
                    id: "e1".into(),
                    role: "btn".into(),
                    name: "Next".into(),
                    rect: Rect { left: 0, top: 0, right: 50, bottom: 30 },
                    is_enabled: true,
                    ..Default::default()
                },
                UiNode {
                    id: "e2".into(),
                    role: "btn".into(),
                    name: "Delete Account".into(),
                    rect: Rect { left: 60, top: 0, right: 160, bottom: 30 },
                    is_enabled: true,
                    ..Default::default()
                },
            ],
            tabs: vec![],
            elapsed_ms: 10,
        };

        let k1 = ActionKey { run_id: 1, plan_revision: 1, seq: 1 };
        assert_eq!(
            gate.check_and_commit(k1.clone(), 0, 0, 1, 1, 0, "click", &json!({"id":"e1"}), 42, 42, "Account", "Account", Some(&snap), None, false),
            GateVerdict::Allow
        );
        assert_eq!(
            gate.check_and_commit(k1, 0, 0, 1, 1, 0, "click", &json!({"id":"e1"}), 42, 42, "Account", "Account", Some(&snap), None, false),
            GateVerdict::RejectDuplicate
        );
        let k2 = ActionKey { run_id: 1, plan_revision: 1, seq: 2 };
        assert!(matches!(
            gate.check_and_commit(k2.clone(), 0, 0, 1, 1, 0, "click", &json!({"id":"e2"}), 42, 42, "Account", "Account", Some(&snap), None, false),
            GateVerdict::RequireConsent { .. }
        ));
        assert_eq!(
            gate.check_and_commit(k2, 0, 0, 1, 1, 0, "click", &json!({"id":"e2"}), 42, 42, "Account", "Account", Some(&snap), None, true),
            GateVerdict::Allow
        );
        // Zero auto-retry on consequential action
        let k3 = ActionKey { run_id: 1, plan_revision: 1, seq: 3 };
        assert!(matches!(
            gate.check_and_commit(k3, 0, 0, 1, 1, 0, "click", &json!({"id":"e2"}), 42, 42, "Account", "Account", Some(&snap), None, true),
            GateVerdict::HoldNoRetry { .. }
        ));
        assert!(approval_label("open_app", &json!({"app":"powershell.exe"}), None, None).is_some());
        assert!(approval_label("open_path", &json!({"path":"C:\\proj\\.env"}), None, None).is_some());

        // Uncertain prior action cannot be auto-resubmitted without explicit authorization
        gate.mark_uncertain(1, "click", &json!({"id":"e1"}));
        let k4 = ActionKey { run_id: 1, plan_revision: 2, seq: 1 };
        assert!(matches!(
            gate.check_and_commit(k4.clone(), 0, 0, 1, 1, 0, "click", &json!({"id":"e1"}), 42, 42, "Account", "Account", Some(&snap), None, false),
            GateVerdict::HoldNoRetry { .. }
        ));
        assert_eq!(
            gate.check_and_commit(k4, 0, 0, 1, 1, 0, "click", &json!({"id":"e1"}), 42, 42, "Account", "Account", Some(&snap), None, true),
            GateVerdict::Allow
        );
    }
}
