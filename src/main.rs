mod agenda;
mod attachment;
mod audio;
mod cohere;
mod controls;
mod desktop;
mod files;
mod gate;
mod mcp;
mod overlay;
mod planner;
mod provider;
mod speech;
mod steer;
mod task;
mod vision;

use eframe::egui::{self, Color32, RichText};
use overlay::{Activity, OverlayState};
use speech::{Event, Settings};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
        Arc,
    },
    time::Duration,
};
use task::AppSideCommand;

const MINT: Color32 = Color32::from_rgb(85, 222, 185);
const CYAN: Color32 = Color32::from_rgb(56, 189, 248);
const MUTED: Color32 = Color32::from_rgb(152, 165, 188);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Timeline,
    Providers,
    Controls,
    Inspector,
}

struct Mic {
    stop: Arc<AtomicBool>,
    rx: Receiver<Event>,
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

struct Studio {
    smoke_ui: bool,
    tab: Tab,
    cfg: Settings,
    excluded_buf: String,
    devices: Vec<String>,
    mic: Option<Mic>,
    level: f32,
    speaking: bool,
    clipped: bool,
    input: String,
    notch_draft: String,
    partial: String,
    engine: String,
    status: String,
    recent: Vec<String>,
    target: desktop::Target,
    tutor: bool,
    key_down: bool,
    task: task::Task,
    overlay: OverlayState,
    inspector_out: String,
}

impl Studio {
    fn new(ctx: &egui::Context) -> Self {
        ctx.set_visuals(egui::Visuals::dark());
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(9.0, 8.0);
            style.spacing.button_padding = egui::vec2(11.0, 6.0);
            style.visuals.selection.bg_fill = Color32::from_rgb(20, 78, 108);
            style.visuals.panel_fill = Color32::from_rgb(9, 11, 16);
            style.visuals.extreme_bg_color = Color32::from_rgb(5, 7, 11);
        });
        let cfg = Settings::load();
        let excluded_buf = cfg.excluded_apps.join("\n");
        Self {
            smoke_ui: std::env::args().nth(1).as_deref() == Some("--ui-check"),
            tab: Tab::Timeline,
            cfg,
            excluded_buf,
            devices: audio::microphones(),
            mic: None,
            level: 0.0,
            speaking: false,
            clipped: false,
            input: String::new(),
            notch_draft: String::new(),
            partial: String::new(),
            status: "Ready · Press Alt+Shift+Space to talk while Bungie Jump works.".into(),
            engine: String::new(),
            recent: vec![],
            target: Default::default(),
            tutor: false,
            key_down: false,
            task: Default::default(),
            overlay: OverlayState::default(),
            inspector_out: "Click \"Dump Live UIA DOM\" to inspect structured controls.".into(),
        }
    }

    fn stop_mic(&mut self) {
        self.mic.take();
        self.engine.clear();
        self.partial.clear();
        self.level = 0.0;
        self.speaking = false;
        self.clipped = false;
    }

    fn toggle_mic(&mut self) {
        if let Some(mic) = &self.mic {
            mic.stop.store(true, Ordering::Release);
            self.status = "Microphone stopping…".into();
            return;
        }
        self.status = "Loading local voice engine (Cohere / Moonshine + Silero VAD)…".into();
        let (tx, rx) = mpsc::channel();
        let cfg = self.cfg.clone();
        let stop = Arc::new(AtomicBool::new(false));
        self.mic = Some(Mic {
            stop: stop.clone(),
            rx,
        });
        std::thread::spawn(move || {
            if let Err(e) = speech::listen(cfg, stop, &tx) {
                let _ = tx.send(Event::Error(format!("{e:#}")));
            }
            let _ = tx.send(Event::Closed);
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let events: Vec<_> = self
            .mic
            .as_ref()
            .map(|m| m.rx.try_iter().collect())
            .unwrap_or_default();

        for event in events {
            match event {
                Event::Ready(desc) => {
                    self.engine = desc;
                    self.status = "Listening (3-word live steering active)".into();
                }
                Event::Meter(level, speech, clip) => {
                    self.level = level;
                    self.speaking = speech;
                    self.clipped = clip;
                }
                Event::Preview(text) => self.partial = text,
                Event::Steer(decision) => {
                    // Live 3-word mid-flight steering works EVEN WHILE A TASK IS RUNNING!
                    if !self.tutor {
                        self.task
                            .handle_steer(decision, &self.target, &self.cfg, &mut self.overlay);
                    }
                }
                Event::Final(text, ms) => {
                    self.partial.clear();
                    let corrected = self.cfg.correct(&text);
                    self.input = corrected.clone();
                    self.recent.insert(0, text);
                    self.recent.truncate(8);
                    self.status = format!("Decoded in {ms} ms");
                    if self.tutor {
                        if let Some(a) = desktop::parse(&corrected) {
                            self.status = format!("Guide: {}", a.describe());
                        }
                    }
                }
                Event::Error(e) => self.status = e,
                Event::Closed => self.stop_mic(),
            }
        }

        self.task.poll(&self.target, &self.cfg, &mut self.overlay);

        // Drain self-control commands ("hide notch", "show notch", "stop listening", "open bungie")
        let side_cmds: Vec<_> = self.task.side_commands.drain(..).collect();
        for cmd in side_cmds {
            match cmd {
                AppSideCommand::StopListening => self.stop_mic(),
                AppSideCommand::HideNotch => {
                    self.cfg.show_notch = false;
                    let _ = self.cfg.save();
                }
                AppSideCommand::ShowNotch => {
                    self.cfg.show_notch = true;
                    let _ = self.cfg.save();
                }
                AppSideCommand::OpenWindow => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
            }
        }
    }

    fn run_command(&mut self, text: String, force_engine: bool) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.tutor {
            if let Some(a) = desktop::parse(trimmed) {
                self.status = format!("Tutor guide: {}", a.describe());
                return;
            }
        }
        self.task.submit_live_utterance(
            trimmed,
            &self.target,
            &self.cfg,
            &mut self.overlay,
            force_engine,
        );
    }
}

impl eframe::App for Studio {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(33));
        if self.smoke_ui {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.target.observe();

        // Global Alt+Shift+Space toggles mic anytime (even while a task runs!)
        let hot = desktop::talk_key();
        if hot && !self.key_down {
            self.toggle_mic();
        }
        self.key_down = hot;

        // Global Esc emergency stop
        if desktop::pressed(27) && (self.mic.is_some() || self.task.busy() || self.overlay.has_visuals()) {
            self.stop_mic();
            self.task.agenda.clear_all();
            self.task.stop(&mut self.overlay);
            self.status = "Emergency Stop (Esc) — inputs released.".into();
        }

        self.poll(ctx);

        // 1. Render Click-Through Full-Screen Overlay (Animated Cursor + Set-of-Mark + Highlights)
        if !self.smoke_ui {
            overlay::render_desktop_overlay(ctx, &mut self.overlay, self.cfg.show_overlay);
        }

        // 2. Render Floating Dynamic Notch
        if !self.smoke_ui {
            let notch_activity = if self.task.activity != Activity::Idle {
                self.task.activity
            } else if self.mic.is_some() {
                Activity::Listening
            } else {
                Activity::Idle
            };
            let notch_cmd = overlay::render_dynamic_notch(
                ctx,
                self.cfg.show_notch,
                self.cfg.notch_bottom,
                notch_activity,
                self.mic.is_some(),
                self.level,
                &self.partial,
                &self.task.action_caption,
                &self.task.output,
                self.task.agenda.paused.len(),
                &mut self.notch_draft,
            );
            if notch_cmd.toggle_mic {
                self.toggle_mic();
            }
            if notch_cmd.stop {
                self.task.agenda.clear_all();
                self.task.stop(&mut self.overlay);
                self.status = "Stopped from Notch.".into();
            }
            if let Some(txt) = notch_cmd.submit_text {
                self.input = txt.clone();
                self.run_command(txt, false);
            }
            if notch_cmd.dismiss_reply {
                self.task.output.clear();
            }
            if notch_cmd.focus_studio {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }

        // 3. Companion Observability & Control Studio
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Bungie Jump").size(20.0).strong());
                ui.label(RichText::new("v1.0 · BUA DIVE CLASS").small().color(CYAN));
                ui.separator();
                for (t, label) in [
                    (Tab::Timeline, "Timeline"),
                    (Tab::Providers, "Providers"),
                    (Tab::Controls, "Voice & Safety"),
                    (Tab::Inspector, "Inspector"),
                ] {
                    if ui.selectable_label(self.tab == t, label).clicked() {
                        self.tab = t;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mic_lbl = if self.mic.is_some() { "Mute Mic" } else { "🎙 Talk" };
                    let fill = if self.mic.is_some() { CYAN } else { MINT };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(mic_lbl).strong().color(Color32::BLACK))
                                .fill(fill),
                        )
                        .clicked()
                    {
                        self.toggle_mic();
                    }
                    if self.task.busy() && ui.button("■ Stop").clicked() {
                        self.task.agenda.clear_all();
                        self.task.stop(&mut self.overlay);
                    }
                });
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                Tab::Timeline => self.ui_timeline(ui),
                Tab::Providers => self.ui_providers(ui),
                Tab::Controls => self.ui_controls(ui),
                Tab::Inspector => self.ui_inspector(ui),
            });
        });
    }
}

impl Studio {
    fn ui_timeline(&mut self, ui: &mut egui::Ui) {
        // Command & Live-Steering Bar
        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("GOAL / LIVE STEER").small().color(MUTED));
                ui.label(
                    RichText::new(format!(
                        "Target: {}",
                        if self.target.title.is_empty() {
                            "(switch to target window)"
                        } else {
                            &self.target.title
                        }
                    ))
                    .small()
                    .color(MINT),
                );
            });
            if !self.partial.is_empty() {
                ui.colored_label(CYAN, format!("Live speech: “{}”", self.partial));
            }
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.input)
                    .desired_width(f32::INFINITY)
                    .hint_text("Speak while it works, or type: \"Open YouTube and search Rust\", \"Show numbers\", \"Scratch that\"…"),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let cmd = self.input.clone();
                self.run_command(cmd, false);
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!self.input.trim().is_empty(), egui::Button::new("Run / Steer"))
                    .clicked()
                {
                    let cmd = self.input.clone();
                    self.run_command(cmd, false);
                }
                if ui
                    .add_enabled(!self.input.trim().is_empty(), egui::Button::new("Force AI Engine"))
                    .clicked()
                {
                    let cmd = self.input.clone();
                    self.run_command(cmd, true);
                }
                if ui.checkbox(&mut self.cfg.autopilot, "Autopilot (skip safe approvals)").changed() {
                    let _ = self.cfg.save();
                }
                ui.checkbox(&mut self.tutor, "Tutor only");
                if ui.button("Clear").clicked() {
                    self.input.clear();
                    self.task.clear(&mut self.overlay);
                }
            });

            // Phrase correction helper
            if let Some(heard) = self.recent.first() {
                let key = Settings::phrase(heard);
                if self.input != *heard
                    && !self.input.trim().is_empty()
                    && self.cfg.aliases.get(&key) != Some(&self.input)
                {
                    if ui
                        .small_button("Remember heard phrase as edited command")
                        .clicked()
                    {
                        self.cfg.aliases.insert(key, self.input.clone());
                        let _ = self.cfg.save();
                    }
                }
            }
        });

        // Quick BUA Dive test chips
        ui.horizontal_wrapped(|ui| {
            for ex in [
                "Open Calculator",
                "Open Downloads",
                "Open YouTube",
                "Show numbers",
                "Clear annotations",
                "Scroll down",
                "Find files named resume",
            ] {
                if ui.small_button(ex).clicked() {
                    self.input = ex.into();
                    self.run_command(ex.into(), false);
                }
            }
        });

        // Active execution, consent prompts, attachments, and output
        self.task
            .ui_active_panel(ui, &self.target, &self.input, &self.cfg, &mut self.overlay);

        ui.small(&self.status);
        ui.separator();

        // Structured Millisecond Observability Timeline (BUA Dive Companion parity!)
        ui.horizontal(|ui| {
            ui.strong("Observability Timeline");
            if let Some(latest) = self.task.traces.first() {
                if ui.small_button("Copy Markdown").clicked() {
                    ui.ctx().copy_text(latest.to_markdown());
                    self.status = "Copied Markdown trace to clipboard.".into();
                }
                if ui.small_button("Copy JSON").clicked() {
                    ui.ctx().copy_text(latest.to_json());
                    self.status = "Copied JSON trace to clipboard.".into();
                }
            }
        });

        if self.task.traces.is_empty() {
            ui.label(
                RichText::new("No runs recorded yet. Press Alt+Shift+Space to talk, or click a quick command above.")
                    .color(MUTED),
            );
        } else {
            for run in &self.task.traces {
                ui.group(|ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let col = if !run.finished {
                            CYAN
                        } else if run.success {
                            MINT
                        } else {
                            Color32::from_rgb(248, 113, 113)
                        };
                        ui.colored_label(
                            col,
                            if !run.finished {
                                "● RUNNING"
                            } else if run.success {
                                "● DONE"
                            } else {
                                "● STOPPED"
                            },
                        );
                        ui.strong(&run.goal);
                        ui.label(
                            RichText::new(format!("{} · {} ms", run.provider, run.total_ms))
                                .small()
                                .color(MUTED),
                        );
                    });
                    for e in &run.events {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("+{:>4}ms", e.offset_ms))
                                    .monospace()
                                    .small()
                                    .color(MUTED),
                            );
                            ui.label(
                                RichText::new(format!("{:<16}", e.kind))
                                    .monospace()
                                    .small()
                                    .color(CYAN),
                            );
                            ui.label(&e.detail);
                        });
                    }
                });
            }
        }
    }

    fn ui_providers(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            ui.strong("Bring Your Own Subscription (BYOS) & API Keys (BYOK)");
            ui.label(
                RichText::new("Antigravity & OpenCode keep persistent warm ACP sessions (0 ms cold start after turn 1) with automatic 10-turn rollover. API keys stay strictly in RAM.")
                    .small()
                    .color(MUTED),
            );
            self.task
                .ui_provider_settings(ui, &self.target, &self.cfg, &mut self.overlay);
        });

        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            ui.strong("Detected Local CLIs on this PC");
            for (label, exe) in [
                ("Antigravity CLI (agy.exe)", "agy.exe"),
                ("Claude Code CLI (claude.exe)", "claude.exe"),
                ("Codex CLI (codex)", "codex"),
                ("OpenCode CLI (opencode)", "opencode"),
            ] {
                let ok = provider::cli_installed(exe);
                ui.horizontal(|ui| {
                    ui.colored_label(if ok { MINT } else { MUTED }, if ok { "[READY]" } else { "[  -  ]" });
                    ui.label(label);
                });
            }
            let dive_ok = provider::dive_path().is_file();
            ui.horizontal(|ui| {
                ui.colored_label(if dive_ok { MINT } else { MUTED }, if dive_ok { "[READY]" } else { "[  -  ]" });
                ui.label("Installed BUADive desktop runner (buadive.exe)");
            });
        });

        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            ui.strong("Built-In MCP Server");
            ui.small("Connect Antigravity, Claude Code, Codex, or Cursor to Bungie Jump's native Windows UIA & ExecutionGate:");
            ui.code("release\\bungie-jump.exe --mcp");
        });
    }

    fn ui_controls(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            ui.strong("BUA Dive Real-Time Controls & Overlays");
            let mut changed = false;
            changed |= ui
                .checkbox(&mut self.cfg.autopilot, "Autopilot mode (auto-run safe steps; still confirm Send/Delete/Pay/Shells)")
                .changed();
            changed |= ui
                .checkbox(&mut self.cfg.three_word_steering, "3-word mid-flight voice steering (act while speaking)")
                .changed();
            changed |= ui
                .checkbox(&mut self.cfg.hands_free, "Hands-free voice execution")
                .changed();
            changed |= ui
                .checkbox(&mut self.cfg.show_notch, "Show floating Dynamic Notch overlay")
                .changed();
            changed |= ui
                .checkbox(&mut self.cfg.notch_bottom, "Dock Dynamic Notch at bottom of screen")
                .changed();
            changed |= ui
                .checkbox(&mut self.cfg.show_overlay, "Show click-through Agent Cursor, Highlights & Set-of-Mark badges")
                .changed();
            changed |= ui
                .checkbox(&mut self.cfg.thought_preglide, "Speculative cursor Pre-Glide while model thinks")
                .changed();
            changed |= ui
                .checkbox(&mut self.cfg.set_of_mark, "Stamp Set-of-Mark (#1..#48) badges onto model screenshots")
                .changed();
            changed |= ui
                .checkbox(&mut self.cfg.confirm_consequential, "Un-bypassable confirmation for consequential actions")
                .changed();
            if changed {
                let _ = self.cfg.save();
            }
        });

        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            ui.strong("Local Voice Engine & Microphone");
            let eng = if self.engine.is_empty() {
                if self.cfg.cohere {
                    "Cohere Transcribe 2 Nano + Silero VAD"
                } else {
                    "Moonshine Base English + Silero VAD"
                }
            } else {
                &self.engine
            };
            ui.label(RichText::new(eng).color(MUTED));
            let db = 20.0 * self.level.max(0.0001).log10();
            ui.add(
                egui::ProgressBar::new(((db + 60.0) / 60.0).clamp(0.0, 1.0))
                    .fill(if self.clipped { Color32::LIGHT_RED } else { MINT })
                    .text(if self.clipped {
                        "Clipping — lower gain".into()
                    } else {
                        format!("{db:.0} dBFS")
                    }),
            );
            ui.add_enabled_ui(self.mic.is_none(), |ui| {
                ui.horizontal(|ui| {
                    let cur = &self.cfg.microphone;
                    egui::ComboBox::from_id_salt("mic_combo")
                        .width(300.0)
                        .selected_text(if cur.is_empty() { "Windows default" } else { cur.as_str() })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.cfg.microphone, String::new(), "Windows default");
                            for d in &self.devices {
                                ui.selectable_value(&mut self.cfg.microphone, d.clone(), d.as_str());
                            }
                        });
                    if ui.button("Refresh").clicked() {
                        self.devices = audio::microphones();
                    }
                });
                if cohere::installed() {
                    ui.horizontal(|ui| {
                        ui.label("Speech model:");
                        let a = ui.selectable_value(&mut self.cfg.cohere, true, "Cohere Nano").changed();
                        let b = ui.selectable_value(&mut self.cfg.cohere, false, "Moonshine Base").changed();
                        if a || b {
                            let _ = self.cfg.save();
                        }
                    });
                }
                ui.add(egui::Slider::new(&mut self.cfg.threshold, 0.20..=0.85).text("VAD threshold"));
                ui.add(egui::Slider::new(&mut self.cfg.silence, 0.3..=1.6).text("End pause (s)"));
                ui.add(egui::Slider::new(&mut self.cfg.gain, 0.5..=4.0).text("Input gain"));
                if ui.button("Save voice tuning").clicked() {
                    let _ = self.cfg.save();
                    self.status = "Saved voice settings.".into();
                }
            });
            if !self.cfg.aliases.is_empty() {
                ui.collapsing("Saved phrase corrections", |ui| {
                    for (k, v) in self.cfg.aliases.clone() {
                        ui.horizontal(|ui| {
                            if ui.small_button("Forget").clicked() {
                                self.cfg.aliases.remove(&k);
                                let _ = self.cfg.save();
                            }
                            ui.label(format!("{k} -> {v}"));
                        });
                    }
                });
            }
        });

        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            ui.strong("Privacy Excluded Apps (never observed or acted upon)");
            ui.add(egui::TextEdit::multiline(&mut self.excluded_buf).desired_rows(4).desired_width(f32::INFINITY));
            if ui.button("Save excluded apps").clicked() {
                self.cfg.excluded_apps = self
                    .excluded_buf
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                let _ = self.cfg.save();
                self.status = "Saved privacy excluded apps.".into();
            }
        });
    }

    fn ui_inspector(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Dump Live UIA DOM").clicked() {
                let hwnd = (self.target.id != 0).then_some(self.target.id);
                match controls::UiaEngine::global().snapshot(hwnd, 75) {
                    Ok(snap) => {
                        let prompt = snap.to_compact_prompt(75);
                        let est_tok = prompt.len() / 4;
                        self.inspector_out = format!(
                            "Captured in {} ms · {} controls · {} tabs · ~{} tokens\n\n{prompt}",
                            snap.elapsed_ms,
                            snap.nodes.len(),
                            snap.tabs.len(),
                            est_tok
                        );
                    }
                    Err(e) => self.inspector_out = format!("Snapshot error: {e:#}"),
                }
            }
            if ui.button("Show Set-of-Mark #1..#48").clicked() {
                let hwnd = (self.target.id != 0).then_some(self.target.id);
                if let Ok(snap) = controls::UiaEngine::global().snapshot(hwnd, 75) {
                    let cands = snap.som_candidates();
                    self.inspector_out = format!("Displayed {} live Set-of-Mark badges on screen.", cands.len());
                    self.overlay.set_numbers(cands);
                }
            }
            if ui.button("Probe 48-Tile Vision Diff").clicked() {
                let hwnd = (self.target.id != 0).then_some(self.target.id);
                match vision::capture_cv_frame(hwnd) {
                    Ok(f1) => {
                        std::thread::sleep(Duration::from_millis(200));
                        if let Ok(f2) = vision::capture_cv_frame(hwnd) {
                            let d = f1.diff(&f2);
                            self.inspector_out = format!(
                                "48-Tile CV Probe (200ms window):\n{}\nchanged_tiles={}/48, global_mad={:.2}, edge_mad={:.2}, settled={}",
                                d.summary_tag(),
                                d.changed_tiles,
                                d.global_mad,
                                d.edge_mad,
                                d.is_settled()
                            );
                        }
                    }
                    Err(e) => self.inspector_out = format!("CV probe failed: {e:#}"),
                }
            }
            if ui.button("Clear Overlay").clicked() {
                self.overlay.clear();
            }
        });
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(&self.inspector_out).monospace().small())
                    .wrap()
                    .selectable(true),
            );
        });
        ui.separator();
        ui.collapsing(format!("Installed Start Menu Apps ({} indexed)", controls::catalog().len()), |ui| {
            egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                for name in controls::catalog().keys() {
                    if ui.link(name.as_str()).clicked() {
                        self.input = format!("Open {name}");
                        self.tab = Tab::Timeline;
                    }
                }
            });
        });
    }
}

fn main() -> eframe::Result {
    desktop::enable_dpi_awareness();
    let args: Vec<_> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--mcp") => {
            if let Err(e) = mcp::run_stdio_server() {
                eprintln!("MCP server error: {e:#}");
                std::process::exit(1);
            }
            return Ok(());
        }
        Some("--uia-dump") => {
            match controls::UiaEngine::global().snapshot(None, 75) {
                Ok(snap) => {
                    let text = snap.to_compact_prompt(75);
                    println!(
                        "Captured in {} ms · {} controls · {} tabs · ~{} tokens\n\n{text}",
                        snap.elapsed_ms,
                        snap.nodes.len(),
                        snap.tabs.len(),
                        text.len() / 4
                    );
                }
                Err(e) => {
                    eprintln!("UIA dump failed: {e:#}");
                    std::process::exit(1);
                }
            }
            return Ok(());
        }
        Some("--providers") => {
            println!("Bungie Jump — Discovered Local BYOS CLIs:");
            for (name, exe) in [
                ("agy", "agy.exe"),
                ("claude", "claude.exe"),
                ("codex", "codex"),
                ("opencode", "opencode"),
            ] {
                println!(
                    "  {}  {name}",
                    if provider::cli_installed(exe) { "[READY]" } else { "[  -  ]" }
                );
            }
            println!(
                "  {}  buadive.exe ({})",
                if provider::dive_path().is_file() { "[READY]" } else { "[  -  ]" },
                provider::dive_path().display()
            );
            return Ok(());
        }
        Some("--test-voice") => {
            if let Err(e) = speech::smoke(
                args.get(2)
                    .filter(|s| !s.starts_with("--"))
                    .map(String::as_str),
                !args.iter().any(|s| s == "--moonshine"),
            ) {
                eprintln!("Voice check failed: {e:#}");
                std::process::exit(1);
            }
            return Ok(());
        }
        Some("--check-command") => {
            println!("{} indexed apps", controls::catalog().len());
            for text in &args[2..] {
                if let Some(action) = desktop::parse(text) {
                    println!(
                        "{}  [{}]  {}",
                        text,
                        if action.automatic() { "hands-free" } else { "review" },
                        action.describe()
                    );
                } else if let Some(fast) = desktop::route_local_fast(text, true, None) {
                    println!("{}  [tier0]  {} {}", text, fast.tool, fast.args);
                } else {
                    println!("{text} [planner]");
                }
            }
            return Ok(());
        }
        _ => {}
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([840., 760.])
            .with_min_inner_size([560., 460.]),
        ..Default::default()
    };
    eframe::run_native(
        "Bungie Jump",
        options,
        Box::new(|cc| Ok(Box::new(Studio::new(&cc.egui_ctx)))),
    )
}

#[cfg(test)]
mod flow {
    use super::*;

    fn studio() -> (Studio, mpsc::Sender<Event>) {
        let mut app = Studio::new(&egui::Context::default());
        app.cfg = Settings::default();
        app.cfg.autopilot = false;
        let (tx, rx) = mpsc::channel();
        app.mic = Some(Mic {
            stop: Arc::new(AtomicBool::new(false)),
            rx,
        });
        (app, tx)
    }

    #[test]
    fn voice_stop_cancels_and_corrections_remain_exact() {
        let (mut app, tx) = studio();
        app.cfg
            .aliases
            .insert("open writer".into(), "Open Rider".into());
        assert_eq!(app.cfg.correct("Open writer now"), "Open writer now");
        assert_eq!(app.cfg.correct("Open writer."), "Open Rider");
        tx.send(Event::Steer(steer::SteerDecision::Stop {
            raw: "stop".into(),
            revision: 1,
        }))
        .unwrap();
        app.poll(&egui::Context::default());
        assert!(!app.task.busy());
    }
}
