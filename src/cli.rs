//! Line-delimited stdio protocols for long-running CLI model sessions.
use super::planner::WarmSession;
use crate::provider::ReasoningEffort;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

pub static SESSION: Mutex<Option<(WarmSession, ReasoningEffort)>> = Mutex::new(None);

fn claude_event(event: &Value, cb: &mut Option<&mut dyn FnMut(&str)>) -> Result<Option<String>> {
    match event["type"].as_str() {
        Some("stream_event") => {
            if let Some(chunk) = event["event"]["delta"]["text"].as_str() {
                if let Some(f) = cb.as_deref_mut() {
                    f(chunk)
                }
            }
        }
        Some("result") => {
            ensure!(
                event["is_error"] != true && event["subtype"] == "success",
                "Claude Code could not complete this turn. Check CLI login and usage."
            );
            return Ok(Some(
                event["result"]
                    .as_str()
                    .context("Claude returned no result")?
                    .to_owned(),
            ));
        }
        _ => {}
    }
    Ok(None)
}

#[derive(Default)]
struct CodexReply {
    turn: String,
    final_text: Option<String>,
}
impl CodexReply {
    fn event(
        &mut self,
        v: &Value,
        tid: &str,
        cb: &mut Option<&mut dyn FnMut(&str)>,
    ) -> Result<Option<String>> {
        let p = &v["params"];
        if p["threadId"] != tid {
            return Ok(None);
        }
        match v["method"].as_str() {
            Some("item/agentMessage/delta") if p["turnId"] == self.turn => {
                if let (Some(f), Some(s)) = (cb.as_deref_mut(), p["delta"].as_str()) {
                    f(s)
                }
            }
            Some("item/completed")
                if p["turnId"] == self.turn && p["item"]["type"] == "agentMessage" =>
            {
                self.final_text = p["item"]["text"].as_str().map(str::to_owned);
            }
            Some("turn/completed") if p["turn"]["id"] == self.turn => {
                ensure!(
                    p["turn"]["status"] == "completed",
                    "Codex turn failed or interrupted"
                );
                return Ok(Some(
                    self.final_text
                        .take()
                        .context("Codex returned no final message")?,
                ));
            }
            _ => {}
        }
        Ok(None)
    }
}

impl WarmSession {
    fn rpc(&mut self, method: &str, params: Value, until: Instant) -> Result<Value> {
        self.seq += 1;
        self.send(json!({"id":self.seq,"method":method,"params":params}))?;
        loop {
            let v = self.next_json(until)?;
            if self.reject_call(&v)? {
                continue;
            }
            if v["id"] == self.seq {
                ensure!(
                    v["error"].is_null(),
                    "Codex {method} failed. Check CLI version and sign-in."
                );
                return Ok(v["result"].clone());
            }
        }
    }
    fn reject_call(&mut self, v: &Value) -> Result<bool> {
        if !v["id"].is_null() && v["method"].is_string() {
            self.send(json!({"id":v["id"],"error":{"code":-32601,"message":"No tools or permissions available"}}))?;
            return Ok(true);
        }
        Ok(false)
    }
    fn codex_turn(
        &mut self,
        prompt: &str,
        effort: ReasoningEffort,
        mut cb: Option<&mut dyn FnMut(&str)>,
    ) -> Result<String> {
        let until = Instant::now() + Duration::from_secs(90);
        if self.session_id.is_empty() {
            self.rpc(
                "initialize",
                json!({"clientInfo":{"name":"bungie_jump","version":env!("CARGO_PKG_VERSION")}}),
                until,
            )?;
            self.send(json!({"method":"initialized","params":{}}))?;
            let r=self.rpc("thread/start",json!({"ephemeral":true,"approvalPolicy":"on-request","sandbox":"read-only","developerInstructions":"Only return a JSON plan. Do not run any tools or commands."}),until)?;
            self.session_id = r["thread"]["id"].as_str().context("No thread ID")?.into();
        }
        let turn_params = codex_turn_params(&self.session_id, prompt, effort);
        let r = self.rpc("turn/start", turn_params, until)?;
        let mut answer = CodexReply {
            turn: r["turn"]["id"].as_str().context("No turn ID")?.into(),
            final_text: None,
        };
        loop {
            let v = self.next_json(until)?;
            if self.reject_call(&v)? {
                continue;
            }
            if let Some(text) = answer.event(&v, &self.session_id, &mut cb)? {
                return Ok(text);
            }
        }
    }
    fn claude_turn(
        &mut self,
        prompt: &str,
        mut cb: Option<&mut dyn FnMut(&str)>,
    ) -> Result<String> {
        self.send(json!({"type":"user","message":{"role":"user","content":prompt}}))?;
        let until = Instant::now() + Duration::from_secs(90);
        loop {
            let v = self.next_json(until)?;
            if let Some(text) = claude_event(&v, &mut cb)? {
                return Ok(text);
            }
        }
    }
}

pub(crate) fn claude_args(effort: ReasoningEffort) -> Vec<&'static str> {
    let mut args = vec![
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--include-partial-messages",
        "--verbose",
        "--no-session-persistence",
        "--tools",
        "",
    ];
    match effort {
        ReasoningEffort::None | ReasoningEffort::Low => args.extend(["--effort", "low"]),
        ReasoningEffort::Medium => args.extend(["--effort", "medium"]),
    }
    args
}

pub(crate) fn codex_turn_params(thread_id: &str, prompt: &str, effort: ReasoningEffort) -> Value {
    let eff = match effort {
        ReasoningEffort::None => "minimal",
        ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
    };
    json!({
        "threadId": thread_id,
        "effort": eff,
        "input": [{"type": "text", "text": prompt}]
    })
}

pub fn ask(
    exe: &str,
    prompt: &str,
    effort: ReasoningEffort,
    new: bool,
    cb: Option<&mut dyn FnMut(&str)>,
) -> Result<String> {
    let mut pool = SESSION
        .lock()
        .map_err(|_| anyhow::anyhow!("CLI session unavailable"))?;
    if new
        || pool.as_mut().is_none_or(|(s, eff)| {
            s.exe != exe || *eff != effort || !s.is_alive() || s.turns_in_session >= 10
        })
    {
        *pool = None;
        let args: Vec<&str> = match exe {
            "claude" => claude_args(effort),
            "codex" => vec!["app-server"],
            _ => bail!("Unsupported CLI"),
        };
        *pool = Some((WarmSession::spawn_io(exe, &args)?, effort));
    }
    let (s, _) = pool.as_mut().unwrap();
    let result = if exe == "claude" {
        s.claude_turn(prompt, cb)
    } else {
        s.codex_turn(prompt, effort, cb)
    };
    if result.is_err() {
        *pool = None
    } else {
        s.turns_in_session += 1
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn claude_result_is_authoritative() {
        let mut text = String::new();
        let mut f = |s: &str| text.push_str(s);
        let mut cb: Option<&mut dyn FnMut(&str)> = Some(&mut f);
        assert!(claude_event(
            &json!({"type":"stream_event","event":{"delta":{"text":"half"}}}),
            &mut cb
        )
        .unwrap()
        .is_none());
        assert_eq!(
            claude_event(
                &json!({"type":"result","subtype":"success","result":"complete"}),
                &mut cb
            )
            .unwrap()
            .unwrap(),
            "complete"
        );
        assert_eq!(text, "half");
    }
    #[test]
    fn ignores_stale_codex_messages() {
        let mut answer = CodexReply {
            turn: "current".into(),
            ..Default::default()
        };
        for id in ["current", "old"] {
            answer.event(&json!({"method":"item/completed","params":{"threadId":"thread","turnId":id,"item":{"type":"agentMessage","text":id}}}),"thread",&mut None).unwrap();
        }
        assert_eq!(answer.event(&json!({"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"current","status":"completed"}}}),"thread",&mut None).unwrap().unwrap(),"current")
    }

    #[test]
    fn cli_effort_flags_and_params_change_with_setting() {
        assert!(claude_args(ReasoningEffort::Low)
            .windows(2)
            .any(|w| w == ["--effort", "low"]));
        assert!(claude_args(ReasoningEffort::Medium)
            .windows(2)
            .any(|w| w == ["--effort", "medium"]));
        assert_eq!(
            codex_turn_params("t1", "hi", ReasoningEffort::None)["effort"],
            "minimal"
        );
        assert_eq!(
            codex_turn_params("t1", "hi", ReasoningEffort::Low)["effort"],
            "low"
        );
        assert_eq!(
            codex_turn_params("t1", "hi", ReasoningEffort::Medium)["effort"],
            "medium"
        );
    }
}
