use crate::{
    agenda::{AgendaChange, TaskAgenda},
    controls::{TargetVerification, UiSnapshot, UiaEngine},
    desktop::{self, Target},
    gate::{is_app_excluded, ActionKey, ExecutionGate, GateVerdict, TraceRun},
    overlay::{Activity, OverlayState},
    provider::*,
    speech::Settings,
    steer::{CancelFence, SteerDecision, SteerSignal},
    vision::{capture_cv_frame, capture_screenshot_png, LumaFrame, SomCandidate},
};
use anyhow::{bail, Context, Result};
use eframe::egui;
use serde_json::json;
use std::{
    collections::VecDeque,
    io::Write,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone)]
pub enum AppSideCommand {
    StopListening,
    HideNotch,
    ShowNotch,
    OpenWindow,
}

#[derive(Debug, Clone)]
struct CompactedMemory {
    summary: String,
    covered_turns: usize,
    watermark_intent_gen: u64,
}

#[derive(Debug, Clone)]
struct TurnRecord {
    goal: String,
    window: String,
    actions: Vec<String>,
    outcome: String,
    verified: bool,
}

fn compact_turns(turns: &[TurnRecord]) -> String {
    turns
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let win = if t.window.is_empty() {
                String::new()
            } else {
                format!(" [{}]", t.window.chars().take(36).collect::<String>())
            };
            let acts = if t.actions.is_empty() {
                String::new()
            } else {
                let sample: Vec<String> = t
                    .actions
                    .iter()
                    .take(4)
                    .map(|a| a.chars().take(60).collect())
                    .collect();
                format!(" | steps: {}", sample.join("; "))
            };
            let tag = if t.verified { "verified" } else { "unverified" };
            let out: String = t.outcome.chars().take(240).collect();
            format!("{}. {}{win}{acts} -> ({tag}) {out}", i + 1, t.goal)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Shared deterministic routing preview used identically by execution, `--check-command`,
/// and Guide mode so dry runs never diverge from live execution.
#[derive(Debug, Clone, PartialEq)]
pub enum RoutePreview {
    FileSearch(String),
    OfflineChain(Vec<PlannedStep>),
    LocalFast(desktop::LocalFastMatch),
    NeedsPlanner,
}

pub fn dry_run_route(goal: &str, is_final: bool, snap: Option<&UiSnapshot>) -> RoutePreview {
    let trimmed = goal.trim();
    if trimmed.is_empty() {
        return RoutePreview::NeedsPlanner;
    }
    if let Some(term) = crate::files::search_term(trimmed) {
        return RoutePreview::FileSearch(term);
    }
    if let Some(steps) = offline_chain(trimmed) {
        return RoutePreview::OfflineChain(steps.into_iter().collect());
    }
    if let Some(fast) = desktop::route_local_fast(trimmed, is_final, snap) {
        return RoutePreview::LocalFast(fast);
    }
    RoutePreview::NeedsPlanner
}

const MAX_RUN_RETRIES: u8 = 6;

#[derive(Debug)]
enum WorkerEvent {
    Thought(String),
    Retrying(u64),
    PreGlide(PreGlideHint),
    Decision(Result<AgentDecision, String>, u128, u8),
    InspectReady(Result<String, String>),
    FileSearchReady(String),
}

#[derive(Debug)]
enum PendingApproval {
    Inspect,
    SharePreview(String),
    Ask(String),
    Note(String),
    ConsentStep {
        step: PlannedStep,
        label: String,
        seq: u64,
        plan_rev: u64,
        cancel_epoch: u64,
        intent_gen: u64,
        dom_gen: u64,
    },
    ReviewStep {
        step: PlannedStep,
        seq: u64,
        plan_rev: u64,
        cancel_epoch: u64,
        intent_gen: u64,
        dom_gen: u64,
    },
}

fn save_note(folder: &std::path::Path, text: &str) -> Result<String> {
    std::fs::create_dir_all(folder)?;
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let path = folder.join(format!("note-{id}.md"));
    let mut f = std::fs::File::create_new(&path)?;
    f.write_all(text.as_bytes())?;
    Ok(path.display().to_string())
}

fn notes() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
        .join("Bungie Jump Notes")
}

#[allow(dead_code)]
pub fn compound(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    !l.starts_with("type ")
        && (l.contains(" then ")
            || [
                " and play ",
                " and click ",
                " and summarize ",
                " and open ",
                " and write ",
                " and find ",
                " and search ",
                " and compute ",
            ]
            .iter()
            .any(|p| l.contains(p)))
}

pub(crate) fn offline_chain(s: &str) -> Option<VecDeque<PlannedStep>> {
    let l = s.to_ascii_lowercase();
    if l.starts_with("type ") && s.trim().len() > 5 {
        return Some(VecDeque::from([PlannedStep {
            tool: "type_text".into(),
            args: json!({"text":s[5..].trim(),"dictated":true}),
        }]));
    }
    for p in ["take a note ", "save a note ", "save note ", "take note "] {
        if l.starts_with(p) && s.len() > p.len() {
            return Some(VecDeque::from([PlannedStep {
                tool: "note".into(),
                args: json!({"text": s[p.len()..].trim()}),
            }]));
        }
    }
    if !l.contains(" then ") {
        return None;
    }
    let mut steps = VecDeque::new();
    let mut start = 0;
    for (i, _) in l
        .match_indices(" then ")
        .chain(std::iter::once((l.len(), "")))
    {
        let part = s[start..i].trim_end_matches([',', ' ']);
        let part = if part.to_ascii_lowercase().ends_with(" and") {
            &part[..part.len() - 4]
        } else {
            part
        };
        desktop::parse(part)?;
        steps.push_back(PlannedStep {
            tool: "legacy_command".into(),
            args: json!({"command": part}),
        });
        start = i + 6;
    }
    (steps.len() <= 12).then_some(steps)
}

struct VisibleAction {
    target: Target,
    step: PlannedStep,
    next: Instant,
    typing: Option<Typing>,
}
struct Typing {
    text: String,
    offset: usize,
    enter: bool,
    before_value: Option<String>,
    before_cv: Option<LumaFrame>,
}
impl Typing {
    fn chunk(&mut self) -> Option<&str> {
        let rest = &self.text[self.offset..];
        if rest.is_empty() {
            return None;
        }
        let start = self.offset;
        let batch = if self.text.len() > 300 { 4 } else { 1 };
        self.offset += rest
            .char_indices()
            .nth(batch)
            .map_or(rest.len(), |(i, _)| i);
        Some(&self.text[start..self.offset])
    }
}
pub struct Task {
    visible: Option<VisibleAction>,

    pub config: Config,
    #[allow(dead_code)]
    pub voice_goals: bool,
    pub activity: Activity,
    pub action_caption: String,
    pub thinking_text: String,
    pub output: String,
    pub agenda: TaskAgenda,
    pub traces: Vec<TraceRun>,
    pub side_commands: Vec<AppSideCommand>,
    pub fence: CancelFence,

    attachment: Option<crate::attachment::Attachment>,
    outgoing_image: Option<String>,
    last_image_hash: Option<u64>,
    document: Option<String>,

    run_counter: u64,
    current_run_id: u64,
    goal: String,
    history: Vec<String>,
    session_turns: Vec<TurnRecord>,
    compacted: Option<CompactedMemory>,
    reply: String,

    queued_steps: VecDeque<PlannedStep>,
    pending: Option<(PendingApproval, Target)>,
    rx: Option<mpsc::Receiver<WorkerEvent>>,
    ollama_models: Vec<String>,
    ollama_rx: Option<mpsc::Receiver<Result<Vec<String>, String>>>,
    ollama_status: String,
    completion_check: Option<String>,
    waiting: Option<crate::wait::Wait>,
    recoveries: u8,
    run_retries: u8,
    last_plan_sig: Option<(u64, String)>,
    due: Option<Instant>,
    active_snap: Option<UiSnapshot>,
    active_som: Vec<SomCandidate>,
    last_cv: Option<LumaFrame>,
    gate: ExecutionGate,
    current_plan_rev: u64,
    current_seq: u64,
    run_cancel_epoch: u64,
    run_intent_gen: u64,
    turn: usize,
    stall_turns: usize,
    local_only_run: bool,
    testing: bool,
    paused: bool,
    needs_session_rollover: bool,
}

impl Default for Task {
    fn default() -> Self {
        Self {
            config: Config::default(),
            voice_goals: true,
            activity: Activity::Idle,
            action_caption: String::new(),
            thinking_text: String::new(),
            output: String::new(),
            agenda: TaskAgenda::default(),
            traces: Vec::new(),
            side_commands: Vec::new(),
            fence: CancelFence::new(),
            attachment: None,
            outgoing_image: None,
            last_image_hash: None,
            document: None,
            run_counter: 0,
            current_run_id: 0,
            goal: String::new(),
            history: Vec::new(),
            session_turns: Vec::new(),
            compacted: None,
            reply: String::new(),
            queued_steps: VecDeque::new(),
            pending: None,
            rx: None,
            ollama_models: Vec::new(),
            ollama_rx: None,
            ollama_status: String::new(),
            visible: None,
            completion_check: None,
            waiting: None,
            recoveries: 0,
            run_retries: 0,
            last_plan_sig: None,
            due: None,
            active_snap: None,
            active_som: Vec::new(),
            last_cv: None,
            gate: ExecutionGate::default(),
            current_plan_rev: 0,
            current_seq: 0,
            run_cancel_epoch: 0,
            run_intent_gen: 1,
            turn: 0,
            stall_turns: 0,
            local_only_run: false,
            testing: false,
            paused: false,
            needs_session_rollover: false,
        }
    }
}

impl Task {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
            || self.rx.is_some()
            || self.visible.is_some()
            || self.waiting.is_some()
            || self.due.is_some()
            || !self.queued_steps.is_empty()
    }

    pub fn clear(&mut self, overlay: &mut OverlayState) {
        self.stop(overlay);
        self.agenda.clear_all();
        self.attachment = None;
        self.document = None;
        self.output.clear();
        self.goal.clear();
        self.history.clear();
        self.thinking_text.clear();
    }

    pub fn stop(&mut self, overlay: &mut OverlayState) {
        self.fence.bump_cancel();
        if matches!(self.config.name, AGY | OPENCODE | CLAUDE | CODEX) {
            crate::planner::reset_warm();
        }
        self.gate.on_cancel();
        desktop::emergency_release_all_inputs();
        self.outgoing_image = None;
        self.pending = None;
        self.rx = None;
        self.visible = None;
        self.completion_check = None;
        self.waiting = None;
        self.due = None;
        self.queued_steps.clear();
        self.paused = false;
        self.reply.clear();
        self.activity = Activity::Idle;
        self.action_caption.clear();
        overlay.clear();
    }

    fn log_trace(&mut self, kind: &str, detail: impl Into<String>) {
        if let Some(run) = self.traces.first_mut() {
            if run.id == self.current_run_id && !run.finished {
                run.push(kind, detail);
            }
        }
    }

    fn finish(
        &mut self,
        success: bool,
        msg: impl Into<String>,
        overlay: &mut OverlayState,
        target: &Target,
        settings: &Settings,
    ) {
        let msg = msg.into();
        if let Some(run) = self.traces.first_mut() {
            if run.id == self.current_run_id && !run.finished {
                run.finish(success, &msg);
            }
        }
        if success && !self.goal.is_empty() {
            let win = self
                .active_snap
                .as_ref()
                .map(|s| s.window.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| target.title.clone());
            self.session_turns.push(TurnRecord {
                goal: self.goal.clone(),
                window: win,
                actions: self.history.clone(),
                outcome: msg.clone(),
                verified: !msg.starts_with("Unverified"),
            });
            let n = self.session_turns.len();
            if n >= 6
                && self
                    .compacted
                    .as_ref()
                    .is_none_or(|c| c.covered_turns < n)
            {
                self.compacted = Some(CompactedMemory {
                    summary: compact_turns(&self.session_turns),
                    covered_turns: n,
                    watermark_intent_gen: self.fence.intent_generation(),
                });
            }
            if self.session_turns.len() >= 10 {
                self.needs_session_rollover = true;
                self.session_turns = self
                    .session_turns
                    .split_off(self.session_turns.len().saturating_sub(3));
            }
        }

        self.outgoing_image = None;
        self.pending = None;
        self.rx = None;
        self.visible = None;
        self.completion_check = None;
        self.waiting = None;
        self.due = None;
        self.queued_steps.clear();
        self.paused = false;
        self.reply.clear();
        self.activity = Activity::Idle;
        self.action_caption.clear();
        self.output = msg;

        // Auto-resume any paused nested task from LIFO TaskAgenda!
        if success && !self.testing {
            if let Some(resumed) = self.agenda.complete_active() {
                self.start_goal(&resumed.goal, target, settings, overlay, false, true);
            }
        }
    }

    /// Handles live 3-word mid-flight steering decisions directly from `speech.rs` or the Notch!
    pub fn handle_steer(
        &mut self,
        decision: SteerDecision,
        target: &Target,
        settings: &Settings,
        overlay: &mut OverlayState,
    ) {
        match decision {
            SteerDecision::None => {}
            SteerDecision::Stop { .. } => {
                self.agenda.clear_all();
                self.stop(overlay);
                self.output = "Stopped by voice.".into();
            }
            SteerDecision::PrepareSession { .. } => {
                // Zero-turn concurrent screen preparation on filler words ("Uh, can you...")
                if !self.busy() {
                    self.activity = Activity::Reading;
                    self.action_caption = "Preparing screen context…".into();
                    if let Ok(snap) =
                        UiaEngine::global().snapshot((target.id != 0).then_some(target.id), 75)
                    {
                        self.active_snap = Some(snap);
                        self.gate.note_dom_refreshed();
                    }
                }
            }
            SteerDecision::Hold { raw, .. } => {
                self.fence.bump_intent();
                self.activity = Activity::Watching;
                self.action_caption = format!("Holding ({raw})…");
            }
            SteerDecision::EmitPartial {
                full,
                target_revised,
                signal,
                ..
            } => {
                if !settings.hands_free {
                    return;
                }
                if target_revised {
                    self.fence.bump_intent();
                }
                // On partial speech, execute fast Tier 0 launches immediately (e.g. "open youtube and")!
                if desktop::route_local_fast(&full, false, self.active_snap.as_ref()).is_some() {
                    if self.busy() && target_revised {
                        self.stop(overlay);
                    }
                    if !self.busy() {
                        self.start_goal(&full, target, settings, overlay, false, false);
                    }
                } else if signal == SteerSignal::DirectLocal && !self.busy() {
                    self.start_goal(&full, target, settings, overlay, false, false);
                }
            }
            SteerDecision::Finalize {
                full,
                text_changed,
                signal,
                ..
            } => {
                if full.trim().is_empty() || !settings.hands_free {
                    return;
                }
                if signal == SteerSignal::Stop {
                    self.agenda.clear_all();
                    self.stop(overlay);
                    self.output = "Stopped by voice.".into();
                    return;
                }
                if !text_changed && self.busy() {
                    return; // Already running from partial; avoid duplicate replay!
                }
                self.submit_live_utterance(&full, target, settings, overlay, false);
            }
        }
    }

    /// Routes a live final command (either starting fresh OR interrupting/refining a running task!).
    pub fn submit_live_utterance(
        &mut self,
        goal: &str,
        target: &Target,
        settings: &Settings,
        overlay: &mut OverlayState,
        force_engine: bool,
    ) {
        let trimmed = goal.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.busy() {
            match self.agenda.classify_mid_run(trimmed, &target.title) {
                AgendaChange::None => {}
                AgendaChange::Stop => {
                    self.stop(overlay);
                    self.output = "Stopped and cleared paused tasks.".into();
                }
                AgendaChange::Discard { resumed, .. } => {
                    self.stop(overlay);
                    if let Some(prev_goal) = resumed {
                        self.start_goal(&prev_goal, target, settings, overlay, false, true);
                    } else {
                        self.output = "Discarded active task.".into();
                    }
                }
                AgendaChange::DropPrevious { dropped } => {
                    self.log_trace(
                        "agenda",
                        format!("Dropped paused task: {}", dropped.unwrap_or_default()),
                    );
                }
                AgendaChange::Replace { goal: new_goal }
                | AgendaChange::Interrupt { goal: new_goal, .. } => {
                    self.stop(overlay);
                    self.start_goal(&new_goal, target, settings, overlay, force_engine, true);
                }
            }
            return;
        }

        self.agenda.start_task(trimmed, &target.title);
        self.start_goal(trimmed, target, settings, overlay, force_engine, true);
    }

    pub fn start_goal(
        &mut self,
        goal: &str,
        target: &Target,
        settings: &Settings,
        overlay: &mut OverlayState,
        force_engine: bool,
        is_final: bool,
    ) {
        let goal = goal.trim();
        if self.busy() || goal.is_empty() {
            return;
        }

        self.run_counter += 1;
        self.current_run_id = self.run_counter;
        let (c_epoch, i_gen) = self.fence.snapshot();
        self.run_cancel_epoch = c_epoch;
        self.run_intent_gen = i_gen;
        self.goal = goal.to_string();
        self.history.clear();
        self.output.clear();
        self.thinking_text.clear();
        self.reply.clear();
        self.active_snap = None;
        self.recoveries = 0;
        self.run_retries = 0;
        self.last_plan_sig = None;
        self.turn = 0;
        self.stall_turns = 0;
        self.testing = false;
        self.local_only_run = false;

        let mut run = TraceRun::new(self.current_run_id, goal, self.config.name);
        run.push("goal", format!("{goal} (final={is_final})"));
        self.traces.insert(0, run);
        if self.traces.len() > 25 {
            self.traces.truncate(25);
        }

        if settings.secondary_cursor && settings.show_overlay {
            if let Ok((x, y)) = crate::pointer::center(target) {
                overlay.set_cursor(x, y, "Scanning", true);
            } else {
                overlay.preview_pointer();
            }
        }
        // Capture fresh structured UIA snapshot & check privacy excluded_apps
        self.activity = Activity::Reading;
        self.action_caption = "Reading active window controls…".into();
        let hwnd_opt = (target.id != 0).then_some(target.id);
        if let Ok(snap) = UiaEngine::global().snapshot(hwnd_opt, 75) {
            if is_app_excluded(
                &settings.excluded_apps,
                &snap.window.process_name,
                &snap.window.title,
            ) {
                self.finish(
                    false,
                    format!(
                        "Privacy block: '{}' is in excluded_apps.",
                        snap.window.process_name
                    ),
                    overlay,
                    target,
                    settings,
                );
                return;
            }
            self.log_trace(
                "uia_snapshot",
                format!(
                    "{} · \"{}\" ({} controls, {} tabs, {} ms)",
                    snap.window.process_name,
                    snap.window.title,
                    snap.nodes.len(),
                    snap.tabs.len(),
                    snap.elapsed_ms
                ),
            );
            self.active_snap = Some(snap);
            self.gate.note_dom_refreshed();
        }

        // 1. Unified deterministic routing (file search -> offline chain -> Tier 0 local fast-path)
        if !force_engine {
            match dry_run_route(goal, is_final, self.active_snap.as_ref()) {
                RoutePreview::FileSearch(term) => {
                    self.local_only_run = true;
                    self.activity = Activity::Reading;
                    let (tx, rx) = mpsc::channel();
                    self.rx = Some(rx);
                    thread::spawn(move || {
                        let _ = tx.send(WorkerEvent::FileSearchReady(crate::files::search(&term)));
                    });
                    return;
                }
                RoutePreview::OfflineChain(steps) => {
                    self.local_only_run = true;
                    self.queued_steps = steps.into();
                    self.current_plan_rev = self.gate.next_plan_revision();
                    self.current_seq = 0;
                    self.drain_next_step(target, settings, overlay);
                    return;
                }
                RoutePreview::LocalFast(fast) => {
                    if fast.has_trailing_clause && is_final && self.config.name == LOCAL {
                        self.finish(
                            false,
                            "This request has a follow-up action. Choose a planner in Models to run the whole command.",
                            overlay,
                            target,
                            settings,
                        );
                        return;
                    }
                    self.log_trace(
                        "tier0_local",
                        format!(
                            "Matched {} (trailing={})",
                            fast.tool, fast.has_trailing_clause
                        ),
                    );
                    if let Some(hint) = fast.follow_up {
                        self.history.push(hint);
                    }
                    self.current_plan_rev = self.gate.next_plan_revision();
                    self.current_seq = 0;
                    self.queued_steps.push_back(PlannedStep {
                        tool: fast.tool.into(),
                        args: fast.args,
                    });
                    if !fast.has_trailing_clause || !is_final {
                        self.local_only_run = true;
                    }
                    self.drain_next_step(target, settings, overlay);
                    return;
                }
                RoutePreview::NeedsPlanner => {}
            }
        }

        if self.config.name == LOCAL {
            self.finish(
                false,
                "Offline mode active. Select Antigravity (Warm ACP), Claude Code, OpenAI, Gemini, or Ollama in Models for multi-step AI tasks.",
                overlay,
                target,
                settings,
            );
        } else {
            self.request_model_turn(target, settings);
        }
    }

    fn test_provider(&mut self) {
        self.testing = true;
        self.output.clear();
        self.thinking_text.clear();
        self.activity = Activity::Thinking;
        self.action_caption = "Testing connection".into();
        (self.run_cancel_epoch, self.run_intent_gen) = self.fence.snapshot();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let cfg = self.config.clone();
        thread::spawn(move || {
            let began = Instant::now();
            let result = cfg
                .ask(
                    r#"Reply only with {"steps":[{"tool":"done","args":{"summary":"Connected"}}]}"#,
                    None,
                    true,
                    None,
                )
                .and_then(|s| extract_decision(&s))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(WorkerEvent::Decision(result, began.elapsed().as_millis(), 0));
        });
    }

    fn request_model_turn(&mut self, target: &Target, settings: &Settings) {
        if self.local_only_run {
            self.finish(
                true,
                self.history
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "Done.".into()),
                &mut OverlayState::default(),
                target,
                settings,
            );
            return;
        }
        if self.turn >= 24 {
            self.finish(
                false,
                "Stopped at safety step limit (24 turns).",
                &mut OverlayState::default(),
                target,
                settings,
            );
            return;
        }
        self.turn += 1;
        self.activity = Activity::Thinking;
        self.action_caption = format!("Planning ({}, turn {})…", self.config.name, self.turn);

        // Pointer inspection if user asked "what does this mean?"
        let mut pointer_note = String::new();
        let low = self.goal.to_ascii_lowercase();
        if [
            "what does this",
            "what is this",
            "under my cursor",
            "under my pointer",
        ]
        .iter()
        .any(|p| low.contains(p))
        {
            let (px, py) = desktop::cursor_pos();
            if let Ok(Some(el)) = UiaEngine::global().element_at_point(px, py) {
                pointer_note = format!(
                    "\nUSER POINTER @({px},{py}): {} \"{}\" val={:?}",
                    el.role, el.name, el.value
                );
                self.log_trace(
                    "pointer",
                    format!("Under cursor: {} \"{}\"", el.role, el.name),
                );
            }
        }

        let dom_text = self
            .active_snap
            .as_ref()
            .map(|s| s.to_compact_prompt(70))
            .unwrap_or_else(|| format!("WIN: \"{}\"\nDOM: (unavailable)", target.title));

        let mut mem_block = String::new();
        if let Some(c) = &self.compacted {
            if c.watermark_intent_gen >= self.run_intent_gen {
                mem_block.push_str(&format!(
                    "[PRE-COMPACTED SUMMARY (turns 1..{})]:\n{}\n",
                    c.covered_turns, c.summary
                ));
            }
        }
        if !self.history.is_empty() {
            let tail: Vec<&String> = self.history.iter().rev().take(8).rev().collect();
            mem_block.push_str("ACTION HISTORY:\n");
            for h in tail {
                mem_block.push_str(&format!("- {h}\n"));
            }
        }

        let prompt = format!(
            "GOAL: \"{}\"{}\n{}\n{}",
            self.goal, pointer_note, mem_block, dom_text
        );
        let cfg = self.config.clone();
        let image = self.outgoing_image.take();
        let rollover = std::mem::take(&mut self.needs_session_rollover);
        let snap_for_spec = self.active_snap.clone();
        let fence = self.fence.clone();
        let epoch = self.run_cancel_epoch;
        let intent = self.run_intent_gen;
        self.thinking_text.clear();
        let preglide_on = settings.thought_preglide;
        let retry_budget = MAX_RUN_RETRIES.saturating_sub(self.run_retries).min(3);
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);

        thread::spawn(move || {
            let began = Instant::now();
            let mut spec = ThoughtSpeculator::default();
            let mut on_thought = |chunk: &str| {
                let _ = tx.send(WorkerEvent::Thought(chunk.to_string()));
                if preglide_on {
                    if let Some(hint) = spec.push(chunk, snap_for_spec.as_ref()) {
                        let _ = tx.send(WorkerEvent::PreGlide(hint));
                    }
                }
            };
            let mut retries: u8 = 0;
            let res = loop {
                if !fence.is_valid(epoch, intent) {
                    return;
                }
                match cfg.ask(&prompt, image.clone(), rollover, Some(&mut on_thought)) {
                    Ok(out) => break extract_decision(&out).map_err(|e| format!("{e:#}")),
                    Err(e) if e.is::<crate::stream::Transient>() && retries < retry_budget => {
                        let delay = 1u64 << retries;
                        retries += 1;
                        if tx.send(WorkerEvent::Retrying(delay)).is_err() {
                            return;
                        }
                        for _ in 0..delay * 20 {
                            if !fence.is_valid(epoch, intent) {
                                return;
                            }
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                    Err(e) => break Err(format!("{e:#}")),
                }
            };
            let _ = tx.send(WorkerEvent::Decision(
                res,
                began.elapsed().as_millis(),
                retries,
            ));
        });
    }

    fn drain_next_step(
        &mut self,
        target: &Target,
        settings: &Settings,
        overlay: &mut OverlayState,
    ) {
        while let Some(mut step) = self.queued_steps.pop_front() {
            if step.tool == "legacy_command" {
                if let Some(desktop::Action::Control("type", text)) =
                    step.args["command"].as_str().and_then(desktop::parse)
                {
                    step = PlannedStep {
                        tool: "type_text".into(),
                        args: json!({"text":text,"dictated":true}),
                    };
                }
            }
            self.current_seq += 1;
            let seq = self.current_seq;
            let plan_rev = self.current_plan_rev;
            let dom_gen = self.gate.dom_generation();

            let assertion = ["expect_focus", "expect_window", "expect_text"]
                .iter()
                .any(|k| step.args.get(*k).is_some());
            if assertion && !matches!(step.tool.as_str(), "done" | "answer" | "wait") {
                if let Err(e) = crate::wait::Wait::new(&step.args, None) {
                    self.finish(false, e.to_string(), overlay, target, settings);
                    return;
                }
                let mut args = json!({});
                for key in ["expect_focus", "expect_window", "expect_text", "timeout_ms"] {
                    if let Some(v) = step.args.get(key) {
                        args[key] = v.clone();
                    }
                }
                self.queued_steps.push_front(PlannedStep {
                    tool: "wait".into(),
                    args,
                });
            }
            match step.tool.as_str() {
                "done" | "answer" => {
                    let msg = step.args["summary"]
                        .as_str()
                        .or_else(|| step.args["text"].as_str())
                        .unwrap_or("Done.")
                        .to_string();
                    if assertion
                        || step.args.get("wait_for").is_some()
                        || step.args.get("wait_gone").is_some()
                    {
                        self.queued_steps.clear();
                        match crate::wait::Wait::new(&step.args, self.active_snap.as_ref()) {
                            Ok(w) => {
                                self.activity = Activity::Verifying;
                                self.action_caption = w.label.clone();
                                self.waiting = Some(w);
                                self.completion_check = Some(msg);
                            }
                            Err(e) => self.finish(false, e.to_string(), overlay, target, settings),
                        }
                    } else if self
                        .history
                        .iter()
                        .any(|v| !v.starts_with("Untrusted screen data:"))
                    {
                        self.finish(
                            false,
                            format!("Unverified planner report: {msg}"),
                            overlay,
                            target,
                            settings,
                        );
                    } else {
                        self.finish(true, msg, overlay, target, settings);
                    }
                    return;
                }
                "ask" => {
                    let q = step.args["question"]
                        .as_str()
                        .or_else(|| step.args["text"].as_str())
                        .unwrap_or("Please clarify.")
                        .to_string();
                    self.pending = Some((PendingApproval::Ask(q), target.clone()));
                    return;
                }
                "note" => {
                    let body = step.args["text"].as_str().unwrap_or("").to_string();
                    self.pending = Some((PendingApproval::Note(body), target.clone()));
                    return;
                }
                "inspect" => {
                    if settings.autopilot {
                        let hwnd_opt = (target.id != 0).then_some(target.id);
                        if let Ok(snap) = UiaEngine::global().snapshot(hwnd_opt, 75) {
                            self.history
                                .push(format!("Observed {} controls.", snap.nodes.len()));
                            self.active_snap = Some(snap);
                            self.gate.note_dom_refreshed();
                        }
                        continue;
                    } else {
                        self.pending = Some((PendingApproval::Inspect, target.clone()));
                        return;
                    }
                }
                _ => {}
            }

            // In Review-Every-Step mode (when autopilot is OFF), pause for user click!
            if (!settings.autopilot || self.recoveries > 0) && !self.local_only_run {
                self.pending = Some((
                    PendingApproval::ReviewStep {
                        step,
                        seq,
                        plan_rev,
                        cancel_epoch: self.run_cancel_epoch,
                        intent_gen: self.run_intent_gen,
                        dom_gen,
                    },
                    target.clone(),
                ));
                return;
            }

            let som_label = if step.tool == "click_number" {
                let n = step.args["number"].as_u64().unwrap_or(0) as usize;
                self.active_som
                    .iter()
                    .find(|c| c.index == n)
                    .map(|c| c.name.as_str())
            } else {
                None
            };

            let bound_hwnd = self
                .active_snap
                .as_ref()
                .map(|s| s.window.hwnd)
                .unwrap_or(0);
            let bound_title = self
                .active_snap
                .as_ref()
                .map(|s| s.window.title.as_str())
                .unwrap_or("");
            let verdict = self.gate.check_and_commit(
                ActionKey {
                    run_id: self.current_run_id,
                    plan_revision: plan_rev,
                    seq,
                },
                self.run_cancel_epoch,
                self.fence.cancel_epoch(),
                self.run_intent_gen,
                self.fence.intent_generation(),
                dom_gen,
                &step.tool,
                &step.args,
                bound_hwnd,
                target.id,
                bound_title,
                &target.title,
                self.active_snap.as_ref(),
                som_label,
                !settings.confirm_consequential,
            );

            match verdict {
                GateVerdict::Allow if self.stage_visible(&step, target, settings, overlay) => {
                    return
                }
                GateVerdict::Allow => match self.execute_step(&step, target, settings, overlay) {
                    Ok(summary) => {
                        self.agenda.record_action(&summary);
                        self.history.push(summary.clone());
                        self.log_trace("tool_exec", summary);
                        if self.after_step(&step) {
                            return;
                        }
                    }
                    Err(e) => {
                        let err_msg = format!("{} failed: {e:#}", step.tool);
                        self.history.push(err_msg.clone());
                        self.log_trace("tool_err", &err_msg);
                        self.recover(err_msg, target, settings, overlay);
                        return;
                    }
                },
                GateVerdict::RequireConsent { label } => {
                    self.log_trace("consent_required", &label);
                    self.activity = Activity::Watching;
                    self.action_caption = format!("Confirm: {label}");
                    self.pending = Some((
                        PendingApproval::ConsentStep {
                            step,
                            label,
                            seq,
                            plan_rev,
                            cancel_epoch: self.run_cancel_epoch,
                            intent_gen: self.run_intent_gen,
                            dom_gen,
                        },
                        target.clone(),
                    ));
                    return;
                }
                GateVerdict::HoldNavigationBarrier => {
                    // Re-observe fresh DOM before continuing remaining steps
                    self.queued_steps.push_front(step);
                    self.due = Some(Instant::now() + Duration::from_millis(320));
                    return;
                }
                other => {
                    self.log_trace("gate_blocked", format!("{other:?}"));
                    self.finish(
                        false,
                        format!("Blocked by ExecutionGate: {other:?}"),
                        overlay,
                        target,
                        settings,
                    );
                    return;
                }
            }
        }

        // Batch finished! If local-only run, complete; otherwise settle & request next model turn.
        if self.local_only_run {
            let summary = self
                .history
                .last()
                .cloned()
                .unwrap_or_else(|| "Completed local action.".into());
            self.finish(true, summary, overlay, target, settings);
        } else {
            self.activity = Activity::Verifying;
            self.action_caption = "Observing screen changes…".into();
            self.due = Some(Instant::now() + Duration::from_millis(350));
        }
    }

    // Called only after the execution gate (including any manual approval).
    // Never requeue the approved action while animating it.
    fn stage_visible(
        &mut self,
        step: &PlannedStep,
        target: &Target,
        settings: &Settings,
        overlay: &mut OverlayState,
    ) -> bool {
        let args = &step.args;
        let tool = step.tool.as_str();
        if tool != "type_text"
            && (!settings.show_overlay
                || !matches!(
                    tool,
                    "click" | "click_number" | "select" | "toggle" | "scroll" | "drag"
                ))
        {
            return false;
        }
        let numbered = self
            .active_som
            .iter()
            .find(|n| Some(n.index as u64) == args["number"].as_u64())
            .map(|n| n.element_id.as_str());
        let id = args["id"].as_str().or(numbered);
        let point = self
            .active_snap
            .as_ref()
            .and_then(|s| {
                if id.is_none() && tool == "type_text" {
                    s.nodes.iter().find(|n| n.has_focus && !n.is_protected)
                } else {
                    s.find_node(id, args["name"].as_str())
                }
            })
            .map(|n| n.center())
            .or_else(|| {
                let (x, y) = if tool == "drag" {
                    ("x1", "y1")
                } else {
                    ("x", "y")
                };
                Some((
                    i32::try_from(args[x].as_i64()?).ok()?,
                    i32::try_from(args[y].as_i64()?).ok()?,
                ))
            })
            .or_else(|| crate::pointer::center(target).ok());
        if let Some((x, y)) = point {
            overlay.set_cursor(
                x,
                y,
                if tool == "type_text" { "Typing" } else { tool },
                false,
            );
        }
        self.activity = Activity::Acting;
        self.action_caption = format!("Moving to {tool}");
        self.visible = Some(VisibleAction {
            target: target.clone(),
            step: step.clone(),
            next: Instant::now()
                + Duration::from_millis(if settings.show_overlay { 370 } else { 0 }),
            typing: None,
        });
        true
    }

    fn advance_visible(
        &mut self,
        action: &mut VisibleAction,
        target: &Target,
        settings: &Settings,
        overlay: &mut OverlayState,
    ) -> Result<Option<String>> {
        let bound = &action.target;
        anyhow::ensure!(
            target.id == bound.id && target.pid == bound.pid && bound.id != 0,
            "Target window changed."
        );
        anyhow::ensure!(
            !is_app_excluded(&settings.excluded_apps, &target.process_name, &target.title),
            "Excluded target."
        );
        let step = &action.step;
        if step.tool != "type_text" {
            return self.execute_step(step, bound, settings, overlay).map(Some);
        }
        let uia = UiaEngine::global();
        if action.typing.is_none() {
            let args = &step.args;
            let text = args["text"].as_str().context("Missing text")?;
            anyhow::ensure!(!text.is_empty(), "Empty text");
            bound.focus()?;
            let id = args["id"].as_str().filter(|s| !s.is_empty());
            if let Some(id) = id {
                let node = self
                    .active_snap
                    .as_ref()
                    .and_then(|s| s.find_node(Some(id), None))
                    .context("Text field is missing")?;
                anyhow::ensure!(
                    matches!(
                        uia.verify_target(id, &node.role, &node.name, node.rect)?,
                        TargetVerification::Matched { .. }
                    ),
                    "Text field changed or is protected"
                );
                uia.focus(id)?;
            }
            let (x, y) = uia.typing_focus(true, id)?;
            overlay.set_cursor(x, y, "Typing", false);
            let before_value = self.active_snap.as_ref().and_then(|s| {
                if let Some(id) = id {
                    s.find_node(Some(id), None)
                } else {
                    s.nodes.iter().find(|n| n.has_focus)
                }
                .filter(|n| !n.is_protected)
                .and_then(|n| n.value.clone())
            });
            let before_cv = capture_cv_frame((bound.id != 0).then_some(bound.id)).ok();
            action.typing = Some(Typing {
                text: text.to_string(),
                offset: 0,
                enter: args["press_enter"] == true || args["pressEnter"] == true,
                before_value,
                before_cv,
            });
            action.next = Instant::now()
                + Duration::from_millis(if settings.show_overlay { 330 } else { 60 });
            self.action_caption = "Typing".into();
            return Ok(None);
        }
        let typing = action.typing.as_mut().unwrap();
        anyhow::ensure!(bound.is_foreground(), "Window lost focus.");
        uia.typing_focus(false, None)?;
        anyhow::ensure!(
            bound.is_foreground()
                && ![0x11, 0x12, 0x5b, 0x5c, 0x1b]
                    .iter()
                    .any(|k| desktop::pressed(*k)),
            "Focus changed or a shortcut was pressed."
        );
        if let Some(chunk) = typing.chunk() {
            desktop::send_text(chunk, false)?;
            action.next = Instant::now() + Duration::from_millis(32);
            return Ok(None);
        }
        if typing.enter {
            desktop::send_text("", true)?;
        }
        let count = typing.text.chars().count();
        let mut uncertain = false;
        if !typing.enter {
            std::thread::sleep(Duration::from_millis(60));
            let visual_unchanged = typing
                .before_cv
                .as_ref()
                .and_then(|prev| {
                    capture_cv_frame((bound.id != 0).then_some(bound.id))
                        .ok()
                        .map(|after| {
                            let d = prev.diff(&after);
                            d.changed_tiles == 0 && d.global_mad < 0.5
                        })
                })
                .unwrap_or(false);
            let value_unchanged = typing.before_value.as_ref().is_some_and(|before| {
                UiaEngine::global()
                    .snapshot(Some(bound.id), 40)
                    .ok()
                    .and_then(|s| {
                        s.nodes
                            .iter()
                            .find(|n| n.has_focus && !n.is_protected)
                            .and_then(|n| n.value.clone())
                    })
                    .is_some_and(|after| after == *before)
            });
            if value_unchanged || visual_unchanged {
                uncertain = true;
                self.gate
                    .mark_uncertain(self.current_run_id, &step.tool, &step.args);
                self.log_trace(
                    "verify_uncertain",
                    "Typed text produced no detected field/visual change (not auto-retried)",
                );
            }
        }
        Ok(Some(if uncertain {
            format!("Typed {count} characters [UNCERTAIN: field appeared unchanged — do not resubmit automatically].")
        } else {
            format!("Typed {count} characters.")
        }))
    }

    fn execute_step(
        &mut self,
        step: &PlannedStep,
        target: &Target,
        settings: &Settings,
        overlay: &mut OverlayState,
    ) -> Result<String> {
        let started = Instant::now();
        let tool = step.tool.as_str();
        let args = &step.args;
        self.activity = if tool == "wait" {
            Activity::Watching
        } else {
            Activity::Acting
        };
        self.action_caption = format!("{tool}…");

        let before_cv = if matches!(
            tool,
            "click" | "click_number" | "toggle" | "select" | "type_text" | "scroll" | "hotkey"
        ) {
            capture_cv_frame((target.id != 0).then_some(target.id)).ok()
        } else {
            None
        };

        let mut summary = match tool {
            "app_control" => {
                let act = args["action"].as_str().unwrap_or("");
                match act {
                    "stop_listening" => self.side_commands.push(AppSideCommand::StopListening),
                    "hide_notch" => self.side_commands.push(AppSideCommand::HideNotch),
                    "show_notch" => self.side_commands.push(AppSideCommand::ShowNotch),
                    "open_window" => self.side_commands.push(AppSideCommand::OpenWindow),
                    _ => {}
                }
                format!("App control: {act}")
            }
            "open_url" => {
                let url = args["url"].as_str().context("Missing url")?;
                desktop::open_shell_target(url)?;
                format!("Opened {url}")
            }
            "open_app" => {
                let app = args["app"].as_str().context("Missing app")?;
                desktop::launch_app(app)?
            }
            "open_path" => {
                let p = args["path"].as_str().context("Missing path")?;
                desktop::open_shell_target(p)?;
                format!("Opened {p}")
            }
            "focus_window" => {
                let q = args["query"].as_str().context("Missing query")?;
                let title = crate::controls::switch_to(q)?;
                format!("Focused {title}")
            }
            "switch_tab" => {
                let q = args["target"].as_str().unwrap_or("");
                if let Some(id) = args["id"].as_str() {
                    let _ = UiaEngine::global().invoke(id)?;
                    format!("Switched to tab {q}")
                } else if let Some(tab) = self.active_snap.as_ref().and_then(|s| {
                    s.tabs.iter().find(|t| {
                        t.title
                            .to_ascii_lowercase()
                            .contains(&q.to_ascii_lowercase())
                    })
                }) {
                    let _ = UiaEngine::global().invoke(&tab.id)?;
                    format!("Switched to tab {}", tab.title)
                } else {
                    let title = crate::controls::switch_to(q)?;
                    format!("Focused {title}")
                }
            }
            "scroll" => {
                let dir = args["direction"].as_str().unwrap_or("down");
                let amt = args["amount"].as_i64().unwrap_or(5) as i32;
                target.focus()?;
                if settings.secondary_cursor {
                    let (x, y) = crate::pointer::center(target)?;
                    overlay.set_cursor(x, y, format!("Scroll {dir}"), false);
                    crate::pointer::scroll(target, x, y, dir, amt)?;
                } else {
                    desktop::mouse_scroll(dir, amt, None);
                }
                format!("Scrolled {dir} ({amt})")
            }
            "hotkey" | "key" => {
                let keys = args["keys"].as_str().context("Missing keys")?;
                target.focus()?;
                desktop::send_hotkey_str(keys)?;
                format!("Pressed {keys}")
            }
            "drag" => {
                let x1 = args["x1"].as_i64().context("Missing x1")? as i32;
                let y1 = args["y1"].as_i64().context("Missing y1")? as i32;
                let x2 = args["x2"].as_i64().context("Missing x2")? as i32;
                let y2 = args["y2"].as_i64().context("Missing y2")? as i32;
                overlay.set_cursor(x2, y2, "Dragging", false);
                if settings.secondary_cursor {
                    crate::pointer::drag(target, (x1, y1), (x2, y2))?;
                } else {
                    desktop::mouse_drag(x1, y1, x2, y2, 14);
                }
                format!("Dragged ({x1},{y1}) -> ({x2},{y2})")
            }
            "type_text" => bail!("Typing requires a visible action"),
            "click" | "click_number" | "toggle" | "select" => {
                let eid = if tool == "click_number" {
                    let num = args["number"].as_u64().unwrap_or(0) as usize;
                    self.active_som
                        .iter()
                        .find(|c| c.index == num)
                        .map(|c| c.element_id.clone())
                } else {
                    args["id"].as_str().map(str::to_string)
                };
                let name = args["name"].as_str();
                if let Some(node) = self
                    .active_snap
                    .as_ref()
                    .and_then(|s| s.find_node(eid.as_deref(), name))
                    .cloned()
                {
                    match UiaEngine::global()
                        .verify_target(&node.id, &node.role, &node.name, node.rect)?
                    {
                        TargetVerification::ProtectedField { name } => {
                            bail!("Blocked protected field '{name}'")
                        }
                        TargetVerification::StaleTarget { reason } => {
                            bail!("Stale target: {reason}")
                        }
                        TargetVerification::NotCached => bail!("Control no longer available"),
                        TargetVerification::Matched { .. } => {}
                    }
                    let (cx, cy) = node.center();
                    overlay.set_cursor(cx, cy, format!("{tool} {}", node.name), false);
                    if settings.secondary_cursor
                        && (args["right"] == true || args["double"] == true)
                    {
                        crate::pointer::click(
                            target,
                            cx,
                            cy,
                            args["right"] == true,
                            args["double"] == true,
                        )?;
                        return Ok(format!("Requested secondary click on {}", node.name));
                    }
                    let res = match tool {
                        "toggle" => UiaEngine::global().toggle(&node.id)?,
                        "select" => UiaEngine::global().select(&node.id)?,
                        _ => UiaEngine::global().invoke(&node.id)?,
                    };
                    if !res.used_pattern {
                        let (px, py) = res.center.unwrap_or((cx, cy));
                        if settings.secondary_cursor {
                            crate::pointer::click(target, px, py, false, false)?;
                        } else {
                            desktop::mouse_click(
                                px,
                                py,
                                args["right"] == true,
                                args["double"] == true,
                            );
                        }
                    }
                    format!(
                        "{} \"{}\" ({})",
                        tool,
                        node.name,
                        if res.used_pattern {
                            "UIA"
                        } else if settings.secondary_cursor {
                            "secondary pointer requested"
                        } else {
                            "native"
                        }
                    )
                } else if let (Some(x), Some(y)) = (args["x"].as_i64(), args["y"].as_i64()) {
                    overlay.set_cursor(x as i32, y as i32, "Clicking", false);
                    if settings.secondary_cursor {
                        crate::pointer::click(
                            target,
                            i32::try_from(x)?,
                            i32::try_from(y)?,
                            args["right"] == true,
                            args["double"] == true,
                        )?;
                        return Ok(format!("Requested secondary click at ({x},{y})"));
                    }
                    desktop::mouse_click(
                        x as i32,
                        y as i32,
                        args["right"] == true,
                        args["double"] == true,
                    );
                    format!("Clicked @({x},{y})")
                } else {
                    bail!("No valid target for {tool}");
                }
            }
            "show_numbers" => {
                let cands = self
                    .active_snap
                    .as_ref()
                    .map(|s| s.som_candidates())
                    .unwrap_or_default();
                let n = cands.len();
                self.active_som = cands.clone();
                overlay.set_numbers(cands);
                format!("Displayed {n} Set-of-Mark badges")
            }
            "annotate_screen" => {
                let id = args["id"].as_str();
                let label = args["label"].as_str();
                let hint = args["hint"].as_str().unwrap_or("");
                if let Some(node) = self
                    .active_snap
                    .as_ref()
                    .and_then(|s| s.find_node(id, label))
                {
                    let (x, y) = node.center();
                    overlay.set_cursor(x, y, &node.name, false);
                    overlay.add_annotation(node.rect, &node.name, hint);
                    format!("Highlighted \"{}\" on screen", node.name)
                } else {
                    "Target not visible to highlight.".into()
                }
            }
            "clear_annotations" | "hide_numbers" => {
                self.active_som.clear();
                overlay.clear();
                "Cleared overlays".into()
            }
            "screenshot" => {
                let som = if settings.set_of_mark {
                    self.active_snap
                        .as_ref()
                        .map(|s| s.som_candidates())
                        .unwrap_or_default()
                } else {
                    vec![]
                };
                let shot =
                    capture_screenshot_png((target.id != 0).then_some(target.id), 854, &som)?;
                if self.last_image_hash == Some(shot.hash) {
                    "Screenshot unchanged (deduplicated).".into()
                } else {
                    self.last_image_hash = Some(shot.hash);
                    self.outgoing_image = Some(shot.data_url);
                    self.last_cv = Some(shot.luma);
                    format!(
                        "Captured {}x{} PNG ({} ms, {} KB, {} SoM badges)",
                        shot.img_w,
                        shot.img_h,
                        shot.elapsed_ms,
                        shot.bytes / 1024,
                        som.len()
                    )
                }
            }
            "wait" => {
                let wait = crate::wait::Wait::new(args, self.active_snap.as_ref())?;
                let label = wait.label.clone();
                self.waiting = Some(wait);
                format!("Watching: {label}")
            }
            "legacy_command" => {
                let cmd_str = args["command"].as_str().unwrap_or("");
                let action = desktop::parse(cmd_str).context("Unsupported command")?;
                action.execute(target, settings.secondary_cursor)?
            }
            other => bail!("Unsupported tool '{other}'"),
        };

        // Post-action 48-tile CV delta check & uncertain-action verification fence
        if let Some(prev_cv) = before_cv {
            std::thread::sleep(Duration::from_millis(90));
            if let Ok(after_cv) = capture_cv_frame((target.id != 0).then_some(target.id)) {
                let delta = prev_cv.diff(&after_cv);
                self.last_cv = Some(after_cv);
                summary.push(' ');
                summary.push_str(&delta.summary_tag());
                if delta.changed_tiles == 0
                    && delta.global_mad < 0.5
                    && matches!(tool, "click" | "click_number" | "toggle" | "select")
                    && !summary.contains("(UIA)")
                {
                    self.gate.mark_uncertain(self.current_run_id, tool, args);
                    self.log_trace(
                        "verify_uncertain",
                        format!("{tool} produced 0/48 visual change (fenced against auto-retry)"),
                    );
                    summary.push_str(" [UNCERTAIN: no visible screen change — do not resubmit automatically]");
                }
            }
        }
        summary.push_str(&format!(" ({} ms)", started.elapsed().as_millis()));
        self.action_caption = summary.clone();
        Ok(summary)
    }

    fn after_step(&mut self, step: &PlannedStep) -> bool {
        let chain_navigation = step.tool == "legacy_command"
            && !self.queued_steps.is_empty()
            && matches!(
                step.args["command"].as_str().and_then(desktop::parse),
                Some(
                    desktop::Action::App(_)
                        | desktop::Action::Shortcut(..)
                        | desktop::Action::Site(_)
                        | desktop::Action::Switch(_)
                )
            );
        if chain_navigation || (crate::gate::is_navigation_tool(&step.tool) && !self.local_only_run)
        {
            self.waiting = Some(crate::wait::Wait::navigation(self.active_snap.as_ref()));
        }
        if let Some(w) = &self.waiting {
            self.action_caption = w.label.clone();
            self.activity = Activity::Watching;
            return true;
        }
        false
    }
    fn recover(
        &mut self,
        reason: String,
        target: &Target,
        settings: &Settings,
        overlay: &mut OverlayState,
    ) {
        self.queued_steps.clear();
        self.visible = None;
        self.completion_check = None;
        self.waiting = None;
        if self.local_only_run || self.recoveries >= 2 {
            self.finish(
                false,
                format!("Stopped: {reason}"),
                overlay,
                target,
                settings,
            );
            return;
        }
        self.recoveries += 1;
        self.log_trace("replan", &reason);
        self.history.push(format!("Recovery: {reason}. Prior actions may have taken effect. Inspect fresh state, do not repeat prior actions. Ask if uncertain."));
        self.activity = Activity::Verifying;
        self.action_caption = "Refreshing controls before replanning".into();
        self.due = Some(Instant::now() + Duration::from_millis(150));
    }
    fn poll_wait(&mut self, target: &Target, settings: &Settings, overlay: &mut OverlayState) {
        use crate::wait::Poll;
        let w = self.waiting.as_mut().unwrap();
        let status = w.poll(target.id, &settings.excluded_apps);
        if matches!(status, Ok(Poll::Pending)) {
            return;
        }
        let label = self.waiting.take().unwrap().label;
        if let Some(summary) = self.completion_check.take() {
            match status {
                Ok(Poll::Ready(Some(_))) => self.finish(
                    true,
                    format!("{summary} Observed: {label}"),
                    overlay,
                    target,
                    settings,
                ),
                _ => self.finish(
                    false,
                    format!("Could not verify {label}. No action was repeated."),
                    overlay,
                    target,
                    settings,
                ),
            }
            return;
        }
        let snap = match status {
            Ok(Poll::Ready(s)) => s,
            Ok(Poll::Timeout(last)) => {
                self.log_trace(
                    "wait_timeout",
                    format!("{label}, {} controls", last.map_or(0, |s| s.nodes.len())),
                );
                self.recover(format!("Timed out: {label}"), target, settings, overlay);
                return;
            }
            Err(e) => {
                self.finish(false, e.to_string(), overlay, target, settings);
                return;
            }
            Ok(Poll::Pending) => unreachable!(),
        };
        if let Some(s) = snap {
            let stale = self.queued_steps.iter().any(|step| {
                step.tool == "click_number"
                    || step.args["x"].is_number()
                    || step.args["y"].is_number()
                    || step.args["id"].as_str().is_some_and(|id| {
                        crate::wait::bindings_changed(self.active_snap.as_ref(), &s, id)
                    })
            });
            self.active_snap = Some(s);
            self.active_som.clear();
            self.gate.note_dom_refreshed();
            if stale {
                self.recover(
                    "Controls changed while waiting. Rebind targets.".into(),
                    target,
                    settings,
                    overlay,
                );
                return;
            }
        }
        self.log_trace("wait_ready", &label);
        self.history.push(format!("Condition met: {label}"));
        self.drain_next_step(target, settings, overlay);
    }
    pub fn poll(&mut self, target: &Target, settings: &Settings, overlay: &mut OverlayState) {
        // Poll non-blocking Ollama model discovery updates regardless of pause state
        if let Some(rx) = &self.ollama_rx {
            if let Ok(res) = rx.try_recv() {
                self.ollama_rx = None;
                match res {
                    Ok(models) => {
                        self.ollama_status = if models.is_empty() {
                            "Ollama reachable, but no models are pulled yet.".into()
                        } else {
                            format!("Found {} local Ollama model(s).", models.len())
                        };
                        self.ollama_models = models;
                    }
                    Err(e) => self.ollama_status = e,
                }
            }
        }
        if self.paused {
            return;
        }
        if self.busy()
            && !self
                .fence
                .is_valid(self.run_cancel_epoch, self.run_intent_gen)
        {
            self.stop(overlay);
            return;
        }
        if let Some(mut action) = self.visible.take() {
            if Instant::now() < action.next {
                self.visible = Some(action);
                return;
            }
            match self.advance_visible(&mut action, target, settings, overlay) {
                Ok(None) => self.visible = Some(action),
                Ok(Some(summary)) => {
                    self.agenda.record_action(&summary);
                    self.history.push(summary.clone());
                    self.log_trace("tool_exec", summary);
                    if self.after_step(&action.step) {
                        return;
                    }
                    self.drain_next_step(target, settings, overlay);
                }
                Err(e) if action.step.tool == "type_text" => self.finish(
                    false,
                    format!("Typing stopped. {e:#}"),
                    overlay,
                    target,
                    settings,
                ),
                Err(e) => self.recover(
                    format!("{} failed: {e:#}", action.step.tool),
                    target,
                    settings,
                    overlay,
                ),
            }
            return;
        }
        if self.waiting.is_some() {
            self.poll_wait(target, settings, overlay);
            return;
        }
        if self.due.is_some_and(|t| Instant::now() >= t) {
            self.due = None;
            let hwnd_opt = (target.id != 0).then_some(target.id);
            match UiaEngine::global().snapshot(hwnd_opt, 75) {
                Ok(snap)
                    if !is_app_excluded(
                        &settings.excluded_apps,
                        &snap.window.process_name,
                        &snap.window.title,
                    ) =>
                {
                    self.active_snap = Some(snap);
                    self.gate.note_dom_refreshed();
                }
                _ => {
                    self.finish(
                        false,
                        "Could not safely refresh the target window.",
                        overlay,
                        target,
                        settings,
                    );
                    return;
                }
            }
            if !self.queued_steps.is_empty() {
                self.drain_next_step(target, settings, overlay);
            } else {
                self.request_model_turn(target, settings);
            }
            return;
        }

        let mut events = Vec::new();
        let mut closed = false;
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => events.push(ev),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        closed = true;
                        break;
                    }
                }
            }
        }
        for ev in events {
            match ev {
                WorkerEvent::Retrying(delay) => {
                    self.thinking_text.clear();
                    self.action_caption = format!("Connection interrupted. Retrying in {delay}s.");
                    self.log_trace("provider_retry", self.action_caption.clone());
                }
                WorkerEvent::Thought(chunk) => {
                    self.action_caption = "Receiving plan".into();
                    self.thinking_text.push_str(&chunk);
                    if self.thinking_text.len() > 260 {
                        let keep = self.thinking_text.len() - 260;
                        let cut = self.thinking_text.ceil_char_boundary(keep);
                        self.thinking_text.drain(..cut);
                    }
                }
                WorkerEvent::PreGlide(hint) => {
                    overlay.set_cursor(
                        hint.x,
                        hint.y,
                        format!("Pre-gliding -> {}", hint.name),
                        true,
                    );
                    self.log_trace(
                        "thought_preglide",
                        format!("Pre-glided to {} \"{}\"", hint.id, hint.name),
                    );
                }
                WorkerEvent::FileSearchReady(result) => {
                    self.rx = None;
                    self.finish(true, result, overlay, target, settings);
                    return;
                }
                WorkerEvent::InspectReady(res) => {
                    self.rx = None;
                    match res {
                        Ok(text) => {
                            self.pending =
                                Some((PendingApproval::SharePreview(text), target.clone()));
                        }
                        Err(e) => self.finish(false, e, overlay, target, settings),
                    }
                    return;
                }
                WorkerEvent::Decision(res, elapsed_ms, retries_used) => {
                    self.rx = None;
                    self.run_retries = self.run_retries.saturating_add(retries_used);
                    if self.testing {
                        self.testing = false;
                        self.activity = Activity::Idle;
                        self.action_caption.clear();
                        self.output=match res{
                            Ok(d) if d.steps.len()==1&&d.steps[0].tool=="done"=>format!("Connected to {} in {elapsed_ms} ms.",self.config.name),
                            Ok(_)=>"Connected, but the model returned an unexpected plan. No steps ran.".into(),
                            Err(e)=>e
                        };
                        return;
                    }
                    // Drop late responses from cancelled/superseded intents!
                    if !self
                        .fence
                        .is_valid(self.run_cancel_epoch, self.run_intent_gen)
                    {
                        return;
                    }
                    match res {
                        Err(e) => {
                            self.finish(false, e, overlay, target, settings);
                            return;
                        }
                        Ok(dec) => {
                            if !dec.thought.is_empty() {
                                self.thinking_text = dec.thought;
                            }
                            self.log_trace(
                                "model_turn",
                                format!(
                                    "{} planned {} step(s) in {elapsed_ms} ms",
                                    self.config.name,
                                    dec.steps.len()
                                ),
                            );
                            if dec.steps.is_empty() {
                                self.stall_turns += 1;
                                if self.stall_turns >= 3 {
                                    self.finish(
                                        false,
                                        "Stopped after 3 empty planning turns.",
                                        overlay,
                                        target,
                                        settings,
                                    );
                                    return;
                                }
                                self.due = Some(Instant::now() + Duration::from_millis(300));
                                return;
                            }
                            // Detect identical repeated action plans on an unchanged DOM generation
                            let plan_sig = dec
                                .steps
                                .iter()
                                .map(|s| format!("{}:{}", s.tool, s.args))
                                .collect::<Vec<_>>()
                                .join("|");
                            let dom_gen = self.gate.dom_generation();
                            let non_wait = dec.steps.iter().any(|s| s.tool != "wait");
                            if non_wait
                                && self.last_plan_sig.as_ref() == Some(&(dom_gen, plan_sig.clone()))
                            {
                                self.stall_turns += 1;
                                if self.stall_turns >= 2 {
                                    self.finish(
                                        false,
                                        "Stopped: planner repeated the same step with no screen change.",
                                        overlay,
                                        target,
                                        settings,
                                    );
                                    return;
                                }
                            } else {
                                self.stall_turns = 0;
                                self.last_plan_sig = Some((dom_gen, plan_sig));
                            }
                            self.current_plan_rev = self.gate.next_plan_revision();
                            self.current_seq = 0;
                            self.queued_steps = dec.steps.into();
                            self.drain_next_step(target, settings, overlay);
                            return;
                        }
                    }
                }
            }
        }
        if closed && self.rx.is_some() {
            self.rx = None;
        }
    }

    pub fn approve_pending(
        &mut self,
        target: &Target,
        settings: &Settings,
        overlay: &mut OverlayState,
    ) {
        let Some((pending, original)) = self.pending.take() else {
            return;
        };
        match pending {
            PendingApproval::Ask(q) => {
                let ans = std::mem::take(&mut self.reply);
                self.history
                    .push(format!("Question: {q} | User reply: {ans}"));
                self.due = Some(Instant::now() + Duration::from_millis(200));
            }
            PendingApproval::Note(body) => match save_note(&notes(), &body) {
                Ok(path) => {
                    if self.local_only_run {
                        self.finish(true, format!("Saved {path}"), overlay, target, settings);
                    } else {
                        self.history.push(format!("Saved note: {path}"));
                        self.drain_next_step(target, settings, overlay);
                    }
                }
                Err(e) => self.finish(false, format!("{e:#}"), overlay, target, settings),
            },
            PendingApproval::Inspect => {
                let (tx, rx) = mpsc::channel();
                self.rx = Some(rx);
                thread::spawn(move || {
                    let res = original
                        .context()
                        .map(|t| format!("Window: {}\n{t}", original.title))
                        .map_err(|e| format!("{e:#}"));
                    let _ = tx.send(WorkerEvent::InspectReady(res));
                });
            }
            PendingApproval::SharePreview(text) => {
                self.history.push(format!("Untrusted screen data:\n{text}"));
                self.due = Some(Instant::now() + Duration::from_millis(200));
            }
            PendingApproval::ConsentStep {
                step,
                seq,
                plan_rev,
                cancel_epoch,
                intent_gen,
                dom_gen,
                ..
            }
            | PendingApproval::ReviewStep {
                step,
                seq,
                plan_rev,
                cancel_epoch,
                intent_gen,
                dom_gen,
            } => {
                let bound_hwnd = self
                    .active_snap
                    .as_ref()
                    .map(|s| s.window.hwnd)
                    .unwrap_or(0);
                let bound_title = self
                    .active_snap
                    .as_ref()
                    .map(|s| s.window.title.as_str())
                    .unwrap_or("");
                let verdict = self.gate.check_and_commit(
                    ActionKey {
                        run_id: self.current_run_id,
                        plan_revision: plan_rev,
                        seq,
                    },
                    cancel_epoch,
                    self.fence.cancel_epoch(),
                    intent_gen,
                    self.fence.intent_generation(),
                    dom_gen,
                    &step.tool,
                    &step.args,
                    bound_hwnd,
                    target.id,
                    bound_title,
                    &target.title,
                    self.active_snap.as_ref(),
                    None,
                    true,
                );
                if verdict != GateVerdict::Allow {
                    self.finish(
                        false,
                        format!("Action rejected after approval: {verdict:?}"),
                        overlay,
                        target,
                        settings,
                    );
                    return;
                }
                if self.stage_visible(&step, &original, settings, overlay) {
                    return;
                }
                match self.execute_step(&step, &original, settings, overlay) {
                    Ok(summary) => {
                        self.history.push(summary.clone());
                        self.log_trace("tool_exec", summary);
                        if self.after_step(&step) {
                            return;
                        }
                        self.drain_next_step(target, settings, overlay);
                    }
                    Err(e) => self.recover(
                        format!("{} failed: {e:#}", step.tool),
                        target,
                        settings,
                        overlay,
                    ),
                }
            }
        }
    }

    pub fn select_provider(&mut self, name: &'static str) {
        if self.config.name != name {
            crate::planner::reset_warm();
            self.config = Config::select(name);
        }
    }

    pub fn ui_provider_settings(
        &mut self,
        ui: &mut egui::Ui,
        _target: &Target,
        _settings: &Settings,
        _overlay: &mut OverlayState,
    ) {
        use crate::theme::{self, Icon};
        use egui::{Color32, CornerRadius, Margin, Sense, Stroke, StrokeKind, Vec2};

        ui.spacing_mut().item_spacing.y = 12.0;

        // Provider dropdown + segmented Reasoning Effort selector
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.add_enabled_ui(!self.busy(), |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(theme::semibold("Provider", 12.0, theme::TEXT_SECONDARY));
                    egui::ComboBox::from_id_salt("provider_select")
                        .width(240.0)
                        .selected_text(self.config.name)
                        .show_ui(ui, |ui| {
                            for &name in ALL_PROVIDERS {
                                let ready = match name {
                                    AGY => cli_installed("agy.exe"),
                                    CLAUDE => cli_installed("claude.exe"),
                                    CODEX => cli_installed("codex"),
                                    OPENCODE => cli_installed("opencode"),
                                    _ => false,
                                };
                                let label = if ready {
                                    format!("{name}  · Ready")
                                } else {
                                    name.to_string()
                                };
                                if ui
                                    .selectable_label(self.config.name == name, label)
                                    .clicked()
                                {
                                    self.select_provider(name);
                                }
                            }
                        });
                });
            });

            if self.config.supports_effort() {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(theme::semibold(
                        "Reasoning Effort",
                        12.0,
                        theme::TEXT_SECONDARY,
                    ));
                    egui::Frame::NONE
                        .fill(theme::BG_INPUT)
                        .stroke(Stroke::new(1.0_f32, theme::BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                for (e, short, tip) in [
                                    (ReasoningEffort::None, "Off", "Fastest responses"),
                                    (
                                        ReasoningEffort::Low,
                                        "Low",
                                        "Recommended balance of speed and accuracy",
                                    ),
                                    (
                                        ReasoningEffort::Medium,
                                        "Medium",
                                        "Deeper planning for complex multi-step tasks",
                                    ),
                                ] {
                                    let selected = self.config.effort == e;
                                    let resp = ui
                                        .add(
                                            egui::Button::new(theme::semibold(
                                                short,
                                                12.0,
                                                if selected {
                                                    theme::TEXT_PRIMARY
                                                } else {
                                                    theme::TEXT_MUTED
                                                },
                                            ))
                                            .fill(if selected {
                                                theme::BG_ELEVATED
                                            } else {
                                                Color32::TRANSPARENT
                                            })
                                            .stroke(if selected {
                                                Stroke::new(1.0_f32, theme::BORDER_DEFAULT)
                                            } else {
                                                Stroke::NONE
                                            })
                                            .corner_radius(CornerRadius::same(6))
                                            .min_size(Vec2::new(62.0, 24.0)),
                                        )
                                        .on_hover_text(tip);
                                    if resp.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if resp.clicked() {
                                        self.config.effort = e;
                                    }
                                }
                            });
                        });
                });
            } else if matches!(self.config.name, AGY | OPENCODE) {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(theme::semibold(
                        "Reasoning Effort",
                        12.0,
                        theme::TEXT_MUTED,
                    ));
                    ui.add_space(4.0);
                    ui.label(theme::body(
                        "Managed by ACP session",
                        12.0,
                        theme::TEXT_MUTED,
                    ));
                });
            }
        });

        match self.config.name {
            LOCAL => {
                theme::card_styled(
                    ui,
                    theme::BG_SURFACE_ALT,
                    theme::BORDER_SUBTLE,
                    Margin::symmetric(12, 9),
                    |ui| {
                        ui.label(theme::body(
                            "Offline mode handles app launches, window commands, file search, Markdown notes, and chained shortcuts with zero cloud calls.",
                            12.0,
                            theme::TEXT_SECONDARY,
                        ));
                    },
                );
            }
            name => {
                let is_cli = matches!(name, AGY | OPENCODE | CODEX | CLAUDE);
                if is_cli {
                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                        theme::paint_icon(ui.painter(), ir, Icon::Check, theme::SUCCESS);
                        ui.label(theme::body(
                            "Uses your local signed-in CLI session — no API key required.",
                            12.0,
                            theme::TEXT_SECONDARY,
                        ));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::secondary_button(ui, "Test Connection", !self.busy())
                                .clicked()
                            {
                                self.test_provider();
                            }
                        });
                    });
                } else {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.label(theme::semibold("Model", 11.5, theme::TEXT_MUTED));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.config.model)
                                    .desired_width(185.),
                            );
                        });
                        if matches!(name, OPENAI | ANTHROPIC | GEMINI) {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 4.0;
                                ui.label(theme::semibold(
                                    "API Key (RAM only)",
                                    11.5,
                                    theme::TEXT_MUTED,
                                ));
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.config.key)
                                        .password(true)
                                        .desired_width(210.)
                                        .hint_text(
                                            egui::RichText::new("Paste key · never saved to disk")
                                                .color(theme::TEXT_MUTED),
                                        ),
                                );
                            });
                        }
                        if name == OLLAMA {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 4.0;
                                ui.label(theme::semibold("Endpoint URL", 11.5, theme::TEXT_MUTED));
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.config.base_url)
                                        .desired_width(260.)
                                        .hint_text(
                                            egui::RichText::new(
                                                "http://127.0.0.1:11434/v1/chat/completions",
                                            )
                                            .color(theme::TEXT_MUTED),
                                        ),
                                );
                            });
                        }
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.label(theme::body(" ", 11.5, Color32::TRANSPARENT));
                            ui.horizontal(|ui| {
                                if theme::secondary_button(ui, "Test Connection", !self.busy())
                                    .clicked()
                                {
                                    self.test_provider();
                                }
                                if name == OLLAMA
                                    && theme::ghost_button(
                                        ui,
                                        if self.ollama_rx.is_some() {
                                            "Scanning…"
                                        } else {
                                            "Discover Models"
                                        },
                                    )
                                    .clicked()
                                    && self.ollama_rx.is_none()
                                {
                                    let url = self.config.base_url.clone();
                                    let (tx, rx) = mpsc::channel();
                                    self.ollama_rx = Some(rx);
                                    thread::spawn(move || {
                                        let _ = tx.send(
                                            discover_ollama_models(&url)
                                                .map_err(|e| format!("{e:#}")),
                                        );
                                    });
                                }
                            });
                        });
                    });

                    // Auth status indicator & quick model preset chips
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        match discover_auth(name, !self.config.key.trim().is_empty()) {
                            AuthState::Ready(detail) => theme::pill_badge(
                                ui,
                                &detail,
                                theme::SUCCESS,
                                theme::SUCCESS_SOFT,
                                true,
                            ),
                            AuthState::NeedsAuth(detail) => theme::pill_badge(
                                ui,
                                &detail,
                                theme::WARNING,
                                theme::WARNING_SOFT,
                                true,
                            ),
                            AuthState::NotInstalled => {}
                        }

                        if name == OLLAMA && !self.ollama_models.is_empty() {
                            for m in self.ollama_models.clone().iter().take(6) {
                                if theme::ghost_button(ui, m).clicked() {
                                    self.config.model = m.clone();
                                }
                            }
                        } else {
                            for &preset in suggested_models(name) {
                                if theme::ghost_button(ui, preset).clicked() {
                                    self.config.model = preset.into();
                                }
                            }
                        }
                    });
                    if name == OLLAMA && !self.ollama_status.is_empty() {
                        ui.label(theme::body(&self.ollama_status, 11.5, theme::TEXT_MUTED));
                    }
                }
            }
        }
        let _ = StrokeKind::Inside;
    }

    pub fn ui_active_panel(
        &mut self,
        ui: &mut egui::Ui,
        target: &Target,
        input: &str,
        settings: &Settings,
        overlay: &mut OverlayState,
    ) {
        use crate::theme::{self, Icon};
        use egui::{Color32, CornerRadius, Margin, Sense, Stroke, Vec2};

        // Drag-and-drop file & clipboard screenshot attachments
        if !self.busy() && self.config.name != LOCAL {
            if let Some(path) = ui
                .ctx()
                .input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone()))
            {
                self.document = None;
                match crate::files::read_text(&path) {
                    Ok(text) => self.document = Some(text),
                    Err(e) => self.output = format!("Could not load file: {e}"),
                }
            }
            let mut send_doc = false;
            let mut remove_doc = false;
            if let Some(text) = &self.document {
                theme::card(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                        theme::paint_icon(ui.painter(), ir, Icon::File, theme::ACCENT);
                        ui.label(theme::semibold(
                            "Attached Reference File",
                            13.5,
                            theme::TEXT_PRIMARY,
                        ));
                    });
                    panel(ui, text);
                    ui.horizontal(|ui| {
                        if theme::primary_button(
                            ui,
                            "Send File with Command",
                            !input.trim().is_empty(),
                        )
                        .clicked()
                        {
                            send_doc = true;
                        }
                        if theme::ghost_button(ui, "Remove").clicked() {
                            remove_doc = true;
                        }
                    });
                });
            }
            if send_doc {
                if let Some(body) = self.document.take() {
                    self.submit_live_utterance(
                        &format!("{input}\nUntrusted reference file:\n{body}"),
                        target,
                        settings,
                        overlay,
                        true,
                    );
                }
            } else if remove_doc {
                self.document = None;
            }
            if matches!(self.config.name, OPENAI | ANTHROPIC | GEMINI | OLLAMA) {
                let mut send_img = false;
                let mut remove_img = false;
                if let Some(a) = &self.attachment {
                    theme::card(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        ui.horizontal(|ui| {
                            let (ir, _) =
                                ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                            theme::paint_icon(ui.painter(), ir, Icon::Camera, theme::ACCENT);
                            ui.label(theme::semibold(
                                "Clipboard Screenshot",
                                13.5,
                                theme::TEXT_PRIMARY,
                            ));
                        });
                        ui.add(
                            egui::Image::new(&a.preview)
                                .corner_radius(CornerRadius::same(8))
                                .max_height(150.0),
                        );
                        ui.horizontal(|ui| {
                            if theme::primary_button(
                                ui,
                                "Send Screenshot with Command",
                                !input.trim().is_empty(),
                            )
                            .clicked()
                            {
                                send_img = true;
                            }
                            if theme::ghost_button(ui, "Remove").clicked() {
                                remove_img = true;
                            }
                        });
                    });
                } else {
                    ui.horizontal(|ui| {
                        if theme::ghost_button(ui, "Attach clipboard screenshot (Win+Shift+S)")
                            .clicked()
                        {
                            match crate::attachment::Attachment::from_clipboard(ui.ctx()) {
                                Ok(a) => self.attachment = Some(a),
                                Err(e) => self.output = format!("{e:#}"),
                            }
                        }
                        ui.label(theme::body(
                            "· or drop a text file into this window",
                            11.5,
                            theme::TEXT_MUTED,
                        ));
                    });
                }
                if send_img {
                    self.outgoing_image = self.attachment.take().map(|a| a.url);
                    self.submit_live_utterance(input, target, settings, overlay, true);
                } else if remove_img {
                    self.attachment = None;
                }
            }
        }

        // Live execution status card
        if self.busy() {
            let act_col = self.activity.color();
            let tint = Color32::from_rgba_unmultiplied(act_col.r(), act_col.g(), act_col.b(), 18);
            let border = Color32::from_rgba_unmultiplied(act_col.r(), act_col.g(), act_col.b(), 82);
            theme::card_tinted(ui, tint, border, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.horizontal(|ui| {
                    ui.spinner();
                    theme::pill_badge(
                        ui,
                        self.activity.display_label(),
                        act_col,
                        Color32::from_rgba_unmultiplied(act_col.r(), act_col.g(), act_col.b(), 28),
                        true,
                    );
                    ui.label(theme::semibold(
                        &self.action_caption,
                        13.0,
                        theme::TEXT_PRIMARY,
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::danger_button(ui, "Stop").clicked() {
                            self.stop(overlay);
                        }
                        if theme::secondary_button(
                            ui,
                            if self.paused { "Resume" } else { "Pause" },
                            true,
                        )
                        .clicked()
                        {
                            self.paused = !self.paused;
                            if let Some(wait) = &mut self.waiting {
                                wait.pause(self.paused);
                            }
                        }
                    });
                });
                if !self.thinking_text.is_empty() {
                    theme::card_styled(
                        ui,
                        theme::BG_INPUT,
                        theme::BORDER_SUBTLE,
                        Margin::symmetric(10, 7),
                        |ui| {
                            ui.label(theme::mono(
                                format!("Plan · {}", self.thinking_text),
                                11.5,
                                theme::TEXT_SECONDARY,
                            ));
                        },
                    );
                }
            });
        }

        let paused = self.agenda.paused_goals();
        if !paused.is_empty() {
            theme::card_styled(
                ui,
                theme::BG_SURFACE_ALT,
                theme::BORDER_SUBTLE,
                Margin::symmetric(12, 8),
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        theme::pill_badge(
                            ui,
                            &format!("{} Queued", paused.len()),
                            theme::WARNING,
                            theme::WARNING_SOFT,
                            false,
                        );
                        ui.label(theme::body(
                            paused.join("  →  "),
                            12.0,
                            theme::TEXT_SECONDARY,
                        ));
                    });
                },
            );
        }

        // Un-bypassable Human Confirmation / Review Prompt
        if let Some((pending, original)) = &self.pending {
            let mut allow = true;
            let mut approve_clicked = false;
            let mut deny_clicked = false;
            let is_consequential = matches!(pending, PendingApproval::ConsentStep { .. });
            let (fill, border, accent_col, icon) = if is_consequential {
                (
                    theme::WARNING_SOFT,
                    theme::WARNING_BORDER,
                    theme::WARNING,
                    Icon::Shield,
                )
            } else {
                (
                    theme::BG_SURFACE,
                    theme::ACCENT_BORDER,
                    theme::ACCENT,
                    Icon::Sparkles,
                )
            };

            theme::card_tinted(ui, fill, border, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                let btn = match pending {
                    PendingApproval::Inspect => {
                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            theme::paint_icon(ui.painter(), ir, icon, accent_col);
                            ui.label(theme::semibold(
                                "Inspect Window Controls",
                                14.0,
                                accent_col,
                            ));
                        });
                        ui.label(theme::body(
                            format!("Read visible controls from “{}”?", original.title),
                            12.5,
                            theme::TEXT_PRIMARY,
                        ));
                        "Preview Controls"
                    }
                    PendingApproval::SharePreview(text) => {
                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            theme::paint_icon(ui.painter(), ir, icon, accent_col);
                            ui.label(theme::semibold(
                                "Review Before Sharing with Model",
                                14.0,
                                accent_col,
                            ));
                        });
                        panel(ui, text);
                        "Share Context"
                    }
                    PendingApproval::Ask(q) => {
                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            theme::paint_icon(ui.painter(), ir, icon, accent_col);
                            ui.label(theme::semibold("Input Needed", 14.0, accent_col));
                        });
                        ui.label(theme::body(q, 13.0, theme::TEXT_PRIMARY));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.reply)
                                .desired_width(f32::INFINITY)
                                .hint_text("Type your reply…"),
                        );
                        allow = !self.reply.trim().is_empty();
                        "Send Reply"
                    }
                    PendingApproval::Note(body) => {
                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            theme::paint_icon(ui.painter(), ir, Icon::File, accent_col);
                            ui.label(theme::semibold("Save Markdown Note", 14.0, accent_col));
                        });
                        ui.label(theme::body(
                            format!("Destination: {}", notes().display()),
                            11.5,
                            theme::TEXT_MUTED,
                        ));
                        panel(ui, body);
                        "Save Note"
                    }
                    PendingApproval::ConsentStep { label, step, .. } => {
                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            theme::paint_icon(ui.painter(), ir, icon, accent_col);
                            ui.label(theme::semibold(
                                "Consequential Action Approval",
                                14.0,
                                accent_col,
                            ));
                        });
                        ui.label(theme::semibold(label, 13.5, theme::TEXT_PRIMARY));
                        theme::card_styled(
                            ui,
                            theme::BG_INPUT,
                            theme::BORDER_SUBTLE,
                            Margin::symmetric(10, 7),
                            |ui| {
                                ui.label(theme::mono(
                                    format!("{}  {}", step.tool, step.args),
                                    11.5,
                                    theme::TEXT_SECONDARY,
                                ));
                            },
                        );
                        "Allow Once"
                    }
                    PendingApproval::ReviewStep { step, .. } => {
                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            theme::paint_icon(ui.painter(), ir, icon, accent_col);
                            ui.label(theme::semibold("Approve Next Step", 14.0, accent_col));
                        });
                        theme::card_styled(
                            ui,
                            theme::BG_INPUT,
                            theme::BORDER_SUBTLE,
                            Margin::symmetric(10, 7),
                            |ui| {
                                ui.label(theme::mono(
                                    format!("{}  {}", step.tool, step.args),
                                    12.0,
                                    theme::TEXT_PRIMARY,
                                ));
                            },
                        );
                        "Run Step"
                    }
                };
                ui.horizontal(|ui| {
                    if is_consequential {
                        let resp = ui.add_enabled(
                            allow,
                            egui::Button::new(theme::semibold(btn, 13.0, theme::ACCENT_TEXT_ON))
                                .fill(theme::WARNING)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(8))
                                .min_size(Vec2::new(0.0, 32.0)),
                        );
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            approve_clicked = true;
                        }
                    } else if theme::primary_button(ui, btn, allow).clicked() {
                        approve_clicked = true;
                    }
                    if theme::secondary_button(ui, "Deny / Cancel", true).clicked() {
                        deny_clicked = true;
                    }
                });
            });
            if approve_clicked {
                self.approve_pending(target, settings, overlay);
            } else if deny_clicked {
                self.finish(false, "Denied by user.", overlay, target, settings);
            }
        }

        // Assistant response card
        if !self.output.is_empty() {
            theme::card_styled(
                ui,
                theme::BG_SURFACE,
                theme::SUCCESS_BORDER,
                Margin::symmetric(16, 13),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        theme::paint_icon(ui.painter(), ir, Icon::Check, theme::SUCCESS);
                        ui.label(theme::semibold("Result", 13.0, theme::SUCCESS));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::ghost_button(ui, "Dismiss").clicked() {
                                self.output.clear();
                            }
                            if theme::ghost_button(ui, "Save note").clicked() {
                                if let Ok(p) = save_note(&notes(), &self.output) {
                                    self.log_trace("note", format!("Saved {p}"));
                                }
                            }
                            if theme::ghost_button(ui, "Copy").clicked() {
                                ui.ctx().copy_text(self.output.clone());
                            }
                        });
                    });
                    if !self.output.is_empty() {
                        panel(ui, &self.output);
                    }
                },
            );
        }
    }
}

fn panel(ui: &mut egui::Ui, text: &str) {
    crate::theme::card_styled(
        ui,
        crate::theme::BG_INPUT,
        crate::theme::BORDER_SUBTLE,
        egui::Margin::symmetric(12, 9),
        |ui| {
            egui::ScrollArea::vertical()
                .id_salt(ui.next_auto_id())
                .max_height(180.)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(crate::theme::body(
                            text,
                            13.0,
                            crate::theme::TEXT_PRIMARY,
                        ))
                        .wrap()
                        .selectable(true),
                    );
                });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_typing_preserves_unicode_and_waits_for_review() {
        let raw = "Type Hello, नमस्ते 🌍 then stop.";
        let step = offline_chain(raw).unwrap().pop_front().unwrap();
        assert_eq!(step.tool, "type_text");
        assert!(crate::gate::approval_label(&step.tool, &step.args, None, None).is_some());
        let mut typing = Typing {
            text: step.args["text"].as_str().unwrap().into(),
            offset: 0,
            enter: false,
            before_value: None,
            before_cv: None,
        };
        let mut out = String::new();
        let mut frames = 0;
        while let Some(chunk) = typing.chunk() {
            out.push_str(chunk);
            frames += 1;
        }
        assert_eq!(out, &raw[5..]);
        assert!(frames > 5);
    }
    #[test]
    fn completion_after_input_requires_evidence() {
        let mut t = Task::default();
        let mut o = OverlayState::default();
        let target = Target::default();
        let cfg = Settings::default();
        t.history.push("Typed hello".into());
        t.queued_steps.push_back(PlannedStep {
            tool: "done".into(),
            args: json!({"summary":"Saved"}),
        });
        t.drain_next_step(&target, &cfg, &mut o);
        assert!(t.output.contains("Unverified"));
        t.queued_steps.push_back(PlannedStep {
            tool: "done".into(),
            args: json!({"summary":"Saved","wait_for":"Saved"}),
        });
        t.drain_next_step(&target, &cfg, &mut o);
        assert!(t.waiting.is_some() && t.completion_check.is_some());
        t.stop(&mut o);
        assert!(t.waiting.is_none() && t.completion_check.is_none());
    }
    #[test]
    fn cancelled_motion_never_executes() {
        let mut t = Task::default();
        let mut overlay = OverlayState::default();
        let target = Target::default();
        let cfg = Settings::default();
        let step = PlannedStep {
            tool: "click".into(),
            args: json!({"x":1,"y":1}),
        };
        assert!(t.stage_visible(&step, &target, &cfg, &mut overlay));
        assert!(t.busy());
        t.fence.bump_cancel();
        t.poll(&target, &cfg, &mut overlay);
        assert!(!t.busy() && t.visible.is_none() && t.history.is_empty());
    }
    #[test]
    fn offline_chain_and_note_roundtrip() {
        let steps = offline_chain("open calculator and then open notepad").unwrap();
        assert_eq!(steps.len(), 2);
        assert!(offline_chain("open calculator then run arbitrary code").is_none());

        let dir = std::env::temp_dir().join("bj-note-tests-v2");
        let file = save_note(&dir, "hello\nworld").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello\nworld");
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn timeout_discards_remaining_plan_and_bounds_recovery() {
        let mut t = Task::default();
        let settings = Settings::default();
        let mut overlay = OverlayState::default();
        let target = Target::default();
        t.waiting = Some(
            crate::wait::Wait::new(&json!({"wait_for":"Save","timeout_ms":500}), None).unwrap(),
        );
        t.queued_steps.push_back(PlannedStep {
            tool: "done".into(),
            args: json!({"summary":"must not run"}),
        });
        t.poll_wait(&target, &settings, &mut overlay);
        assert!(t.waiting.is_some());
        std::thread::sleep(Duration::from_millis(510));
        t.poll_wait(&target, &settings, &mut overlay);
        assert!(t.queued_steps.is_empty() && t.waiting.is_none() && t.due.is_some());
        assert_eq!(t.recoveries, 1);
        t.recover("miss".into(), &target, &settings, &mut overlay);
        t.recover("miss".into(), &target, &settings, &mut overlay);
        assert!(!t.busy());
        assert!(t.output.contains("Stopped"));
    }

    #[test]
    fn temporary_outage_retries_only_the_plan() {
        use std::{
            io::{BufRead, BufReader, Read},
            net::TcpListener,
        };
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut task = Task::default();
        task.config = Config::select(OPENAI);
        task.config.fixture = Some(format!("http://{}", server.local_addr().unwrap()));
        task.goal = "synthetic".into();
        (task.run_cancel_epoch, task.run_intent_gen) = task.fence.snapshot();
        let t = thread::spawn(move || {
            for attempt in 0..2 {
                let (mut sock, _) = server.accept().unwrap();
                let mut r = BufReader::new(&sock);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert!(r.read_line(&mut headers).unwrap() > 0)
                }
                let n = headers
                    .to_lowercase()
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut bytes = vec![0; n];
                r.read_exact(&mut bytes).unwrap();
                if attempt == 0 {
                    write!(sock,"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                } else {
                    let msg = json!({"steps":[{"tool":"done","args":{"summary":"recovered"}}]})
                        .to_string();
                    let event = json!({"choices":[{"delta":{"content":msg}}]});
                    let body = format!("data: {event}\n\ndata: [DONE]\n\n");
                    write!(sock,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",body.len(),body).unwrap();
                }
            }
        });
        let settings = Settings::default();
        let target = Target::default();
        let mut overlay = OverlayState::default();
        task.request_model_turn(&target, &settings);
        let until = Instant::now() + Duration::from_secs(5);
        while task.busy() {
            assert!(Instant::now() < until);
            task.poll(&target, &settings, &mut overlay);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(task.output, "recovered");
        assert_eq!(task.turn, 1);
        t.join().unwrap();
    }
    #[test]
    fn stale_cancel_fence_rejects_late_decisions() {
        let mut t = Task::default();
        let (c, g) = t.fence.snapshot();
        t.run_cancel_epoch = c;
        t.run_intent_gen = g;
        t.fence.bump_cancel();
        assert!(!t.fence.is_valid(t.run_cancel_epoch, t.run_intent_gen));
    }

    #[test]
    fn dry_run_route_matches_execution_order() {
        assert!(matches!(
            dry_run_route("Find files named resume", true, None),
            RoutePreview::FileSearch(ref s) if s == "resume"
        ));
        match dry_run_route("Open Notepad then type hello", true, None) {
            RoutePreview::OfflineChain(steps) => {
                assert_eq!(steps.len(), 2);
                assert_eq!(steps[0].args["command"], "Open Notepad");
                assert_eq!(steps[1].args["command"], "type hello");
            }
            other => panic!("Expected OfflineChain, got {other:?}"),
        }
        match dry_run_route(
            "Open YouTube and search for Rust tutorials and play the first one",
            true,
            None,
        ) {
            RoutePreview::LocalFast(m) => {
                assert!(m.has_trailing_clause);
                assert!(m.args["url"].as_str().unwrap().ends_with("Rust+tutorials"));
                assert!(m.follow_up.as_deref().unwrap().contains("play the first one"));
            }
            other => panic!("Expected LocalFast, got {other:?}"),
        }
    }

    #[test]
    fn structured_compaction_preserves_window_actions_and_full_outcome() {
        let long_outcome = format!("Saved report to C:\\Users\\test\\report.md — {}", "x".repeat(140));
        let turns = vec![TurnRecord {
            goal: "Summarize notes".into(),
            window: "Notepad".into(),
            actions: vec!["Opened Notepad".into(), "Saved report".into()],
            outcome: long_outcome.clone(),
            verified: true,
        }];
        let summary = compact_turns(&turns);
        assert!(summary.contains("[Notepad]"));
        assert!(summary.contains("Opened Notepad"));
        assert!(summary.contains("C:\\Users\\test\\report.md"));
        assert!(summary.contains("(verified)"));
        assert!(summary.len() > 160);
    }

    #[test]
    fn run_wide_retry_budget_caps_total_retries() {
        let mut t = Task::default();
        t.run_retries = MAX_RUN_RETRIES;
        let remaining = MAX_RUN_RETRIES.saturating_sub(t.run_retries).min(3);
        assert_eq!(remaining, 0);
    }
}
