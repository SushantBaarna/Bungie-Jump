use crate::{
    agenda::{AgendaChange, TaskAgenda},
    controls::{TargetVerification, UiSnapshot, UiaEngine},
    desktop::{self, Target},
    gate::{
        is_app_excluded, ActionKey, ExecutionGate, GateVerdict, TraceRun,
    },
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

#[derive(Debug)]
enum WorkerEvent {
    Thought(String),
    PreGlide(PreGlideHint),
    Decision(Result<AgentDecision, String>, u128),
    InspectReady(Result<String, String>),
    FileSearchReady(String),
}

#[derive(Debug)]
enum PendingApproval {
    Delegate,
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

fn offline_chain(s: &str) -> Option<VecDeque<PlannedStep>> {
    let l = s.to_ascii_lowercase();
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

pub struct Task {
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
    session_turns: Vec<(String, String)>,
    compacted: Option<CompactedMemory>,
    reply: String,

    queued_steps: VecDeque<PlannedStep>,
    pending: Option<(PendingApproval, Target)>,
    runner: Option<Dive>,
    rx: Option<mpsc::Receiver<WorkerEvent>>,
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
            runner: None,
            rx: None,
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
            || self.runner.is_some()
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
        self.gate.on_cancel();
        desktop::emergency_release_all_inputs();
        self.outgoing_image = None;
        self.pending = None;
        self.rx = None;
        self.runner = None;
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

    fn finish(&mut self, success: bool, msg: impl Into<String>, overlay: &mut OverlayState, target: &Target, settings: &Settings) {
        let msg = msg.into();
        if let Some(run) = self.traces.first_mut() {
            if run.id == self.current_run_id && !run.finished {
                run.finish(success, &msg);
            }
        }
        if success && !self.goal.is_empty() {
            self.session_turns.push((self.goal.clone(), msg.clone()));
            if self.session_turns.len() >= 7 && self.compacted.is_none() {
                let n = self.session_turns.len();
                let bullets: Vec<String> = self
                    .session_turns
                    .iter()
                    .take(n)
                    .enumerate()
                    .map(|(i, (g, s))| format!("{}. {} -> {}", i + 1, g, s.chars().take(100).collect::<String>()))
                    .collect();
                self.compacted = Some(CompactedMemory {
                    summary: bullets.join("\n"),
                    covered_turns: n,
                    watermark_intent_gen: self.fence.intent_generation(),
                });
            }
            if self.session_turns.len() >= 10 {
                self.needs_session_rollover = true;
                self.session_turns = self.session_turns.split_off(self.session_turns.len().saturating_sub(3));
            }
        }

        self.outgoing_image = None;
        self.pending = None;
        self.rx = None;
        self.runner = None;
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
                    if let Ok(snap) = UiaEngine::global().snapshot(
                        (target.id != 0).then_some(target.id),
                        75,
                    ) {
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
                    format!("Privacy block: '{}' is in excluded_apps.", snap.window.process_name),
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

        // 1. Offline local file search & `then`-chains
        if !force_engine {
            if let Some(term) = crate::files::search_term(goal) {
                self.local_only_run = true;
                self.activity = Activity::Reading;
                let (tx, rx) = mpsc::channel();
                self.rx = Some(rx);
                thread::spawn(move || {
                    let _ = tx.send(WorkerEvent::FileSearchReady(crate::files::search(&term)));
                });
                return;
            }
            if let Some(steps) = offline_chain(goal) {
                self.local_only_run = true;
                self.queued_steps = steps;
                self.current_plan_rev = self.gate.next_plan_revision();
                self.current_seq = 0;
                self.drain_next_step(target, settings, overlay);
                return;
            }
            // 2. Tier 0 Deterministic Local Fast-Path (<15ms, 0 LLM turns!)
            if let Some(fast) = desktop::route_local_fast(goal, is_final, self.active_snap.as_ref()) {
                self.log_trace(
                    "tier0_local",
                    format!(
                        "Matched {} (trailing={})",
                        fast.tool, fast.has_trailing_clause
                    ),
                );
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
        }

        match self.config.name {
            LOCAL => self.finish(
                false,
                "Offline mode active. Select Antigravity (Warm ACP), Claude Code, OpenAI, Gemini, or Ollama in Providers for multi-step AI tasks.",
                overlay,
                target,
                settings,
            ),
            DIVE => {
                self.pending = Some((PendingApproval::Delegate, target.clone()));
            }
            _ => self.request_model_turn(target, settings),
        }
    }

    fn request_model_turn(&mut self, target: &Target, settings: &Settings) {
        if self.local_only_run {
            self.finish(true, self.history.last().cloned().unwrap_or_else(|| "Done.".into()), &mut OverlayState::default(), target, settings);
            return;
        }
        if self.turn >= 24 {
            self.finish(false, "Stopped at safety step limit (24 turns).", &mut OverlayState::default(), target, settings);
            return;
        }
        self.turn += 1;
        self.activity = Activity::Thinking;
        self.action_caption = format!("Planning ({}, turn {})…", self.config.name, self.turn);

        // Pointer inspection if user asked "what does this mean?"
        let mut pointer_note = String::new();
        let low = self.goal.to_ascii_lowercase();
        if ["what does this", "what is this", "under my cursor", "under my pointer"]
            .iter()
            .any(|p| low.contains(p))
        {
            let (px, py) = desktop::cursor_pos();
            if let Ok(Some(el)) = UiaEngine::global().element_at_point(px, py) {
                pointer_note = format!(
                    "\nUSER POINTER @({px},{py}): {} \"{}\" val={:?}",
                    el.role, el.name, el.value
                );
                self.log_trace("pointer", format!("Under cursor: {} \"{}\"", el.role, el.name));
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
        let preglide_on = settings.thought_preglide;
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
            let res = cfg
                .ask(&prompt, image, rollover, Some(&mut on_thought))
                .and_then(|s| extract_decision(&s))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(WorkerEvent::Decision(res, began.elapsed().as_millis()));
        });
    }

    fn drain_next_step(&mut self, target: &Target, settings: &Settings, overlay: &mut OverlayState) {
        while let Some(step) = self.queued_steps.pop_front() {
            self.current_seq += 1;
            let seq = self.current_seq;
            let plan_rev = self.current_plan_rev;
            let dom_gen = self.gate.dom_generation();

            match step.tool.as_str() {
                "done" | "answer" => {
                    let msg = step.args["summary"]
                        .as_str()
                        .or_else(|| step.args["text"].as_str())
                        .unwrap_or("Done.")
                        .to_string();
                    self.finish(true, msg, overlay, target, settings);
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
                            self.history.push(format!("Observed {} controls.", snap.nodes.len()));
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
            if !settings.autopilot && !self.local_only_run {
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

            let bound_hwnd = self.active_snap.as_ref().map(|s| s.window.hwnd).unwrap_or(0);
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
                GateVerdict::Allow => {
                    match self.execute_step(&step, target, settings, overlay) {
                        Ok(summary) => {
                            self.agenda.record_action(&summary);
                            self.history.push(summary.clone());
                            self.log_trace("tool_exec", summary);
                        }
                        Err(e) => {
                            let err_msg = format!("{} failed: {e:#}", step.tool);
                            self.history.push(err_msg.clone());
                            self.log_trace("tool_err", err_msg);
                            self.queued_steps.clear();
                            break;
                        }
                    }
                }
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
                    self.finish(false, format!("Blocked by ExecutionGate: {other:?}"), overlay, target, settings);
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
                    s.tabs
                        .iter()
                        .find(|t| t.title.to_ascii_lowercase().contains(&q.to_ascii_lowercase()))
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
                let _ = target.focus();
                desktop::mouse_scroll(dir, amt, None);
                format!("Scrolled {dir} ({amt})")
            }
            "hotkey" | "key" => {
                let keys = args["keys"].as_str().context("Missing keys")?;
                let _ = target.focus();
                desktop::send_hotkey_str(keys)?;
                format!("Pressed {keys}")
            }
            "drag" => {
                let x1 = args["x1"].as_i64().context("Missing x1")? as i32;
                let y1 = args["y1"].as_i64().context("Missing y1")? as i32;
                let x2 = args["x2"].as_i64().context("Missing x2")? as i32;
                let y2 = args["y2"].as_i64().context("Missing y2")? as i32;
                overlay.set_cursor(x2, y2, "Dragging", false);
                desktop::mouse_drag(x1, y1, x2, y2, 14);
                format!("Dragged ({x1},{y1}) -> ({x2},{y2})")
            }
            "type_text" => {
                let text = args["text"].as_str().unwrap_or("");
                let enter = args["press_enter"] == true || args["pressEnter"] == true;
                if let Some(id) = args["id"].as_str() {
                    if let Some(node) = self.active_snap.as_ref().and_then(|s| s.find_node(Some(id), None)) {
                        let (cx, cy) = node.center();
                        overlay.set_cursor(cx, cy, format!("Typing in {}", node.name), false);
                        let res = UiaEngine::global().set_value(id, text);
                        if res.as_ref().is_ok_and(|r| r.used_pattern) {
                            if enter {
                                let _ = desktop::send_hotkey_str("enter");
                            }
                        } else {
                            desktop::mouse_click(cx, cy, false, false);
                            std::thread::sleep(Duration::from_millis(40));
                            desktop::type_unicode_text(text, enter);
                        }
                    } else {
                        desktop::type_unicode_text(text, enter);
                    }
                } else {
                    let _ = target.focus();
                    desktop::type_unicode_text(text, enter);
                }
                format!("Typed \"{}\"", text.chars().take(32).collect::<String>())
            }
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
                    match UiaEngine::global().verify_target(&node.id, &node.role, &node.name, node.rect)? {
                        TargetVerification::ProtectedField { name } => bail!("Blocked protected field '{name}'"),
                        TargetVerification::StaleTarget { reason } => bail!("Stale target: {reason}"),
                        _ => {}
                    }
                    let (cx, cy) = node.center();
                    overlay.set_cursor(cx, cy, format!("{tool} {}", node.name), false);
                    let res = match tool {
                        "toggle" => UiaEngine::global().toggle(&node.id)?,
                        "select" => UiaEngine::global().select(&node.id)?,
                        _ => UiaEngine::global().invoke(&node.id)?,
                    };
                    if !res.used_pattern {
                        let (px, py) = res.center.unwrap_or((cx, cy));
                        desktop::mouse_click(px, py, args["right"] == true, args["double"] == true);
                    }
                    format!(
                        "{} \"{}\" ({})",
                        tool,
                        node.name,
                        if res.used_pattern { "UIA" } else { "native" }
                    )
                } else if let (Some(x), Some(y)) = (args["x"].as_i64(), args["y"].as_i64()) {
                    overlay.set_cursor(x as i32, y as i32, "Clicking", false);
                    desktop::mouse_click(x as i32, y as i32, args["right"] == true, args["double"] == true);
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
                if let Some(node) = self.active_snap.as_ref().and_then(|s| s.find_node(id, label)) {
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
                let shot = capture_screenshot_png((target.id != 0).then_some(target.id), 854, &som)?;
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
                let ms = args["ms"].as_u64().unwrap_or(400).min(2500);
                std::thread::sleep(Duration::from_millis(ms));
                format!("Waited {ms} ms")
            }
            "legacy_command" => {
                let cmd_str = args["command"].as_str().unwrap_or("");
                let action = desktop::parse(cmd_str).context("Unsupported command")?;
                action.execute(target)?
            }
            other => bail!("Unsupported tool '{other}'"),
        };

        // Post-action 48-tile CV delta check
        if let Some(prev_cv) = before_cv {
            std::thread::sleep(Duration::from_millis(90));
            if let Ok(after_cv) = capture_cv_frame((target.id != 0).then_some(target.id)) {
                let delta = prev_cv.diff(&after_cv);
                self.last_cv = Some(after_cv);
                summary.push(' ');
                summary.push_str(&delta.summary_tag());
            }
        }
        summary.push_str(&format!(" ({} ms)", started.elapsed().as_millis()));
        self.action_caption = summary.clone();
        Ok(summary)
    }

    pub fn poll(&mut self, target: &Target, settings: &Settings, overlay: &mut OverlayState) {
        if self.paused {
            return;
        }
        if let Some(r) = &mut self.runner {
            match r.poll(&mut self.history) {
                Ok(Some(msg)) => self.finish(true, msg, overlay, target, settings),
                Err(e) => self.finish(false, e.to_string(), overlay, target, settings),
                _ => {}
            }
            return;
        }
        if self.due.is_some_and(|t| Instant::now() >= t) {
            self.due = None;
            let hwnd_opt = (target.id != 0).then_some(target.id);
            if let Ok(snap) = UiaEngine::global().snapshot(hwnd_opt, 75) {
                self.active_snap = Some(snap);
                self.gate.note_dom_refreshed();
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
                WorkerEvent::Thought(chunk) => {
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
                            self.pending = Some((PendingApproval::SharePreview(text), target.clone()));
                        }
                        Err(e) => self.finish(false, e, overlay, target, settings),
                    }
                    return;
                }
                WorkerEvent::Decision(res, elapsed_ms) => {
                    self.rx = None;
                    // Drop late responses from cancelled/superseded intents!
                    if !self.fence.is_valid(self.run_cancel_epoch, self.run_intent_gen) {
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
                            self.stall_turns = 0;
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

    pub fn approve_pending(&mut self, target: &Target, settings: &Settings, overlay: &mut OverlayState) {
        let Some((pending, original)) = self.pending.take() else {
            return;
        };
        match pending {
            PendingApproval::Delegate => match Dive::start(&self.config, &self.goal) {
                Ok(d) => self.runner = Some(d),
                Err(e) => self.finish(false, format!("{e:#}"), overlay, target, settings),
            },
            PendingApproval::Ask(q) => {
                let ans = std::mem::take(&mut self.reply);
                self.history.push(format!("Question: {q} | User reply: {ans}"));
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
                let bound_hwnd = self.active_snap.as_ref().map(|s| s.window.hwnd).unwrap_or(0);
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
                    self.finish(false, format!("Action rejected after approval: {verdict:?}"), overlay, target, settings);
                    return;
                }
                match self.execute_step(&step, &original, settings, overlay) {
                    Ok(summary) => {
                        self.history.push(summary.clone());
                        self.log_trace("tool_exec", summary);
                        self.drain_next_step(target, settings, overlay);
                    }
                    Err(e) => self.finish(false, format!("Stopped: {e:#}"), overlay, target, settings),
                }
            }
        }
    }

    pub fn ui_provider_settings(&mut self, ui: &mut egui::Ui, target: &Target, settings: &Settings, overlay: &mut OverlayState) {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Provider");
            ui.add_enabled_ui(!self.busy(), |ui| {
                egui::ComboBox::from_id_salt("provider_select")
                    .selected_text(self.config.name)
                    .show_ui(ui, |ui| {
                        for &name in ALL_PROVIDERS {
                            let badge = match name {
                                AGY => if cli_installed("agy.exe") { "  [READY]" } else { "" },
                                CLAUDE => if cli_installed("claude.exe") { "  [READY]" } else { "" },
                                CODEX => if cli_installed("codex") { "  [READY]" } else { "" },
                                OPENCODE => if cli_installed("opencode") { "  [READY]" } else { "" },
                                DIVE => if dive_path().is_file() { "  [READY]" } else { "" },
                                _ => "",
                            };
                            if ui
                                .selectable_label(self.config.name == name, format!("{name}{badge}"))
                                .clicked()
                                && self.config.name != name
                            {
                                crate::planner::reset_warm();
                                self.config = Config::select(name);
                            }
                        }
                    });
            });
            egui::ComboBox::from_id_salt("effort_select")
                .selected_text(self.config.effort.label())
                .show_ui(ui, |ui| {
                    for e in [ReasoningEffort::None, ReasoningEffort::Low, ReasoningEffort::Medium] {
                        ui.selectable_value(&mut self.config.effort, e, e.label());
                    }
                });
        });

        match self.config.name {
            LOCAL => {
                ui.small("Tier 0 local commands, offline file search, Markdown notes, and `then` chains work with $0 cloud calls.");
            }
            DIVE => {
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.config.provider).desired_width(130.).hint_text("Provider"));
                    ui.add(egui::TextEdit::singleline(&mut self.config.model).desired_width(130.).hint_text("Model"));
                    ui.checkbox(&mut self.config.realtime, "Real-time");
                });
            }
            name => {
                ui.horizontal_wrapped(|ui| {
                    if !matches!(name, AGY | OPENCODE) {
                        ui.label("Model");
                        ui.add(egui::TextEdit::singleline(&mut self.config.model).desired_width(175.));
                    }
                    if matches!(name, OPENAI | ANTHROPIC | GEMINI) {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.config.key)
                                .password(true)
                                .desired_width(175.)
                                .hint_text("API key · RAM only"),
                        );
                    }
                    if name == OLLAMA {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.config.base_url)
                                .desired_width(230.)
                                .hint_text("http://127.0.0.1:11434/v1/chat/completions"),
                        );
                    }
                    if ui.add_enabled(!self.busy(), egui::Button::new("Test connection")).clicked() {
                        self.start_goal(
                            "Reply with {\"steps\":[{\"tool\":\"done\",\"args\":{\"summary\":\"Connected\"}}]}",
                            target,
                            settings,
                            overlay,
                            true,
                            true,
                        );
                        self.testing = true;
                    }
                });
            }
        }
    }

    pub fn ui_active_panel(
        &mut self,
        ui: &mut egui::Ui,
        target: &Target,
        input: &str,
        settings: &Settings,
        overlay: &mut OverlayState,
    ) {
        // Drag-and-drop file & clipboard screenshot attachments (preserved from Bungie Jump 0.5!)
        if !self.busy() && !matches!(self.config.name, LOCAL | DIVE) {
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
                ui.group(|ui| {
                    ui.strong("Review attached file before sending");
                    panel(ui, text);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!input.trim().is_empty(), egui::Button::new("Send file with goal")).clicked() {
                            send_doc = true;
                        }
                        if ui.button("Remove file").clicked() {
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
                    ui.add(egui::Image::new(&a.preview).max_height(140.0));
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!input.trim().is_empty(), egui::Button::new("Send image with goal")).clicked() {
                            send_img = true;
                        }
                        if ui.button("Remove image").clicked() {
                            remove_img = true;
                        }
                    });
                } else if ui.small_button("Attach clipboard screenshot (Win+Shift+S)").clicked() {
                    match crate::attachment::Attachment::from_clipboard(ui.ctx()) {
                        Ok(a) => self.attachment = Some(a),
                        Err(e) => self.output = format!("{e:#}"),
                    }
                }
                if send_img {
                    self.outgoing_image = self.attachment.take().map(|a| a.url);
                    self.submit_live_utterance(input, target, settings, overlay, true);
                } else if remove_img {
                    self.attachment = None;
                }
            }
        }

        if self.busy() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.colored_label(
                    self.activity.color(),
                    format!("{} · {}", self.activity.label(), self.action_caption),
                );
                if self.runner.is_none() && ui.small_button(if self.paused { "Resume" } else { "Pause" }).clicked() {
                    self.paused = !self.paused;
                }
                if ui.small_button("Stop (Esc)").clicked() {
                    self.stop(overlay);
                }
            });
            if !self.thinking_text.is_empty() {
                ui.small(format!("Thought: {}", self.thinking_text));
            }
        }

        let paused = self.agenda.paused_goals();
        if !paused.is_empty() {
            ui.small(format!("Paused task stack ({}): {}", paused.len(), paused.join(" -> ")));
        }

        // Un-bypassable Human Confirmation / Review Prompt
        if let Some((pending, original)) = &self.pending {
            let mut allow = true;
            let mut approve_clicked = false;
            let mut deny_clicked = false;
            ui.group(|ui| {
                let btn = match pending {
                    PendingApproval::Delegate => {
                        ui.colored_label(egui::Color32::YELLOW, "Confirm handing off this goal to installed BUADive:");
                        "Run in BUADive"
                    }
                    PendingApproval::Inspect => {
                        ui.label(format!("Inspect visible controls from {}?", original.title));
                        "Preview controls"
                    }
                    PendingApproval::SharePreview(text) => {
                        ui.label("Review before sharing with model:");
                        panel(ui, text);
                        "Share this text"
                    }
                    PendingApproval::Ask(q) => {
                        ui.strong(q);
                        ui.text_edit_singleline(&mut self.reply);
                        allow = !self.reply.trim().is_empty();
                        "Send reply"
                    }
                    PendingApproval::Note(body) => {
                        ui.label(format!("Save Markdown note in {}?", notes().display()));
                        panel(ui, body);
                        "Save note"
                    }
                    PendingApproval::ConsentStep { label, step, .. } => {
                        ui.colored_label(
                            egui::Color32::from_rgb(251, 191, 36),
                            format!("⚠ Consequential Action Confirmation: {label}"),
                        );
                        ui.small(format!("Tool: {} | Args: {}", step.tool, step.args));
                        "Allow Once"
                    }
                    PendingApproval::ReviewStep { step, .. } => {
                        ui.strong(format!("Approve step: {} {}", step.tool, step.args));
                        "Run this step"
                    }
                };
                ui.horizontal(|ui| {
                    if ui.add_enabled(allow, egui::Button::new(btn)).clicked() {
                        approve_clicked = true;
                    }
                    if ui.button("Deny / Cancel").clicked() {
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

        if !self.output.is_empty() {
            ui.group(|ui| {
                panel(ui, &self.output);
                ui.horizontal(|ui| {
                    if ui.small_button("Copy reply").clicked() {
                        ui.ctx().copy_text(self.output.clone());
                    }
                    if ui.small_button("Save as note").clicked() {
                        if let Ok(p) = save_note(&notes(), &self.output) {
                            self.log_trace("note", format!("Saved {p}"));
                        }
                    }
                    if ui.small_button("Hide").clicked() {
                        self.output.clear();
                    }
                });
            });
        }
    }
}

fn panel(ui: &mut egui::Ui, text: &str) {
    egui::ScrollArea::vertical()
        .id_salt(ui.next_auto_id())
        .max_height(180.)
        .show(ui, |ui| {
            ui.add(egui::Label::new(text).wrap().selectable(true));
        });
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn stale_cancel_fence_rejects_late_decisions() {
        let mut t = Task::default();
        let (c, g) = t.fence.snapshot();
        t.run_cancel_epoch = c;
        t.run_intent_gen = g;
        t.fence.bump_cancel();
        assert!(!t.fence.is_valid(t.run_cancel_epoch, t.run_intent_gen));
    }
}
