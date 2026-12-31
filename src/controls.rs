use crate::vision::SomCandidate;
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, OnceLock,
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{BOOL, HWND, LPARAM, POINT, RECT},
    System::Com::*,
    UI::{Accessibility::*, WindowsAndMessaging::*},
};

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn QueryFullProcessImageNameW(
        process: isize,
        flags: u32,
        name: *mut u16,
        size: *mut u32,
    ) -> i32;
    fn CloseHandle(handle: isize) -> i32;
}

pub fn process_name_for_pid(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return String::new();
        }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit(['\\', '/']).next().unwrap_or("").to_string()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn is_empty(&self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    pub fn center(&self) -> (i32, i32) {
        ((self.left + self.right) / 2, (self.top + self.bottom) / 2)
    }

    pub fn area(&self) -> i64 {
        (self.width() as i64) * (self.height() as i64)
    }

    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        !self.is_empty() && x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub process_name: String,
    pub rect: Rect,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserTab {
    pub id: String,
    pub title: String,
    pub selected: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct UiNode {
    pub id: String,
    pub role: String,
    pub name: String,
    pub automation_id: String,
    pub value: Option<String>,
    pub state: Option<String>,
    pub rect: Rect,
    pub actions: Vec<&'static str>,
    pub has_focus: bool,
    pub is_enabled: bool,
    pub is_protected: bool,
}

impl UiNode {
    pub fn is_interactive(&self) -> bool {
        !self.actions.is_empty()
            || matches!(
                self.role.as_str(),
                "btn"
                    | "edit"
                    | "link"
                    | "chk"
                    | "rad"
                    | "tab"
                    | "menu"
                    | "item"
                    | "combo"
                    | "slider"
            )
    }

    pub fn center(&self) -> (i32, i32) {
        self.rect.center()
    }
}

#[derive(Debug, Clone, Default)]
pub struct UiSnapshot {
    pub truncated: bool,
    pub window: WindowInfo,
    pub nodes: Vec<UiNode>,
    pub tabs: Vec<BrowserTab>,
    pub elapsed_ms: u128,
}

impl UiSnapshot {
    /// Compact ~180-token DOM prompt.
    pub fn to_compact_prompt(&self, max_nodes: usize) -> String {
        let w = &self.window;
        let mut out = format!(
            "APP: {} | WIN: \"{}\" [{},{}..{},{}]\n",
            if w.process_name.is_empty() {
                "unknown"
            } else {
                &w.process_name
            },
            w.title,
            w.rect.left,
            w.rect.top,
            w.rect.right,
            w.rect.bottom
        );
        if !self.tabs.is_empty() {
            let tabs: Vec<String> = self
                .tabs
                .iter()
                .take(12)
                .map(|t| format!("{}\"{}\"", if t.selected { "*" } else { "" }, t.title))
                .collect();
            out.push_str(&format!("TABS: [{}]\n", tabs.join(", ")));
        }
        out.push_str("DOM:\n");
        for n in self.nodes.iter().take(max_nodes) {
            let (cx, cy) = n.center();
            let acts = if n.actions.is_empty() {
                String::new()
            } else {
                format!(" [{}]", n.actions.join(","))
            };
            let val = match &n.value {
                Some(v) if !v.is_empty() => format!(" val=\"{v}\""),
                _ => String::new(),
            };
            let st = match &n.state {
                Some(s) if !s.is_empty() => format!(" ({s})"),
                _ => String::new(),
            };
            let foc = if n.has_focus { " *FOCUS*" } else { "" };
            let dis = if !n.is_enabled { " [disabled]" } else { "" };
            out.push_str(&format!(
                "{} {} \"{}\" @({},{}){}{}{}{}{}\n",
                n.id, n.role, n.name, cx, cy, acts, val, st, foc, dis
            ));
        }
        out
    }

    pub fn find_node(&self, id: Option<&str>, name: Option<&str>) -> Option<&UiNode> {
        if let Some(id) = id.filter(|s| !s.trim().is_empty()) {
            if let Some(n) = self.nodes.iter().find(|n| n.id == id) {
                return Some(n);
            }
        }
        if let Some(name) = name.filter(|s| !s.trim().is_empty()) {
            let q = name.trim();
            if let Some(n) = self.nodes.iter().find(|n| n.name.eq_ignore_ascii_case(q)) {
                return Some(n);
            }
            let low = q.to_ascii_lowercase();
            return self
                .nodes
                .iter()
                .find(|n| n.name.to_ascii_lowercase().contains(&low));
        }
        None
    }

    pub fn som_candidates(&self) -> Vec<SomCandidate> {
        self.nodes
            .iter()
            .filter(|n| n.is_interactive() && n.is_enabled && !n.is_protected && !n.rect.is_empty())
            .take(48)
            .enumerate()
            .map(|(i, n)| SomCandidate {
                index: i + 1,
                element_id: n.id.clone(),
                name: n.name.clone(),
                role: n.role.clone(),
                rect: n.rect,
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetVerification {
    Matched { center: (i32, i32) },
    StaleTarget { reason: String },
    ProtectedField { name: String },
    NotCached,
}

#[allow(clippy::too_many_arguments)]
pub fn verify_live_target(
    expected_role: &str,
    expected_name: &str,
    expected_rect: Rect,
    live_role: &str,
    live_name: &str,
    live_rect: Rect,
    live_enabled: bool,
    live_offscreen: bool,
    is_protected: bool,
) -> TargetVerification {
    if is_protected {
        return TargetVerification::ProtectedField {
            name: live_name.to_string(),
        };
    }
    if live_offscreen || live_rect.is_empty() {
        return TargetVerification::StaleTarget {
            reason: "target moved offscreen".into(),
        };
    }
    if !live_enabled {
        return TargetVerification::StaleTarget {
            reason: "target became disabled".into(),
        };
    }
    if !expected_role.is_empty() && !live_role.eq_ignore_ascii_case(expected_role) {
        return TargetVerification::StaleTarget {
            reason: format!("target role changed from '{expected_role}' to '{live_role}'"),
        };
    }
    let exp_n = expected_name.trim();
    let live_n = live_name.trim();
    if !exp_n.is_empty() && !live_n.eq_ignore_ascii_case(exp_n) {
        let destructive = crate::gate::is_consequential_label(live_n);
        let suffix = if destructive {
            " (destructive label!)"
        } else {
            ""
        };
        return TargetVerification::StaleTarget {
            reason: format!("target label changed from '{exp_n}' to '{live_n}'{suffix}"),
        };
    }
    if !expected_rect.is_empty() {
        let (ex, ey) = expected_rect.center();
        let (lx, ly) = live_rect.center();
        let dist_sq = (ex - lx) as i64 * (ex - lx) as i64 + (ey - ly) as i64 * (ey - ly) as i64;
        if dist_sq > 64 * 64 {
            return TargetVerification::StaleTarget {
                reason: format!("target moved from ({ex},{ey}) to ({lx},{ly})"),
            };
        }
    }
    TargetVerification::Matched {
        center: live_rect.center(),
    }
}

#[derive(Debug, Clone)]
pub struct UiaActionResult {
    pub used_pattern: bool,
    pub message: String,
    pub center: Option<(i32, i32)>,
}

#[allow(dead_code)]
enum UiaCmd {
    ContextLabels {
        hwnd: isize,
        reply: mpsc::Sender<Result<UiSnapshot>>,
    },
    TypingFocus {
        begin: bool,
        id: Option<String>,
        reply: mpsc::Sender<Result<(i32, i32)>>,
    },
    Snapshot {
        hwnd: Option<isize>,
        max_nodes: usize,
        reply: mpsc::Sender<Result<UiSnapshot>>,
    },
    VerifyTarget {
        id: String,
        expected_role: String,
        expected_name: String,
        expected_rect: Rect,
        reply: mpsc::Sender<Result<TargetVerification>>,
    },
    Invoke {
        id: String,
        reply: mpsc::Sender<Result<UiaActionResult>>,
    },
    SetValue {
        id: String,
        value: String,
        reply: mpsc::Sender<Result<UiaActionResult>>,
    },
    Toggle {
        id: String,
        reply: mpsc::Sender<Result<UiaActionResult>>,
    },
    Select {
        id: String,
        reply: mpsc::Sender<Result<UiaActionResult>>,
    },
    Expand {
        id: String,
        expand: bool,
        reply: mpsc::Sender<Result<UiaActionResult>>,
    },
    Focus {
        id: String,
        reply: mpsc::Sender<Result<UiaActionResult>>,
    },
    ElementAtPoint {
        x: i32,
        y: i32,
        reply: mpsc::Sender<Result<Option<UiNode>>>,
    },
}

/// Persistent thread-safe handle to a dedicated STA Windows UI Automation worker thread.
#[derive(Clone)]
pub struct UiaEngine {
    tx: mpsc::Sender<UiaCmd>,
}

impl UiaEngine {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<UiaEngine> = OnceLock::new();
        INSTANCE.get_or_init(|| Self::start().expect("failed to start UIA worker"))
    }

    pub fn start() -> Result<Self> {
        let (tx, rx) = mpsc::channel::<UiaCmd>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<()>>();

        std::thread::Builder::new()
            .name("bungie-uia-worker".into())
            .spawn(move || unsafe {
                let _com = if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() {
                    Some(Com)
                } else {
                    None
                };
                let api: IUIAutomation =
                    match CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) {
                        Ok(a) => {
                            let _ = ready_tx.send(Ok(()));
                            a
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(anyhow!("UIA init failed: {e}")));
                            return;
                        }
                    };
                let mut cache: HashMap<String, IUIAutomationElement> = HashMap::new();

                let mut typing: Option<IUIAutomationElement> = None;
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        UiaCmd::TypingFocus { begin, id, reply } => {
                            let result = (|| -> Result<(i32, i32)> {
                                let el = api.GetFocusedElement()?;
                                ensure!(
                                    !el.CurrentIsPassword()?.as_bool()
                                        && el.CurrentIsEnabled()?.as_bool()
                                        && el.CurrentHasKeyboardFocus()?.as_bool(),
                                    "Cannot type into this field"
                                );
                                let role = el.CurrentControlType()?;
                                ensure!(
                                    role == UIA_EditControlTypeId
                                        || role == UIA_DocumentControlTypeId,
                                    "Focus an editable text field first"
                                );
                                if begin {
                                    if let Some(id) = id {
                                        let expected = cache
                                            .get(&id)
                                            .context("Text field is no longer available")?;
                                        ensure!(
                                            api.CompareElements(expected, &el)?.as_bool(),
                                            "Different text field received focus"
                                        );
                                    }
                                    typing = Some(el.clone());
                                } else {
                                    ensure!(
                                        api.CompareElements(
                                            typing.as_ref().context("No typing target")?,
                                            &el
                                        )?
                                        .as_bool(),
                                        "Text focus changed"
                                    );
                                }
                                elem_center(&el).context("Text field has no visible position")
                            })();
                            let _ = reply.send(result);
                        }
                        UiaCmd::ContextLabels { hwnd, reply } => {
                            // Keep the live action cache intact while correcting an interruption.
                            let _ = reply.send(take_snapshot(
                                &api,
                                &mut HashMap::new(),
                                Some(hwnd),
                                90,
                            ));
                        }
                        UiaCmd::Snapshot {
                            hwnd,
                            max_nodes,
                            reply,
                        } => {
                            let _ = reply.send(take_snapshot(&api, &mut cache, hwnd, max_nodes));
                        }
                        UiaCmd::VerifyTarget {
                            id,
                            expected_role,
                            expected_name,
                            expected_rect,
                            reply,
                        } => {
                            let _ = reply.send(verify_cached(
                                &cache,
                                &id,
                                &expected_role,
                                &expected_name,
                                expected_rect,
                            ));
                        }
                        UiaCmd::Invoke { id, reply } => {
                            let _ = reply.send(invoke_cached(&cache, &id));
                        }
                        UiaCmd::SetValue { id, value, reply } => {
                            let _ = reply.send(set_value_cached(&cache, &id, &value));
                        }
                        UiaCmd::Toggle { id, reply } => {
                            let _ = reply.send(toggle_cached(&cache, &id));
                        }
                        UiaCmd::Select { id, reply } => {
                            let _ = reply.send(select_cached(&cache, &id));
                        }
                        UiaCmd::Expand { id, expand, reply } => {
                            let _ = reply.send(expand_cached(&cache, &id, expand));
                        }
                        UiaCmd::Focus { id, reply } => {
                            let _ = reply.send(focus_cached(&cache, &id));
                        }
                        UiaCmd::ElementAtPoint { x, y, reply } => {
                            let _ = reply.send(element_from_point(&api, x, y));
                        }
                    }
                }
            })?;

        ready_rx
            .recv()
            .context("UIA worker terminated during init")??;
        Ok(Self { tx })
    }

    pub fn context_labels(&self, hwnd: isize) -> Result<mpsc::Receiver<Result<UiSnapshot>>> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(UiaCmd::ContextLabels { hwnd, reply })
            .map_err(|_| anyhow!("UIA worker stopped"))?;
        Ok(rx)
    }
    pub fn snapshot(&self, hwnd: Option<isize>, max_nodes: usize) -> Result<UiSnapshot> {
        self.snapshot_async(hwnd, max_nodes)?
            .recv_timeout(std::time::Duration::from_secs(3))
            .context("UIA snapshot timed out")?
    }

    pub fn snapshot_async(
        &self,
        hwnd: Option<isize>,
        max_nodes: usize,
    ) -> Result<mpsc::Receiver<Result<UiSnapshot>>> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(UiaCmd::Snapshot {
                hwnd,
                max_nodes,
                reply: tx,
            })
            .map_err(|_| anyhow!("UIA worker stopped"))?;
        Ok(rx)
    }

    pub fn verify_target(
        &self,
        id: &str,
        expected_role: &str,
        expected_name: &str,
        expected_rect: Rect,
    ) -> Result<TargetVerification> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(UiaCmd::VerifyTarget {
                id: id.into(),
                expected_role: expected_role.into(),
                expected_name: expected_name.into(),
                expected_rect,
                reply: tx,
            })
            .map_err(|_| anyhow!("UIA worker stopped"))?;
        rx.recv().context("UIA verify cancelled")?
    }

    pub fn invoke(&self, id: &str) -> Result<UiaActionResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(UiaCmd::Invoke {
                id: id.into(),
                reply: tx,
            })
            .map_err(|_| anyhow!("UIA worker stopped"))?;
        rx.recv().context("UIA invoke cancelled")?
    }

    pub fn typing_focus(&self, begin: bool, id: Option<&str>) -> Result<(i32, i32)> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(UiaCmd::TypingFocus {
                begin,
                id: id.map(str::to_owned),
                reply,
            })
            .map_err(|_| anyhow!("UIA worker stopped"))?;
        rx.recv_timeout(std::time::Duration::from_millis(450))
            .context("Could not verify keyboard focus")?
    }
    pub fn set_value(&self, id: &str, value: &str) -> Result<UiaActionResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(UiaCmd::SetValue {
                id: id.into(),
                value: value.into(),
                reply: tx,
            })
            .map_err(|_| anyhow!("UIA worker stopped"))?;
        rx.recv().context("UIA set_value cancelled")?
    }

    pub fn toggle(&self, id: &str) -> Result<UiaActionResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(UiaCmd::Toggle {
                id: id.into(),
                reply: tx,
            })
            .map_err(|_| anyhow!("UIA worker stopped"))?;
        rx.recv().context("UIA toggle cancelled")?
    }

    pub fn select(&self, id: &str) -> Result<UiaActionResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(UiaCmd::Select {
                id: id.into(),
                reply: tx,
            })
            .map_err(|_| anyhow!("UIA worker stopped"))?;
        rx.recv().context("UIA select cancelled")?
    }

    #[allow(dead_code)]
    pub fn expand(&self, id: &str, expand: bool) -> Result<UiaActionResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(UiaCmd::Expand {
                id: id.into(),
                expand,
                reply: tx,
            })
            .map_err(|_| anyhow!("UIA worker stopped"))?;
        rx.recv().context("UIA expand cancelled")?
    }

    pub fn focus(&self, id: &str) -> Result<UiaActionResult> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(UiaCmd::Focus {
                id: id.into(),
                reply: tx,
            })
            .map_err(|_| anyhow!("UIA worker stopped"))?;
        rx.recv().context("UIA focus cancelled")?
    }

    pub fn element_at_point(&self, x: i32, y: i32) -> Result<Option<UiNode>> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(UiaCmd::ElementAtPoint { x, y, reply: tx })
            .map_err(|_| anyhow!("UIA worker stopped"))?;
        rx.recv().context("UIA point query cancelled")?
    }
}

#[allow(non_upper_case_globals)]
fn map_role(ct: UIA_CONTROLTYPE_ID) -> &'static str {
    match ct {
        UIA_ButtonControlTypeId => "btn",
        UIA_EditControlTypeId => "edit",
        UIA_HyperlinkControlTypeId => "link",
        UIA_CheckBoxControlTypeId => "chk",
        UIA_RadioButtonControlTypeId => "rad",
        UIA_TabItemControlTypeId => "tab",
        UIA_MenuItemControlTypeId => "menu",
        UIA_ListItemControlTypeId | UIA_TreeItemControlTypeId => "item",
        UIA_ComboBoxControlTypeId => "combo",
        UIA_SliderControlTypeId => "slider",
        UIA_DocumentControlTypeId => "doc",
        UIA_TextControlTypeId => "text",
        _ => "ctrl",
    }
}

unsafe fn window_info_from_hwnd(hwnd: HWND) -> WindowInfo {
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let mut buf = [0u16; 384];
    let n = GetWindowTextW(hwnd, &mut buf) as usize;
    let title = if n > 0 {
        String::from_utf16_lossy(&buf[..n])
    } else {
        String::new()
    };
    let mut wr = RECT::default();
    let _ = GetWindowRect(hwnd, &mut wr);
    WindowInfo {
        hwnd: hwnd.0,
        pid,
        title,
        process_name: process_name_for_pid(pid),
        rect: Rect {
            left: wr.left,
            top: wr.top,
            right: wr.right,
            bottom: wr.bottom,
        },
    }
}

unsafe fn extract_node(el: &IUIAutomationElement, id: String) -> Option<UiNode> {
    let r = el.CurrentBoundingRectangle().ok()?;
    let rect = Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    if rect.is_empty() {
        return None;
    }
    let ct = el.CurrentControlType().ok()?;
    let role = map_role(ct).to_string();
    let name: String = el
        .CurrentName()
        .ok()
        .map(|b| b.to_string().trim().chars().take(96).collect())
        .unwrap_or_default();
    let automation_id = el
        .CurrentAutomationId()
        .ok()
        .map(|b| b.to_string())
        .unwrap_or_default();
    let is_protected = el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
    let is_enabled = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true);
    let has_focus = el
        .CurrentHasKeyboardFocus()
        .map(|b| b.as_bool())
        .unwrap_or(false);

    let mut actions = Vec::new();
    let mut value = None;
    let mut state = None;

    if is_protected {
        value = Some("[REDACTED]".into());
    } else if let Ok(vp) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
        actions.push("val");
        if let Ok(v) = vp.CurrentValue() {
            let s: String = v.to_string().chars().take(80).collect();
            if !s.is_empty() {
                value = Some(s);
            }
        }
    }
    if el
        .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
        .is_ok()
    {
        actions.push("inv");
    }
    if let Ok(tp) = el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
        actions.push("tog");
        if let Ok(ts) = tp.CurrentToggleState() {
            state = Some(
                match ts.0 {
                    1 => "checked",
                    2 => "indeterminate",
                    _ => "unchecked",
                }
                .into(),
            );
        }
    }
    if let Ok(sp) =
        el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
    {
        actions.push("sel");
        if sp.CurrentIsSelected().map(|b| b.as_bool()).unwrap_or(false) {
            state = Some("selected".into());
        }
    }
    if let Ok(ep) =
        el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
    {
        actions.push("exp");
        if let Ok(es) = ep.CurrentExpandCollapseState() {
            state = Some(if es.0 == 1 { "expanded" } else { "collapsed" }.into());
        }
    }
    if el
        .GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId)
        .is_ok()
    {
        actions.push("scr");
    }

    Some(UiNode {
        id,
        role,
        name,
        automation_id,
        value,
        state,
        rect,
        actions,
        has_focus,
        is_enabled,
        is_protected,
    })
}

unsafe fn take_snapshot(
    api: &IUIAutomation,
    cache: &mut HashMap<String, IUIAutomationElement>,
    hwnd_opt: Option<isize>,
    max_nodes: usize,
) -> Result<UiSnapshot> {
    let started = Instant::now();
    let hwnd = match hwnd_opt {
        Some(h) if h != 0 => HWND(h),
        _ => GetForegroundWindow(),
    };
    let window = window_info_from_hwnd(hwnd);
    cache.clear();
    let mut nodes = Vec::new();
    let mut tabs = Vec::new();
    let mut truncated = false;

    if hwnd.0 != 0 {
        if let Ok(root) = api.ElementFromHandle(hwnd) {
            if let Ok(cond) = api.CreateTrueCondition() {
                if let Ok(all) = root.FindAll(TreeScope_Descendants, &cond) {
                    let total = all.Length().unwrap_or(0);
                    truncated = total > 900;
                    let count = total.min(900);
                    for i in 0..count {
                        if nodes.len() >= max_nodes {
                            truncated = true;
                            break;
                        }
                        let Ok(el) = all.GetElement(i) else { continue };
                        if el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(true) {
                            continue;
                        }
                        let Ok(ct) = el.CurrentControlType() else {
                            continue;
                        };
                        let role = map_role(ct);
                        let is_interactive = matches!(
                            role,
                            "btn"
                                | "edit"
                                | "link"
                                | "chk"
                                | "rad"
                                | "tab"
                                | "menu"
                                | "item"
                                | "combo"
                                | "slider"
                                | "doc"
                        );
                        let has_name = el
                            .CurrentName()
                            .map(|b| !b.to_string().trim().is_empty())
                            .unwrap_or(false);
                        if !is_interactive
                            && !(role == "text" && has_name && nodes.len() + 12 < max_nodes)
                        {
                            if role == "text" && has_name {
                                truncated = true;
                            }
                            continue;
                        }
                        let eid = format!("e{}", nodes.len() + 1);
                        if let Some(node) = extract_node(&el, eid.clone()) {
                            if node.role == "tab" && !node.name.is_empty() {
                                tabs.push(BrowserTab {
                                    id: eid.clone(),
                                    title: node.name.clone(),
                                    selected: node.state.as_deref() == Some("selected"),
                                });
                            }
                            cache.insert(eid, el);
                            nodes.push(node);
                        }
                    }
                }
            }
        }
    }

    Ok(UiSnapshot {
        truncated,
        window,
        nodes,
        tabs,
        elapsed_ms: started.elapsed().as_millis(),
    })
}

unsafe fn verify_cached(
    cache: &HashMap<String, IUIAutomationElement>,
    id: &str,
    expected_role: &str,
    expected_name: &str,
    expected_rect: Rect,
) -> Result<TargetVerification> {
    let Some(el) = cache.get(id) else {
        return Ok(TargetVerification::NotCached);
    };
    let is_protected = el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
    let offscreen = el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(true);
    let enabled = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false);
    let live_role = el.CurrentControlType().map(map_role).unwrap_or("ctrl");
    let live_name = el
        .CurrentName()
        .map(|b| b.to_string().trim().to_string())
        .unwrap_or_default();
    let live_rect = el
        .CurrentBoundingRectangle()
        .map(|r| Rect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        })
        .unwrap_or_default();

    Ok(verify_live_target(
        expected_role,
        expected_name,
        expected_rect,
        live_role,
        &live_name,
        live_rect,
        enabled,
        offscreen,
        is_protected,
    ))
}

unsafe fn elem_center(el: &IUIAutomationElement) -> Option<(i32, i32)> {
    let r = el.CurrentBoundingRectangle().ok()?;
    let rect = Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    (!rect.is_empty()).then(|| rect.center())
}

unsafe fn invoke_cached(
    cache: &HashMap<String, IUIAutomationElement>,
    id: &str,
) -> Result<UiaActionResult> {
    let el = cache
        .get(id)
        .with_context(|| format!("Element {id} not cached"))?;
    let center = elem_center(el);
    if let Ok(inv) = el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
        inv.Invoke()?;
        return Ok(UiaActionResult {
            used_pattern: true,
            message: format!("Invoked {id} via UIA"),
            center,
        });
    }
    if let Ok(sel) =
        el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
    {
        sel.Select()?;
        return Ok(UiaActionResult {
            used_pattern: true,
            message: format!("Selected {id} via UIA"),
            center,
        });
    }
    if let Ok(tog) = el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
        tog.Toggle()?;
        return Ok(UiaActionResult {
            used_pattern: true,
            message: format!("Toggled {id} via UIA"),
            center,
        });
    }
    Ok(UiaActionResult {
        used_pattern: false,
        message: format!("{id} has no invoke pattern; falling back to native click"),
        center,
    })
}

unsafe fn set_value_cached(
    cache: &HashMap<String, IUIAutomationElement>,
    id: &str,
    value: &str,
) -> Result<UiaActionResult> {
    let el = cache
        .get(id)
        .with_context(|| format!("Element {id} not cached"))?;
    let center = elem_center(el);
    if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
        bail!("Refusing to write to protected password field {id}");
    }
    if let Ok(vp) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
        if !vp.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true) {
            vp.SetValue(&windows::core::BSTR::from(value))?;
            return Ok(UiaActionResult {
                used_pattern: true,
                message: format!("Set value on {id} via UIA"),
                center,
            });
        }
    }
    Ok(UiaActionResult {
        used_pattern: false,
        message: format!("{id} does not support ValuePattern"),
        center,
    })
}

unsafe fn toggle_cached(
    cache: &HashMap<String, IUIAutomationElement>,
    id: &str,
) -> Result<UiaActionResult> {
    let el = cache
        .get(id)
        .with_context(|| format!("Element {id} not cached"))?;
    let center = elem_center(el);
    if let Ok(tp) = el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
        tp.Toggle()?;
        let st = tp
            .CurrentToggleState()
            .map(|s| if s.0 == 1 { "checked" } else { "unchecked" })
            .unwrap_or("toggled");
        return Ok(UiaActionResult {
            used_pattern: true,
            message: format!("Toggled {id} ({st})"),
            center,
        });
    }
    Ok(UiaActionResult {
        used_pattern: false,
        message: format!("{id} lacks TogglePattern"),
        center,
    })
}

unsafe fn select_cached(
    cache: &HashMap<String, IUIAutomationElement>,
    id: &str,
) -> Result<UiaActionResult> {
    let el = cache
        .get(id)
        .with_context(|| format!("Element {id} not cached"))?;
    let center = elem_center(el);
    if let Ok(sp) =
        el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
    {
        sp.Select()?;
        return Ok(UiaActionResult {
            used_pattern: true,
            message: format!("Selected {id}"),
            center,
        });
    }
    Ok(UiaActionResult {
        used_pattern: false,
        message: format!("{id} lacks SelectionItemPattern"),
        center,
    })
}

unsafe fn expand_cached(
    cache: &HashMap<String, IUIAutomationElement>,
    id: &str,
    expand: bool,
) -> Result<UiaActionResult> {
    let el = cache
        .get(id)
        .with_context(|| format!("Element {id} not cached"))?;
    let center = elem_center(el);
    if let Ok(ep) =
        el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
    {
        if expand {
            ep.Expand()?;
        } else {
            ep.Collapse()?;
        }
        return Ok(UiaActionResult {
            used_pattern: true,
            message: format!("{} {id}", if expand { "Expanded" } else { "Collapsed" }),
            center,
        });
    }
    Ok(UiaActionResult {
        used_pattern: false,
        message: format!("{id} lacks ExpandCollapsePattern"),
        center,
    })
}

unsafe fn focus_cached(
    cache: &HashMap<String, IUIAutomationElement>,
    id: &str,
) -> Result<UiaActionResult> {
    let el = cache
        .get(id)
        .with_context(|| format!("Element {id} not cached"))?;
    let center = elem_center(el);
    el.SetFocus()?;
    Ok(UiaActionResult {
        used_pattern: true,
        message: format!("Focused {id}"),
        center,
    })
}

unsafe fn element_from_point(api: &IUIAutomation, x: i32, y: i32) -> Result<Option<UiNode>> {
    let el = api.ElementFromPoint(POINT { x, y })?;
    Ok(extract_node(&el, "ptr".into()))
}

pub fn list_visible_windows() -> Vec<WindowInfo> {
    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != std::process::id() && IsWindowVisible(hwnd).as_bool() {
            let info = window_info_from_hwnd(hwnd);
            if !info.title.trim().is_empty() && info.rect.width() > 40 && info.rect.height() > 40 {
                let out = &mut *(data.0 as *mut Vec<WindowInfo>);
                out.push(info);
            }
        }
        BOOL(1)
    }
    let mut windows = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut windows as *mut _ as isize));
    }
    windows
}

fn key(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub fn catalog() -> &'static BTreeMap<String, PathBuf> {
    static APPS: OnceLock<BTreeMap<String, PathBuf>> = OnceLock::new();
    APPS.get_or_init(|| {
        fn visit(folder: &Path, depth: u8, out: &mut BTreeMap<String, PathBuf>) {
            if depth > 5 {
                return;
            }
            let Ok(entries) = std::fs::read_dir(folder) else {
                return;
            };
            for item in entries.flatten() {
                let path = item.path();
                if item.file_type().is_ok_and(|t| t.is_dir()) {
                    visit(&path, depth + 1, out);
                    continue;
                }
                if path
                    .extension()
                    .is_none_or(|s| !s.eq_ignore_ascii_case("lnk"))
                {
                    continue;
                }
                let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let lower = name.to_ascii_lowercase();
                if [
                    "uninstall",
                    "remove ",
                    "setup",
                    "installer",
                    "powershell",
                    "command prompt",
                    "terminal",
                    "registry editor",
                    "maintenance",
                    "administrative",
                    "repair",
                ]
                .iter()
                .any(|x| lower.contains(x))
                {
                    continue;
                }
                out.insert(name.to_string(), path);
            }
        }
        let mut out = BTreeMap::new();
        for prefix in ["PROGRAMDATA", "APPDATA"] {
            if let Some(root) = std::env::var_os(prefix) {
                visit(
                    &PathBuf::from(root).join("Microsoft/Windows/Start Menu/Programs"),
                    0,
                    &mut out,
                );
            }
        }
        if let Some(user) = std::env::var_os("USERPROFILE") {
            visit(
                &PathBuf::from(user).join("AppData/Roaming/Microsoft/Windows/Start Menu/Programs"),
                0,
                &mut out,
            );
        }
        out
    })
}

pub fn shortcut(name: &str) -> Option<(String, PathBuf)> {
    let requested = key(name);
    let wanted = match requested.as_str() {
        "chrome" | "googlechrome" => "googlechrome",
        "edge" => "microsoftedge",
        "vscode" | "vscod" | "visualstudiocode" => "visualstudiocode",
        "rider" => "jetbrainsrider",
        "msword" | "microsoftword" => "word",
        "bravebrowser" => "brave",
        _ => &requested,
    };
    if wanted.is_empty() {
        return None;
    }
    let mut matches = catalog().iter().filter(|(label, _)| {
        let normalized = key(label);
        normalized == wanted
            || (wanted == "jetbrainsrider"
                && normalized
                    .strip_prefix(wanted)
                    .is_some_and(|s| s.chars().all(|c| c.is_ascii_digit())))
    });
    let (name, path) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some((name.clone(), path.clone()))
}

pub fn switch_to(query: &str) -> Result<String> {
    let q = key(query);
    ensure!(q.len() >= 2, "Say the window title");
    let windows = list_visible_windows();
    let mut found = windows
        .into_iter()
        .filter(|w| key(&w.title).contains(&q) || key(&w.process_name).contains(&q));
    let win = found
        .next()
        .context("No open window matches. Try Open followed by the app name.")?;
    unsafe {
        let hwnd = HWND(win.hwnd);
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
        ensure!(
            GetForegroundWindow() == hwnd,
            "Windows blocked the focus change."
        );
    }
    Ok(win.title)
}

#[cfg(test)]
pub fn navigational(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "search"
            | "back"
            | "forward"
            | "home"
            | "next tab"
            | "previous tab"
            | "new tab"
            | "address bar"
            | "search box"
    )
}

struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

pub fn interact(
    id: isize,
    verb: &str,
    query: &str,
    secondary: Option<&crate::desktop::Target>,
) -> Result<String> {
    let snap = UiaEngine::global().snapshot(Some(id), if verb == "inspect" { 75 } else { 40 })?;
    if matches!(verb, "list" | "inspect") {
        if snap.nodes.is_empty() {
            bail!("No accessible controls in this window. Try a different app or enable accessibility.");
        }
        return Ok(snap.to_compact_prompt(if verb == "inspect" { 75 } else { 25 }));
    }
    if verb == "type" {
        if let Some(foc) = snap.nodes.iter().find(|n| n.has_focus && !n.is_protected) {
            let r = UiaEngine::global().set_value(&foc.id, query)?;
            if r.used_pattern {
                return Ok("Entered text via UIA without pressing Enter.".into());
            }
        }
        crate::desktop::type_unicode_text(query, false);
        return Ok("Typed text via Unicode SendInput.".into());
    }
    let hits: Vec<&UiNode> = snap
        .nodes
        .iter()
        .filter(|n| n.name.trim().eq_ignore_ascii_case(query.trim()))
        .collect();
    ensure!(
        hits.len() == 1,
        "Found {} matches for '{}'. Try Show controls and use a unique label.",
        hits.len(),
        query
    );
    let node = hits[0];
    let ver = UiaEngine::global().verify_target(&node.id, &node.role, &node.name, node.rect)?;
    match ver {
        TargetVerification::ProtectedField { name } => bail!("Blocked protected field '{name}'"),
        TargetVerification::StaleTarget { reason } => bail!("Target changed: {reason}"),
        _ => {}
    }
    if node.role == "edit" {
        let _ = UiaEngine::global().focus(&node.id)?;
    } else {
        let r = UiaEngine::global().invoke(&node.id)?;
        if !r.used_pattern {
            let (cx, cy) = r.center.unwrap_or_else(|| node.center());
            if let Some(t) = secondary {
                crate::pointer::click(t, cx, cy, false, false)?;
            } else {
                crate::desktop::mouse_click(cx, cy, false, false);
            }
        }
    }
    Ok(format!("Selected {}", node.name))
}

struct DesktopObserverState {
    window_gen: AtomicU64,
    focus_gen: AtomicU64,
}

/// Lightweight reactive desktop observer tracking foreground window, title mutations,
/// and focused child-control changes via Win32 user32 calls (no COM reentrancy).
fn desktop_observer() -> &'static DesktopObserverState {
    static OBS: OnceLock<DesktopObserverState> = OnceLock::new();
    OBS.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("bungie-desktop-observer".into())
            .spawn(|| unsafe {
                let mut last_hwnd = 0isize;
                let mut last_title = String::new();
                let mut last_focus = 0isize;
                loop {
                    let fg = GetForegroundWindow();
                    let hwnd = fg.0;
                    let mut buf = [0u16; 256];
                    let n = if hwnd != 0 {
                        GetWindowTextW(fg, &mut buf) as usize
                    } else {
                        0
                    };
                    let title = if n > 0 {
                        String::from_utf16_lossy(&buf[..n])
                    } else {
                        String::new()
                    };

                    let mut focus = 0isize;
                    if hwnd != 0 {
                        let tid = GetWindowThreadProcessId(fg, None);
                        let mut gti = GUITHREADINFO {
                            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                            ..Default::default()
                        };
                        if GetGUIThreadInfo(tid, &mut gti).is_ok() {
                            focus = gti.hwndFocus.0;
                        }
                    }

                    if let Some(obs) = OBS.get() {
                        if hwnd != last_hwnd || title != last_title {
                            last_hwnd = hwnd;
                            last_title = title;
                            obs.window_gen.fetch_add(1, Ordering::Release);
                        }
                        if focus != last_focus {
                            last_focus = focus;
                            obs.focus_gen.fetch_add(1, Ordering::Release);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            });
        DesktopObserverState {
            window_gen: AtomicU64::new(1),
            focus_gen: AtomicU64::new(1),
        }
    })
}

/// Returns monotonic `(window_or_title_gen, focus_gen)` counters updated reactively
/// whenever the foreground window, its title, or the focused control changes.
pub fn desktop_epoch() -> (u64, u64) {
    let obs = desktop_observer();
    (
        obs.window_gen.load(Ordering::Acquire),
        obs.focus_gen.load(Ordering::Acquire),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_navigation_is_hands_free() {
        assert!(navigational("Search"));
        for label in ["Send", "Delete", "Buy now", "Send to Search", "Submit"] {
            assert!(!navigational(label));
        }
    }

    #[test]
    fn verify_live_target_catches_moved_and_destructive_mutation() {
        let r = Rect {
            left: 10,
            top: 10,
            right: 90,
            bottom: 40,
        };
        assert!(matches!(
            verify_live_target("btn", "Save", r, "btn", "Save", r, true, false, false),
            TargetVerification::Matched { .. }
        ));
        assert!(matches!(
            verify_live_target("btn", "Save", r, "btn", "Delete All", r, true, false, false),
            TargetVerification::StaleTarget { reason } if reason.contains("destructive")
        ));
        let far = Rect {
            left: 300,
            top: 300,
            right: 380,
            bottom: 330,
        };
        assert!(matches!(
            verify_live_target("btn", "Save", r, "btn", "Save", far, true, false, false),
            TargetVerification::StaleTarget { .. }
        ));
        assert!(matches!(
            verify_live_target("edit", "Pass", r, "edit", "Pass", r, true, false, true),
            TargetVerification::ProtectedField { .. }
        ));
    }
}
