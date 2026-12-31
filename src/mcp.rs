//! Built-in JSON-RPC 2.0 MCP Server (`bungie-jump.exe --mcp`).
//! Exposes `desktop_observe`, `desktop_act`, `desktop_status`, and `desktop_stop` over stdio,
//! enforcing `excluded_apps`, `verify_live_target`, and `approval_label` safety guards.

use crate::controls::{TargetVerification, UiaEngine};
use crate::gate::{approval_label, is_app_excluded};
use crate::speech::Settings;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

pub fn tool_catalog() -> Value {
    json!([
        {
            "name": "desktop_observe",
            "description": "Observe the active Windows foreground window via UI Automation (UIA) DOM (respects excluded_apps and redacts password fields).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_nodes": { "type": "integer", "default": 75, "minimum": 10, "maximum": 200 }
                }
            }
        },
        {
            "name": "desktop_act",
            "description": "Execute a single Bungie Jump desktop tool (click, type_text, toggle, scroll, hotkey, open_url, open_app, focus_window, screenshot) with live UIA verification and consent guards.",
            "inputSchema": {
                "type": "object",
                "required": ["tool"],
                "properties": {
                    "tool": { "type": "string" },
                    "args": { "type": "object", "default": {} }
                }
            }
        },
        {
            "name": "desktop_status",
            "description": "Return Bungie Jump version, foreground window info, and active privacy/safety settings.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "desktop_stop",
            "description": "Emergency stop: immediately release all synthetic held keys and mouse buttons.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

fn text_result(text: impl Into<String>, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": text.into() }],
        "isError": is_error
    })
}

pub fn handle_protocol_message(msg: &Value) -> std::result::Result<Option<Value>, (Value, String, Value)> {
    let method = msg["method"].as_str().unwrap_or("");
    let id = msg.get("id").cloned();
    if id.is_none() || method.starts_with("notifications/") {
        return Ok(None);
    }
    let id = id.unwrap();
    match method {
        "initialize" => Ok(Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "bungie-jump", "version": env!("CARGO_PKG_VERSION") }
            }
        }))),
        "ping" => Ok(Some(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))),
        "tools/list" => Ok(Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": tool_catalog() }
        }))),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
            let args = msg["params"]["arguments"].clone();
            Err((id, name, if args.is_object() { args } else { json!({}) }))
        }
        other => Ok(Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {other}") }
        }))),
    }
}

fn dispatch_tool(name: &str, args: &Value, cfg: &Settings) -> Value {
    match name {
        "desktop_stop" => {
            crate::desktop::emergency_release_all_inputs();
            text_result("Released all held synthetic keyboard and mouse inputs.", false)
        }
        "desktop_status" => {
            let snap = UiaEngine::global().snapshot(None, 10).ok();
            let payload = json!({
                "name": "bungie-jump",
                "version": env!("CARGO_PKG_VERSION"),
                "autopilot": cfg.autopilot,
                "confirm_consequential": cfg.confirm_consequential,
                "excluded_apps_count": cfg.excluded_apps.len(),
                "foreground": snap.map(|s| json!({
                    "title": s.window.title,
                    "process": s.window.process_name,
                    "hwnd": s.window.hwnd,
                    "excluded": is_app_excluded(&cfg.excluded_apps, &s.window.process_name, &s.window.title)
                }))
            });
            text_result(serde_json::to_string_pretty(&payload).unwrap_or_default(), false)
        }
        "desktop_observe" => {
            let max_nodes = args["max_nodes"].as_u64().unwrap_or(75).clamp(10, 200) as usize;
            match UiaEngine::global().snapshot(None, max_nodes) {
                Ok(snap) => {
                    if is_app_excluded(&cfg.excluded_apps, &snap.window.process_name, &snap.window.title) {
                        text_result(format!("Blocked: '{}' is in excluded_apps.", snap.window.process_name), true)
                    } else {
                        text_result(snap.to_compact_prompt(max_nodes), false)
                    }
                }
                Err(e) => text_result(format!("Observe failed: {e:#}"), true),
            }
        }
        "desktop_act" => {
            let tool = args["tool"].as_str().unwrap_or("");
            if tool.is_empty() {
                return text_result("Missing required field 'tool'.", true);
            }
            let targs = if args["args"].is_object() { args["args"].clone() } else { json!({}) };
            let snap = UiaEngine::global().snapshot(None, 75).ok();
            if let Some(ref s) = snap {
                if is_app_excluded(&cfg.excluded_apps, &s.window.process_name, &s.window.title) {
                    return text_result(format!("Blocked: '{}' is in excluded_apps.", s.window.process_name), true);
                }
            }
            if cfg.confirm_consequential {
                if let Some(label) = approval_label(tool, &targs, snap.as_ref(), None) {
                    return text_result(format!("Blocked consequential MCP action pending human approval: {label}"), true);
                }
            }
            match execute_mcp_tool(tool, &targs, snap.as_ref(),cfg.secondary_cursor) {
                Ok(msg) => text_result(msg, false),
                Err(e) => text_result(format!("Action failed: {e:#}"), true),
            }
        }
        _ => text_result(format!("Unknown MCP tool '{name}'"), true),
    }
}

fn execute_mcp_tool(tool: &str, args: &Value, snap: Option<&crate::controls::UiSnapshot>,secondary:bool) -> Result<String> {
    let mut target=crate::desktop::Target::default();
    if secondary && matches!(tool,"scroll"|"click"|"toggle"){
        target.observe();
        anyhow::ensure!(snap.is_some_and(|s|s.window.hwnd==target.id && s.window.pid==target.pid && target.id!=0),"Target changed");
    }
    match tool {
        "open_url" => {
            let url = args["url"].as_str().unwrap_or("");
            crate::desktop::open_shell_target(url)?;
            Ok(format!("Opened {url}"))
        }
        "open_app" => {
            let app = args["app"].as_str().unwrap_or("");
            crate::desktop::launch_app(app)
        }
        "scroll" => {
            let dir = args["direction"].as_str().unwrap_or("down");
            let amt = args["amount"].as_i64().unwrap_or(5) as i32;
            if secondary{
                let (x,y)=crate::pointer::center(&target)?;
                crate::pointer::scroll(&target,x,y,dir,amt)?;
            }else{crate::desktop::mouse_scroll(dir,amt,None);}
            Ok(format!("Scrolled {dir}"))
        }
        "hotkey" => {
            let keys = args["keys"].as_str().unwrap_or("");
            crate::desktop::send_hotkey_str(keys)?;
            Ok(format!("Pressed {keys}"))
        }
        "type_text" => {
            let text = args["text"].as_str().unwrap_or("");
            let enter = args["press_enter"] == true || args["pressEnter"] == true;
            crate::desktop::type_unicode_text(text, enter);
            Ok(format!("Typed {} chars", text.len()))
        }
        "focus_window" => {
            let q = args["query"].as_str().unwrap_or("");
            let title = crate::controls::switch_to(q)?;
            Ok(format!("Focused {title}"))
        }
        "click" | "toggle" => {
            if let Some(id) = args["id"].as_str() {
                if let Some(node) = snap.and_then(|s| s.find_node(Some(id), None)) {
                    match UiaEngine::global().verify_target(id, &node.role, &node.name, node.rect)? {
                        TargetVerification::ProtectedField { name } => anyhow::bail!("Protected field '{name}'"),
                        TargetVerification::StaleTarget { reason } => anyhow::bail!("Stale target: {reason}"),
                        _ => {}
                    }
                    let res = if tool == "toggle" {
                        UiaEngine::global().toggle(id)?
                    } else {
                        UiaEngine::global().invoke(id)?
                    };
                    if !res.used_pattern {
                        let (cx, cy) = res.center.unwrap_or_else(|| node.center());
                        if secondary{crate::pointer::click(&target,cx,cy,args["right"]==true,args["double"]==true)?;}
                        else{crate::desktop::mouse_click(cx,cy,args["right"]==true,args["double"]==true);}
                    }
                    return Ok(res.message);
                }
            }
            if let (Some(x), Some(y)) = (args["x"].as_i64(), args["y"].as_i64()) {
                if secondary{crate::pointer::click(&target,i32::try_from(x)?,i32::try_from(y)?,args["right"]==true,args["double"]==true)?;}
                else{crate::desktop::mouse_click(x as i32,y as i32,args["right"]==true,args["double"]==true);}
                return Ok(format!("Clicked @({x},{y})"));
            }
            anyhow::bail!("Missing valid click target")
        }
        "screenshot" => {
            let shot = crate::vision::capture_screenshot_png(None, 854, &[])?;
            Ok(format!("Captured {}x{} PNG ({} ms, {} bytes)", shot.img_w, shot.img_h, shot.elapsed_ms, shot.bytes))
        }
        other => anyhow::bail!("Unsupported MCP tool '{other}'"),
    }
}

pub fn run_stdio_server() -> Result<()> {
    crate::desktop::enable_dpi_awareness();
    let cfg = Settings::load();
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let reply = match handle_protocol_message(&msg) {
            Ok(Some(v)) => Some(v),
            Ok(None) => None,
            Err((id, name, args)) => Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": dispatch_tool(&name, &args, &cfg)
            })),
        };
        if let Some(v) = reply {
            writeln!(stdout, "{v}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_protocol_initialize_and_list() {
        let init = handle_protocol_message(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}))
            .unwrap()
            .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "bungie-jump");
        let list = handle_protocol_message(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
            .unwrap()
            .unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 4);
    }
}
