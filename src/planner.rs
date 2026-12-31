use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::{mpsc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use std::sync::atomic::{AtomicU64, Ordering};
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub(crate) struct WarmSession {
    generation: u64,
    pub(crate) exe: String,
    child: Child,
    rx: mpsc::Receiver<String>,
    pub(crate) seq: u64,
    pub(crate) session_id: String,
    pub(crate) turns_in_session: usize,
}

impl Drop for WarmSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl WarmSession {
    pub(crate) fn spawn_io(exe: &str, args: &[&str]) -> Result<Self> {
        let cwd = std::env::temp_dir().join("BungieJump-planner");
        std::fs::create_dir_all(&cwd)?;
        let mut child = Command::new(exe)
            .args(args)
            .current_dir(&cwd)
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("Failed to start {exe}"))?;
        let stdout = child.stdout.take().context("No ACP stdout")?;
        let (tx, rx) = mpsc::sync_channel(256);
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            generation: GENERATION.load(Ordering::Acquire),
            exe: exe.to_string(),
            child,
            rx,
            seq: 0,
            session_id: String::new(),
            turns_in_session: 0,
        })
    }
    fn spawn(exe: &str, args: &[&str]) -> Result<Self> {
        let mut sess = Self::spawn_io(exe, args)?;
        let mut dummy = String::new();
        sess.call(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false
                }
            }),
            &mut dummy,
            None,
        )?;
        let _ = sess.call(
            "authenticate",
            json!({ "methodId": "oauth-personal" }),
            &mut dummy,
            None,
        );
        sess.new_session()?;
        Ok(sess)
    }

    pub(crate) fn is_alive(&mut self) -> bool {
        self.current() && matches!(self.child.try_wait(), Ok(None))
    }

    fn new_session(&mut self) -> Result<()> {
        let cwd = std::env::temp_dir().join("BungieJump-planner");
        let mut dummy = String::new();
        let res = self.call(
            "session/new",
            json!({ "cwd": cwd, "mcpServers": [] }),
            &mut dummy,
            None,
        )?;
        self.session_id = res["sessionId"]
            .as_str()
            .context("ACP session/new returned no sessionId")?
            .to_string();
        self.turns_in_session = 0;
        Ok(())
    }

    fn current(&self) -> bool {
        self.generation == GENERATION.load(Ordering::Acquire)
    }
    pub(crate) fn next_json(&mut self, until: Instant) -> Result<Value> {
        loop {
            ensure!(self.current(), "CLI request cancelled");
            let rem = until.saturating_duration_since(Instant::now());
            ensure!(!rem.is_zero(), "{} timed out. Check sign-in.", self.exe);
            match self.rx.recv_timeout(rem.min(Duration::from_millis(100))) {
                Ok(line) => {
                    if let Ok(v) = serde_json::from_str(&line) {
                        return Ok(v);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => bail!("{} closed. Check CLI version and login.", self.exe),
            }
        }
    }
    pub(crate) fn send(&mut self, v: Value) -> Result<()> {
        ensure!(self.current(), "CLI request cancelled");
        let stdin = self.child.stdin.as_mut().context("ACP stdin closed")?;
        writeln!(stdin, "{v}")?;
        stdin.flush()?;
        Ok(())
    }

    fn call<'a, 'b>(
        &mut self,
        method: &str,
        params: Value,
        text: &mut String,
        mut on_thought: Option<&'a mut (dyn FnMut(&str) + 'b)>,
    ) -> Result<Value> {
        self.seq += 1;
        let id = self.seq;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let v = self.next_json(deadline)?;
            if let Some(op) = v["method"].as_str() {
                if !v["id"].is_null() {
                    if op == "session/request_permission" {
                        self.send(json!({
                            "jsonrpc": "2.0",
                            "id": v["id"],
                            "result": { "outcome": { "outcome": "cancelled" } }
                        }))?;
                    } else {
                        self.send(json!({
                            "jsonrpc": "2.0",
                            "id": v["id"],
                            "error": { "code": -32601, "message": "Unavailable" }
                        }))?;
                    }
                } else if op == "session/update" {
                    let kind = v["params"]["update"]["sessionUpdate"]
                        .as_str()
                        .unwrap_or("");
                    let chunk = v["params"]["update"]["content"]["text"]
                        .as_str()
                        .unwrap_or("");
                    if kind == "agent_message_chunk" {
                        if let Some(cb) = on_thought.as_deref_mut() {
                            cb(chunk);
                        }

                        text.push_str(chunk);
                        ensure!(text.len() < 32_768, "Plan exceeded safety response limit");
                    }
                }
            } else if v["id"].as_u64() == Some(id) {
                if !v["error"].is_null() {
                    bail!("ACP {method}: {}", v["error"]["message"]);
                }
                return Ok(v["result"].clone());
            }
        }
    }

    fn prompt<'a, 'b>(
        &mut self,
        prompt: &str,
        on_thought: Option<&'a mut (dyn FnMut(&str) + 'b)>,
    ) -> Result<String> {
        let mut text = String::new();
        let sid = self.session_id.clone();
        self.call(
            "session/prompt",
            json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": prompt }] }),
            &mut text,
            on_thought,
        )?;
        self.turns_in_session += 1;
        Ok(text)
    }
}

fn pool() -> &'static Mutex<Option<WarmSession>> {
    static POOL: OnceLock<Mutex<Option<WarmSession>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(None))
}

/// Drops any warm ACP child process (e.g. on provider switch or hard Stop).
pub fn reset_warm() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
    if let Ok(mut guard) = crate::cli::SESSION.try_lock() {
        guard.take();
    }
    if let Ok(mut guard) = pool().try_lock() {
        guard.take();
    }
}

/// Runs a turn on a persistent warm ACP session (`agy.exe acp --stdio --sandbox` or `opencode acp`),
/// keeping 0 ms cold start across turns and automatically rolling over every 10 turns!
pub fn ask_warm<'a, 'b>(
    exe: &str,
    args: &[&str],
    prompt: &str,
    force_new_session: bool,
    mut on_thought: Option<&'a mut (dyn FnMut(&str) + 'b)>,
) -> Result<String> {
    let mut guard = pool()
        .lock()
        .map_err(|_| anyhow::anyhow!("ACP lock poisoned"))?;
    let need_spawn = match guard.as_mut() {
        Some(s) => s.exe != exe || !s.is_alive(),
        None => true,
    };
    if need_spawn {
        *guard = Some(WarmSession::spawn(exe, args)?);
    }
    let sess = guard.as_mut().unwrap();
    if force_new_session || sess.turns_in_session >= 10 {
        if sess.new_session().is_err() {
            *guard = Some(WarmSession::spawn(exe, args)?);
        }
    }
    let sess = guard.as_mut().unwrap();
    let res = match &mut on_thought {
        Some(f) => sess.prompt(prompt, Some(*f)),
        None => sess.prompt(prompt, None),
    };
    match res {
        Ok(out) => Ok(out),
        Err(e) if !guard.as_ref().unwrap().current() => {
            guard.take();
            Err(e)
        }
        Err(_) => {
            // One clean reconnect retry if the warm CLI died between turns
            *guard = Some(WarmSession::spawn(exe, args)?);
            guard.as_mut().unwrap().prompt(prompt, on_thought)
        }
    }
}

#[allow(dead_code)]
pub fn ask(prompt: &str) -> Result<String> {
    ask_warm(
        "agy.exe",
        &["acp", "--stdio", "--sandbox"],
        prompt,
        false,
        None,
    )
}
