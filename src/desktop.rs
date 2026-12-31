use crate::controls::{process_name_for_pid, UiSnapshot};
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};
use std::{os::windows::process::CommandExt, path::PathBuf, process::Command};
use url::form_urlencoded::byte_serialize;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY,
};

#[repr(C)]
struct Pt {
    x: i32,
    y: i32,
}

#[link(name = "user32")]
extern "system" {
    fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetForegroundWindow() -> isize;
    fn GetWindowTextW(hwnd: isize, text: *mut u16, len: i32) -> i32;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn IsWindow(hwnd: isize) -> i32;
    fn IsIconic(hwnd: isize) -> i32;
    fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    fn GetCursorPos(pt: *mut Pt) -> i32;
    fn SetCursorPos(x: i32, y: i32) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: isize,
        verb: *const u16,
        file: *const u16,
        args: *const u16,
        dir: *const u16,
        show: i32,
    ) -> isize;
}

/// Locks Per-Monitor V2 HiDPI awareness so UIA rects, GDI screenshots, and overlays align 1:1.
pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(-4isize);
    }
}

pub fn pressed(key: i32) -> bool {
    unsafe { GetAsyncKeyState(key) < 0 }
}

pub fn talk_key() -> bool {
    pressed(0x12) && pressed(0x10) && pressed(0x20)
}

pub fn cursor_pos() -> (i32, i32) {
    unsafe {
        let mut pt = Pt { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        (pt.x, pt.y)
    }
}

pub fn set_cursor_pos(x: i32, y: i32) {
    unsafe {
        let _ = SetCursorPos(x, y);
    }
}

pub fn mouse_click(x: i32, y: i32, right: bool, double_click: bool) {
    set_cursor_pos(x, y);
    let (down, up) = if right {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
    };
    let count = if double_click { 2 } else { 1 };
    for i in 0..count {
        let inputs = [
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: down,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: up,
                        ..Default::default()
                    },
                },
            },
        ];
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
        if i + 1 < count {
            std::thread::sleep(std::time::Duration::from_millis(45));
        }
    }
}

pub fn mouse_scroll(direction: &str, amount: i32, at: Option<(i32, i32)>) {
    if let Some((x, y)) = at {
        set_cursor_pos(x, y);
    }
    let clicks = amount.clamp(1, 20) * 120;
    let (flags, data) = match direction.to_ascii_lowercase().as_str() {
        "up" => (MOUSEEVENTF_WHEEL, clicks as u32),
        "right" => (MOUSEEVENTF_HWHEEL, clicks as u32),
        "left" => (MOUSEEVENTF_HWHEEL, (-clicks) as u32),
        _ => (MOUSEEVENTF_WHEEL, (-clicks) as u32),
    };
    let inp = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                mouseData: data,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }];
    unsafe {
        SendInput(&inp, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn mouse_drag(x1: i32, y1: i32, x2: i32, y2: i32, steps: usize) {
    set_cursor_pos(x1, y1);
    std::thread::sleep(std::time::Duration::from_millis(12));
    let down = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_LEFTDOWN,
                ..Default::default()
            },
        },
    }];
    unsafe {
        SendInput(&down, std::mem::size_of::<INPUT>() as i32);
    }
    let steps = steps.clamp(4, 40);
    for s in 1..=steps {
        let t = s as f32 / steps as f32;
        let x = x1 + ((x2 - x1) as f32 * t).round() as i32;
        let y = y1 + ((y2 - y1) as f32 * t).round() as i32;
        set_cursor_pos(x, y);
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    let up = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_LEFTUP,
                ..Default::default()
            },
        },
    }];
    unsafe {
        SendInput(&up, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn type_unicode_text(text: &str, press_enter: bool) {
    let _ = send_text(text, press_enter);
}
pub fn send_text(text: &str, press_enter: bool) -> Result<()> {
    let mut inputs = Vec::with_capacity(text.len() * 2 + 2);
    for ch in text.encode_utf16() {
        if ch == '\r' as u16 {
            continue;
        }
        if ch == '\n' as u16 {
            push_vk(&mut inputs, 0x0D, false);
            push_vk(&mut inputs, 0x0D, true);
            continue;
        }
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wScan: ch,
                    dwFlags: KEYEVENTF_UNICODE,
                    ..Default::default()
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wScan: ch,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        });
    }
    if press_enter {
        push_vk(&mut inputs, 0x0D, false);
        push_vk(&mut inputs, 0x0D, true);
    }
    if !inputs.is_empty() {
        let n = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        ensure!(n as usize == inputs.len(), "Windows blocked keyboard input");
    }
    Ok(())
}

fn push_vk(inputs: &mut Vec<INPUT>, vk: u16, up: bool) {
    inputs.push(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                ..Default::default()
            },
        },
    });
}

fn parse_vk(token: &str) -> Option<u16> {
    let k = token.trim().to_ascii_lowercase();
    let vk = match k.as_str() {
        "ctrl" | "control" => 0x11,
        "shift" => 0x10,
        "alt" => 0x12,
        "win" | "meta" | "super" => 0x5B,
        "enter" | "return" => 0x0D,
        "esc" | "escape" => 0x1B,
        "tab" => 0x09,
        "space" => 0x20,
        "backspace" | "bksp" => 0x08,
        "delete" | "del" => 0x2E,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "plus" | "=" | "+" => 0xBB,
        "minus" | "-" => 0xBD,
        "f1" => 0x70,
        "f2" => 0x71,
        "f3" => 0x72,
        "f4" => 0x73,
        "f5" => 0x74,
        "f6" => 0x75,
        "f7" => 0x76,
        "f8" => 0x77,
        "f9" => 0x78,
        "f10" => 0x79,
        "f11" => 0x7A,
        "f12" => 0x7B,
        s if s.len() == 1 => {
            let b = s.as_bytes()[0].to_ascii_uppercase();
            if b.is_ascii_alphanumeric() {
                b as u16
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(vk)
}

pub fn send_hotkey_str(combo: &str) -> Result<()> {
    let vks: Vec<u16> = combo.split('+').filter_map(parse_vk).collect();
    ensure!(!vks.is_empty(), "Invalid hotkey '{combo}'");
    let mut inputs = Vec::with_capacity(vks.len() * 2);
    for &vk in &vks {
        push_vk(&mut inputs, vk, false);
    }
    for &vk in vks.iter().rev() {
        push_vk(&mut inputs, vk, true);
    }
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
    Ok(())
}

pub fn emergency_release_all_inputs() {
    let mut inputs = Vec::new();
    for vk in [
        0x10u16, 0x11, 0x12, 0x5B, 0x5C, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5,
    ] {
        push_vk(&mut inputs, vk, true);
    }
    inputs.push(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_LEFTUP | MOUSEEVENTF_RIGHTUP,
                ..Default::default()
            },
        },
    });
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn open_shell_target(target: &str) -> Result<()> {
    let wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let null = std::ptr::null();
    let status = unsafe { ShellExecuteW(0, null, wide.as_ptr(), null, null, 1) };
    if status <= 32 {
        bail!("Windows could not open '{target}' ({status})");
    }
    Ok(())
}

pub fn launch_app(app: &str) -> Result<String> {
    if let Some((label, path)) = crate::controls::shortcut(app) {
        open_shell_target(&path.to_string_lossy())?;
        return Ok(format!("Launched {label}"));
    }
    let low = app.trim().to_ascii_lowercase();
    let mapped = match low.as_str() {
        "calculator" | "calc" | "calc.exe" => "calc.exe",
        "notepad" | "note pad" | "notepad.exe" => "notepad.exe",
        "paint" | "ms paint" | "mspaint.exe" => "mspaint.exe",
        "explorer" | "file explorer" | "files" | "explorer.exe" => "explorer.exe",
        _ => app.trim(),
    };
    if mapped.ends_with(".exe") && !mapped.contains('\\') && !mapped.contains('/') {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let mut p = PathBuf::from(root);
        if !mapped.eq_ignore_ascii_case("explorer.exe") {
            p.push("System32");
        }
        let sys_path = p.join(mapped);
        if sys_path.is_file() {
            Command::new(sys_path).creation_flags(0x08000000).spawn()?;
            return Ok(format!("Launched {mapped}"));
        }
    }
    open_shell_target(mapped)?;
    Ok(format!("Launched {mapped}"))
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Target {
    pub id: isize,
    pub pid: u32,
    pub title: String,
    pub process_name: String,
}

impl Target {
    pub fn observe(&mut self) {
        unsafe {
            let id = GetForegroundWindow();
            let mut pid = 0;
            GetWindowThreadProcessId(id, &mut pid);
            if id == 0 || pid == 0 || pid == std::process::id() {
                return;
            }
            let mut buf = [0u16; 384];
            let n = GetWindowTextW(id, buf.as_mut_ptr(), buf.len() as i32);
            if n > 0 {
                *self = Self {
                    id,
                    pid,
                    title: String::from_utf16_lossy(&buf[..n as usize]),
                    process_name: process_name_for_pid(pid),
                };
            }
        }
    }

    pub fn context(&self) -> Result<String> {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(self.id, &mut pid);
        }
        ensure!(pid != 0 && pid == self.pid, "Target closed or changed");
        crate::controls::interact(self.id, "inspect", "", None)
    }

    pub fn is_foreground(&self) -> bool {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(self.id, &mut pid);
            self.id != 0 && pid == self.pid && GetForegroundWindow() == self.id
        }
    }
    pub fn focus(&self) -> Result<()> {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(self.id, &mut pid);
            ensure!(
                self.id != 0 && IsWindow(self.id) != 0 && self.pid == pid,
                "Select the target window first"
            );
            if IsIconic(self.id) != 0 {
                ShowWindow(self.id, 9);
            }
            SetForegroundWindow(self.id);
            ensure!(
                GetForegroundWindow() == self.id,
                "Focus the target app and retry"
            );
        }
        Ok(())
    }
}

/// Tier 0 deterministic local fast-path match.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalFastMatch {
    pub tool: &'static str,
    pub args: Value,
    pub has_trailing_clause: bool,
    pub follow_up: Option<String>,
}

impl LocalFastMatch {
    fn simple(tool: &'static str, args: Value) -> Self {
        Self {
            tool,
            args,
            has_trailing_clause: false,
            follow_up: None,
        }
    }
}

fn known_site(name: &str) -> Option<&'static str> {
    match name {
        "youtube" | "you tube" | "yt" => Some("https://www.youtube.com/"),
        "spotify" => Some("https://open.spotify.com/"),
        "google docs" | "docs" | "google doc" => Some("https://docs.google.com/"),
        "google sheets" | "sheets" => Some("https://sheets.google.com/"),
        "google slides" | "slides" => Some("https://slides.google.com/"),
        "gmail" | "google mail" => Some("https://mail.google.com/"),
        "whatsapp" | "whats app" => Some("https://web.whatsapp.com/"),
        "github" | "git hub" => Some("https://github.com/"),
        "google" => Some("https://www.google.com/"),
        "chatgpt" | "chat gpt" => Some("https://chatgpt.com/"),
        "claude" => Some("https://claude.ai/"),
        "gemini" => Some("https://gemini.google.com/"),
        "excalidraw" => Some("https://excalidraw.com/"),
        "figma" => Some("https://www.figma.com/"),
        "reddit" => Some("https://www.reddit.com/"),
        "linkedin" | "linked in" => Some("https://www.linkedin.com/"),
        "notion" => Some("https://www.notion.so/"),
        "x" | "twitter" => Some("https://x.com/"),
        "netflix" => Some("https://www.netflix.com/"),
        "twitch" => Some("https://www.twitch.tv/"),
        "wikipedia" => Some("https://www.wikipedia.org/"),
        "amazon" => Some("https://www.amazon.com/"),
        "chess" | "chess.com" => Some("https://www.chess.com/"),
        "2048" => Some("https://play2048.co/"),
        _ => None,
    }
}

fn known_folder(name: &str) -> Option<String> {
    let home = PathBuf::from(std::env::var_os("USERPROFILE")?);
    let sub = match name {
        "downloads" | "my downloads" => "Downloads",
        "desktop" | "my desktop" => "Desktop",
        "documents" | "my documents" => "Documents",
        "pictures" | "my pictures" => "Pictures",
        "videos" | "my videos" => "Videos",
        "music" | "my music" => "Music",
        _ => return None,
    };
    Some(home.join(sub).to_string_lossy().into_owned())
}

fn strip_fillers(raw: &str) -> &str {
    let original = raw.trim().trim_end_matches(['.', '!', '?', ',']).trim();
    let norm = original.to_ascii_lowercase();
    let mut rest = norm.as_str().trim();
    loop {
        let before = rest;
        for p in [
            "hey bungie",
            "bungie jump",
            "bungie",
            "uh",
            "um",
            "okay",
            "ok",
            "alright",
            "please",
            "can you",
            "could you",
            "would you",
            "just",
            "now",
            "so",
            "actually",
        ] {
            if let Some(after) = rest.strip_prefix(p) {
                if after.starts_with([' ', ',']) {
                    rest = after.trim_start_matches([' ', ',']);
                }
            }
        }
        if rest == before {
            break;
        }
    }
    &original[original.len() - rest.len()..]
}

fn split_search(query: &str) -> (&str, Option<&str>) {
    let mut quoted = false;
    for (i, ch) in query.char_indices() {
        if ch == '"' {
            quoted = !quoted;
            continue;
        }
        if quoted || ch != ' ' {
            continue;
        }
        let tail = &query[i..];
        if let Some(rest) = tail
            .strip_prefix(" and then ")
            .or_else(|| tail.strip_prefix(" then "))
            .or_else(|| tail.strip_prefix(" and "))
        {
            if [
                "play ",
                "watch ",
                "click ",
                "open ",
                "select ",
                "summarize ",
                "summarise ",
                "choose ",
                "go to ",
                "filter ",
                "sort ",
                "find ",
                "show me ",
            ]
            .iter()
            .any(|v| rest.starts_with(v))
            {
                return (query[..i].trim_end_matches([',', ' ']), Some(rest.trim()));
            }
        }
    }
    (query, None)
}

/// Tier 0 deterministic router (<15 ms, 0 LLM calls) supporting multi-clause partial launches!
pub fn route_local_fast(
    raw_goal: &str,
    is_final: bool,
    snap: Option<&UiSnapshot>,
) -> Option<LocalFastMatch> {
    let original = strip_fillers(raw_goal);
    let cmd = original.to_ascii_lowercase();
    if cmd.is_empty() {
        return None;
    }

    // 1. Self app controls
    match cmd.as_str() {
        "stop listening" | "mute mic" | "mute microphone" => {
            return Some(LocalFastMatch::simple(
                "app_control",
                json!({"action": "stop_listening"}),
            ))
        }
        "hide notch" | "hide the notch" => {
            return Some(LocalFastMatch::simple(
                "app_control",
                json!({"action": "hide_notch"}),
            ))
        }
        "show notch" | "show the notch" => {
            return Some(LocalFastMatch::simple(
                "app_control",
                json!({"action": "show_notch"}),
            ))
        }
        "open bungie" | "open bungie jump" | "show bungie" | "show bungie jump" => {
            return Some(LocalFastMatch::simple(
                "app_control",
                json!({"action": "open_window"}),
            ))
        }
        "show numbers" | "display numbers" => {
            return Some(LocalFastMatch::simple("show_numbers", json!({})))
        }
        "hide numbers" | "clear numbers" | "clear annotations" | "clear highlights" => {
            return Some(LocalFastMatch::simple("clear_annotations", json!({})))
        }
        _ => {}
    }

    // 2. Click Set-of-Mark badge ("click number 7", "click #7")
    if let Some(rest) = cmd
        .strip_prefix("click number ")
        .or_else(|| cmd.strip_prefix("click #"))
        .or_else(|| cmd.strip_prefix("press number "))
        .or_else(|| cmd.strip_prefix("select number "))
    {
        if let Ok(num) = rest.trim().parse::<usize>() {
            return Some(LocalFastMatch::simple(
                "click_number",
                json!({"number": num}),
            ));
        }
    }

    // 3. Visual locate / screen annotation ("show me where Save is", "where is Settings")
    if let Some(rest) = cmd
        .strip_prefix("show me where ")
        .or_else(|| cmd.strip_prefix("where is "))
        .or_else(|| cmd.strip_prefix("highlight "))
    {
        let q = rest
            .trim_end_matches(" is")
            .trim_end_matches(" written")
            .trim_matches(['"', '\'', ' ']);
        if q.len() >= 2 {
            if let Some(node) = snap.and_then(|s| s.find_node(None, Some(q))) {
                return Some(LocalFastMatch::simple(
                    "annotate_screen",
                    json!({"id": node.id, "label": node.name}),
                ));
            }
        }
    }

    // 4. Instant scrolling & repeat scrolling
    match cmd.as_str() {
        "scroll down" | "more down" | "go down" => {
            return Some(LocalFastMatch::simple(
                "scroll",
                json!({"direction": "down", "amount": 5}),
            ))
        }
        "scroll up" | "more up" | "go up" => {
            return Some(LocalFastMatch::simple(
                "scroll",
                json!({"direction": "up", "amount": 5}),
            ))
        }
        "scroll left" => {
            return Some(LocalFastMatch::simple(
                "scroll",
                json!({"direction": "left", "amount": 5}),
            ))
        }
        "scroll right" => {
            return Some(LocalFastMatch::simple(
                "scroll",
                json!({"direction": "right", "amount": 5}),
            ))
        }
        "go back" | "previous page" => {
            return Some(LocalFastMatch::simple("hotkey", json!({"keys": "alt+left"})))
        }
        "go forward" | "next page" => {
            return Some(LocalFastMatch::simple("hotkey", json!({"keys": "alt+right"})))
        }
        "close tab" | "close this tab" => {
            return Some(LocalFastMatch::simple("hotkey", json!({"keys": "ctrl+w"})))
        }
        "new tab" | "open new tab" => {
            return Some(LocalFastMatch::simple("hotkey", json!({"keys": "ctrl+t"})))
        }
        "next tab" => {
            return Some(LocalFastMatch::simple("hotkey", json!({"keys": "ctrl+tab"})))
        }
        "previous tab" => {
            return Some(LocalFastMatch::simple(
                "hotkey",
                json!({"keys": "ctrl+shift+tab"}),
            ))
        }
        "zoom in" => {
            return Some(LocalFastMatch::simple("hotkey", json!({"keys": "ctrl+plus"})))
        }
        "zoom out" => {
            return Some(LocalFastMatch::simple(
                "hotkey",
                json!({"keys": "ctrl+minus"}),
            ))
        }
        "refresh" | "reload" | "reload page" => {
            return Some(LocalFastMatch::simple("hotkey", json!({"keys": "ctrl+r"})))
        }
        _ => {}
    }

    // 5. Switch to open tab or window ("switch to github", "go back to notepad")
    for prefix in [
        "switch to ",
        "switch back to ",
        "go back to ",
        "return to ",
        "focus ",
    ] {
        if let Some(target) = cmd.strip_prefix(prefix) {
            if !target.contains(" and ") && !target.contains(" then ") && target.len() >= 2 {
                if let Some(tab) = snap.and_then(|s| {
                    s.tabs
                        .iter()
                        .find(|t| t.title.to_ascii_lowercase().contains(target))
                }) {
                    return Some(LocalFastMatch::simple(
                        "switch_tab",
                        json!({"target": tab.title, "id": tab.id}),
                    ));
                }
                return Some(LocalFastMatch::simple(
                    "focus_window",
                    json!({"query": target}),
                ));
            }
        }
    }

    if is_final {
        // Exact UIA targets only. Never guess between duplicate labels.
        if let Some(name) = cmd
            .strip_prefix("click on ")
            .or_else(|| cmd.strip_prefix("click "))
        {
            let mut hits = snap?.nodes.iter().filter(|n| {
                n.is_interactive()
                    && n.is_enabled
                    && !n.is_protected
                    && n.name.eq_ignore_ascii_case(name)
            });
            let hit = hits.next()?;
            if hits.next().is_none() {
                return Some(LocalFastMatch::simple(
                    "click",
                    json!({"id":hit.id,"name":hit.name}),
                ));
            }
        }

        // Playback-specific search routes (YouTube & Spotify) preserving planner follow-up
        let playback_yt = cmd
            .strip_prefix("play ")
            .or_else(|| cmd.strip_prefix("watch "))
            .and_then(|s| s.strip_suffix(" on youtube"))
            .map(|q| {
                let end = original.len() - " on youtube".len();
                &original[end - q.len()..end]
            })
            .or_else(|| {
                cmd.strip_prefix("open youtube and play ")
                    .or_else(|| cmd.strip_prefix("open youtube and watch "))
                    .map(|q| &original[original.len() - q.len()..])
            })
            .map(str::trim)
            .filter(|q| !q.is_empty());
        if let Some(query) = playback_yt {
            let encoded: String = byte_serialize(query.as_bytes()).collect();
            return Some(LocalFastMatch {
                tool: "open_url",
                args: json!({"url": format!("https://www.youtube.com/results?search_query={encoded}")}),
                has_trailing_clause: true,
                follow_up: Some(format!(
                    "YouTube search results for \"{query}\" are already open. Click the matching video result and verify playback (e.g. Pause button or watch page title). Do NOT re-search."
                )),
            });
        }

        let playback_spotify = cmd
            .strip_prefix("play ")
            .and_then(|s| s.strip_suffix(" on spotify"))
            .map(|q| {
                let end = original.len() - " on spotify".len();
                &original[end - q.len()..end]
            })
            .or_else(|| {
                cmd.strip_prefix("open spotify and play ")
                    .map(|q| &original[original.len() - q.len()..])
            })
            .map(str::trim)
            .filter(|q| !q.is_empty());
        if let Some(query) = playback_spotify {
            let encoded: String = byte_serialize(query.as_bytes()).collect();
            return Some(LocalFastMatch {
                tool: "open_url",
                args: json!({"url": format!("https://open.spotify.com/search/{encoded}")}),
                has_trailing_clause: true,
                follow_up: Some(format!(
                    "Spotify search results for \"{query}\" are already open. Start playback on the requested track and verify playback. Do NOT re-search."
                )),
            });
        }
    }

    // 6. Direct search URL shortcuts (complete utterances)
    if is_final {
        for (prefix, url) in [
            (
                "open youtube and search for ",
                "https://www.youtube.com/results?search_query=",
            ),
            (
                "open youtube and search ",
                "https://www.youtube.com/results?search_query=",
            ),
            (
                "search youtube for ",
                "https://www.youtube.com/results?search_query=",
            ),
            (
                "youtube search for ",
                "https://www.youtube.com/results?search_query=",
            ),
            ("search spotify for ", "https://open.spotify.com/search/"),
            ("search google for ", "https://www.google.com/search?q="),
            ("google ", "https://www.google.com/search?q="),
        ] {
            if let Some(q) = cmd.strip_prefix(prefix) {
                let start = cmd.len() - q.trim_start().len();
                let q = q.trim();
                let (q, follow_clause) = split_search(q);
                if !q.is_empty() {
                    let q_orig = &original[start..start + q.len()];
                    let encoded: String = byte_serialize(q_orig.as_bytes()).collect();
                    let follow_up = follow_clause.map(|tail| {
                        format!(
                            "Search results for \"{q_orig}\" are already open. Complete the remaining step: \"{tail}\" and verify the outcome. Do NOT repeat the search."
                        )
                    });
                    return Some(LocalFastMatch {
                        tool: "open_url",
                        args: json!({"url": format!("{url}{encoded}")}),
                        has_trailing_clause: follow_up.is_some(),
                        follow_up,
                    });
                }
            }
        }
    }

    // 7. Multi-clause launch prefixes ("open youtube and ..." -> fires immediately at word 3!)
    if let Some(rest) = cmd
        .strip_prefix("open ")
        .or_else(|| cmd.strip_prefix("launch "))
        .or_else(|| cmd.strip_prefix("go to "))
        .or_else(|| cmd.strip_prefix("start "))
    {
        let (head, tail) = if let Some((a, b)) = rest.split_once(" and ") {
            (a.trim(), b.trim())
        } else if let Some((a, b)) = rest.split_once(" then ") {
            (a.trim(), b.trim())
        } else if let Some(a) = rest.strip_suffix(" and") {
            (a.trim(), "and")
        } else {
            (rest.trim(), "")
        };
        let target = head
            .strip_prefix("the ")
            .or_else(|| head.strip_prefix("my "))
            .unwrap_or(head)
            .trim();
        let has_trailing = !is_final || !tail.is_empty();
        let follow_up = (!tail.is_empty() && tail != "and").then(|| {
            format!("Opened \"{target}\". Complete the remaining step: \"{tail}\".")
        });

        if let Some(folder) = known_folder(target) {
            return Some(LocalFastMatch {
                tool: "open_path",
                args: json!({"path": folder}),
                has_trailing_clause: has_trailing,
                follow_up,
            });
        }
        if let Some(url) = known_site(target) {
            return Some(LocalFastMatch {
                tool: "open_url",
                args: json!({"url": url}),
                has_trailing_clause: has_trailing,
                follow_up,
            });
        }
        if matches!(
            target,
            "calculator"
                | "calc"
                | "notepad"
                | "note pad"
                | "paint"
                | "ms paint"
                | "explorer"
                | "file explorer"
                | "files"
        ) {
            return Some(LocalFastMatch {
                tool: "open_app",
                args: json!({"app": target}),
                has_trailing_clause: has_trailing,
                follow_up,
            });
        }
        if let Some((label, _)) = crate::controls::shortcut(target) {
            return Some(LocalFastMatch {
                tool: "open_app",
                args: json!({"app": label}),
                has_trailing_clause: has_trailing,
                follow_up,
            });
        }
    }

    None
}

// Legacy Action enum preserved for `--check-command`, offline chaining, and unit tests
#[derive(Debug, PartialEq)]
pub enum Action {
    App(&'static str),
    Shortcut(String, PathBuf),
    Switch(String),
    Control(&'static str, String),
    Site(String),
    Wheel(i32),
    Keys(&'static [u8]),
}

pub fn parse(text: &str) -> Option<Action> {
    let clean = text.trim().trim_end_matches(['.', '!', '?']).trim();
    if clean.to_ascii_lowercase().starts_with("type ") && clean.len() > 5 {
        return Some(Action::Control("type", text.trim()[5..].to_string()));
    }
    let normalized = clean.replace(", ", " ");
    let clean = normalized.trim();
    let low = clean.to_ascii_lowercase();
    let mut command = low.as_str();
    for prefix in [
        "hey bungie ",
        "could you ",
        "can you ",
        "please ",
    ] {
        command = command.strip_prefix(prefix).unwrap_or(command);
    }
    if matches!(command, "show controls" | "list controls" | "show buttons") {
        return Some(Action::Control("list", String::new()));
    }
    for (prefix, verb) in [
        ("click on ", "click"),
        ("click ", "click"),
        ("select ", "click"),
        ("type ", "type"),
        ("switch to ", "switch"),
        ("focus ", "switch"),
    ] {
        if let Some(rest) = command.strip_prefix(prefix) {
            let content = clean.get(clean.len() - rest.len()..)?.trim();
            if content.is_empty() {
                return None;
            }
            return Some(if verb == "switch" {
                Action::Switch(content.into())
            } else {
                Action::Control(verb, content.into())
            });
        }
    }
    let what = command
        .strip_prefix("open ")
        .or_else(|| command.strip_prefix("launch "))
        .or_else(|| command.strip_prefix("start "));
    if let Some(dest) = what {
        let dest = dest.strip_prefix("the ").unwrap_or(dest);
        match dest {
            "calculator" | "the calculator" | "calc" => return Some(Action::App("calc.exe")),
            "notepad" | "note pad" => return Some(Action::App("notepad.exe")),
            "paint" => return Some(Action::App("mspaint.exe")),
            "file explorer" | "explorer" => return Some(Action::App("explorer.exe")),
            _ => {
                if let Some(url) = known_site(dest) {
                    return Some(Action::Site(url.into()));
                }
                if let Some((label, path)) = crate::controls::shortcut(dest) {
                    return Some(Action::Shortcut(label, path));
                }
            }
        }
    }
    for (prefix, url) in [
        (
            "open you tube and search for ",
            "https://www.youtube.com/results?search_query=",
        ),
        (
            "youtube search for ",
            "https://www.youtube.com/results?search_query=",
        ),
        (
            "open youtube and search for ",
            "https://www.youtube.com/results?search_query=",
        ),
        (
            "open youtube and search ",
            "https://www.youtube.com/results?search_query=",
        ),
        (
            "search youtube for ",
            "https://www.youtube.com/results?search_query=",
        ),
        ("search google for ", "https://www.google.com/search?q="),
        ("google ", "https://www.google.com/search?q="),
        ("search for ", "https://www.google.com/search?q="),
    ] {
        if let Some(q) = command.strip_prefix(prefix) {
            let original = clean.get(clean.len() - q.len()..)?.trim();
            if original.is_empty() {
                return None;
            }
            return Some(Action::Site(format!(
                "{url}{}",
                byte_serialize(original.as_bytes()).collect::<String>()
            )));
        }
    }
    match command {
        "scroll down" | "scroll down please" => Some(Action::Wheel(-480)),
        "scroll up" => Some(Action::Wheel(480)),
        "new tab" | "open new tab" => Some(Action::Keys(&[17, 84])),
        "next tab" => Some(Action::Keys(&[17, 9])),
        "previous tab" => Some(Action::Keys(&[17, 16, 9])),
        "go back" => Some(Action::Keys(&[18, 37])),
        "go forward" => Some(Action::Keys(&[18, 39])),
        "find on page" => Some(Action::Keys(&[17, 70])),
        "zoom in" => Some(Action::Keys(&[17, 187])),
        "zoom out" => Some(Action::Keys(&[17, 189])),
        _ => None,
    }
}

impl Action {
    pub fn describe(&self) -> String {
        match self {
            Self::Shortcut(label, _) => format!("Launch {label}"),
            Self::Switch(name) => format!("Switch to {name}"),
            Self::Control("list", _) => "Show accessible controls".into(),
            Self::Control(verb, text) => format!("{verb} {text}"),
            Self::App(exe) => format!("Launch {exe}"),
            Self::Site(url) => format!("Open {url}"),
            Self::Wheel(n) => format!(
                "Scroll {} in the target window",
                if *n > 0 { "up" } else { "down" }
            ),
            Self::Keys(keys) => format!(
                "Press {}",
                keys.iter()
                    .map(|k| match k {
                        17 => "Ctrl",
                        16 => "Shift",
                        18 => "Alt",
                        9 => "Tab",
                        37 => "Left",
                        39 => "Right",
                        70 => "F",
                        84 => "T",
                        187 => "+",
                        189 => "-",
                        _ => "?",
                    })
                    .collect::<Vec<_>>()
                    .join(" + ")
            ),
        }
    }

    #[cfg(test)]
    pub fn automatic(&self) -> bool {
        match self {
            Self::Control("list", _) => true,
            Self::Control("click", name) => crate::controls::navigational(name),
            Self::Control(_, _) => false,
            Self::Shortcut(label, _) => {
                matches!(
                    label.to_ascii_lowercase().as_str(),
                    "brave"
                        | "google chrome"
                        | "microsoft edge"
                        | "word"
                        | "excel"
                        | "powerpoint"
                        | "visual studio code"
                        | "discord"
                        | "spotify"
                        | "firefox"
                        | "steam"
                        | "slack"
                        | "zoom"
                ) || label.starts_with("JetBrains Rider ")
            }
            _ => true,
        }
    }

    pub fn execute(&self, target: &Target, secondary: bool) -> Result<String> {
        match self {
            Self::Shortcut(label, path) => {
                ensure!(
                    crate::controls::catalog().get(label) == Some(path) && path.is_file(),
                    "Shortcut not available"
                );
                open_shell_target(&path.to_string_lossy())?;
            }
            Self::Switch(name) => {
                let title = crate::controls::switch_to(name)?;
                return Ok(format!("Switched to {title}"));
            }
            Self::Control(verb, query) => {
                target.focus()?;
                return crate::controls::interact(
                    target.id,
                    verb,
                    query,
                    secondary.then_some(target),
                );
            }
            Self::App(app) => {
                let _ = launch_app(app)?;
            }
            Self::Site(url) => {
                ensure!(url.starts_with("https://"), "Only HTTPS is supported");
                open_shell_target(url)?;
            }
            Self::Wheel(n) => {
                target.focus()?;
                let dir = if *n > 0 { "up" } else { "down" };
                if secondary {
                    let (x, y) = crate::pointer::center(target)?;
                    crate::pointer::scroll(target, x, y, dir, 4)?;
                } else {
                    mouse_scroll(dir, 4, None);
                }
            }
            Self::Keys(keys) => {
                target.focus()?;
                ensure!(
                    ![16, 17, 18, 91, 92].iter().any(|&k| pressed(k)),
                    "Release modifier keys first"
                );
                let mut inputs = Vec::new();
                for &k in *keys {
                    push_vk(&mut inputs, k as u16, false);
                }
                for &k in keys.iter().rev() {
                    push_vk(&mut inputs, k as u16, true);
                }
                unsafe {
                    SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
                }
            }
        }
        Ok(self.describe())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_up_is_not_part_of_query() {
        let route = |s| route_local_fast(s, true, None).unwrap();
        let yt = route("Open YouTube and search for Rust tutorials and play the first one.");
        assert!(yt.has_trailing_clause);
        assert!(yt.args["url"].as_str().unwrap().ends_with("Rust+tutorials"));
        assert!(yt.follow_up.as_deref().unwrap().contains("play the first one"));
        assert!(!route("Search YouTube for Rust and C++").has_trailing_clause);
        assert!(!route("Search YouTube for \"learn and play games\"").has_trailing_clause);
        let play_yt = route("Play rust tutorials on youtube");
        assert!(play_yt.has_trailing_clause);
        assert!(play_yt.follow_up.as_deref().unwrap().contains("verify playback"));
        let play_sp = route("Play lo-fi beats on Spotify");
        assert!(play_sp.has_trailing_clause);
        assert!(play_sp.args["url"]
            .as_str()
            .unwrap()
            .contains("open.spotify.com/search/lo-fi"));
    }
    #[test]
    fn spoken_words_urls_and_tier0_fast_router() {
        assert_eq!(
            parse("Please open note pad."),
            Some(Action::App("notepad.exe"))
        );
        assert_eq!(
            parse("Open YouTube and search for C++"),
            Some(Action::Site(
                "https://www.youtube.com/results?search_query=C%2B%2B".into()
            ))
        );
        assert_eq!(parse("Open PowerShell"), None);
        assert!(parse("Could you please open Calculator?")
            .unwrap()
            .automatic());
        assert!(parse("Show controls").unwrap().automatic());
        assert!(!parse("Click Send").unwrap().automatic());
        assert!(!parse("Type hello").unwrap().automatic());

        // Tier 0 partial mid-sentence launch
        let yt = route_local_fast("open youtube and", false, None).unwrap();
        assert_eq!(yt.tool, "open_url");
        assert!(yt.has_trailing_clause);

        let nums = route_local_fast("show numbers", true, None).unwrap();
        assert_eq!(nums.tool, "show_numbers");
    }
}
