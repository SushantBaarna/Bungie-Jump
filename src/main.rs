mod agenda;
mod attachment;
mod audio;
mod cli;
mod cohere;
mod controls;
mod correction;
mod desktop;
mod files;
mod gate;
mod markers;
mod mcp;
mod overlay;
mod packs;
mod planner;
mod pointer;
mod provider;
mod speech;
mod steer;
mod stream;
mod task;
mod theme;
mod vision;
mod wait;

use eframe::egui::{self, Color32, Margin, RichText, Sense, Stroke, Vec2};
use overlay::{Activity, OverlayState};
use speech::{Event, Settings};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
        Arc,
    },
    time::Duration,
};
use task::AppSideCommand;
use theme::Icon;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Timeline,
    Providers,
    Controls,
    Inspector,
}

impl Tab {
    fn title(self) -> &'static str {
        match self {
            Self::Timeline => "Assistant",
            Self::Providers => "Models & Providers",
            Self::Controls => "Voice & Safety",
            Self::Inspector => "Diagnostics",
        }
    }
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
    settings_page: usize,
    more_examples: bool,
    cfg: Settings,
    packs: packs::Manager,
    excluded_buf: String,
    excluded_dirty: bool,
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
    alternative: Option<String>,
    recent: Vec<String>,
    target: desktop::Target,
    tutor: bool,
    key_down: bool,
    task: task::Task,
    overlay: OverlayState,
    inspector_out: String,
    expanded_runs: HashSet<u64>,
    app_filter: String,
    auth_cache: Vec<(&'static str, provider::AuthState)>,
}

fn scan_local_providers() -> Vec<(&'static str, provider::AuthState)> {
    [
        provider::AGY,
        provider::CLAUDE,
        provider::CODEX,
        provider::OPENCODE,
    ]
    .into_iter()
    .map(|p| (p, provider::discover_auth(p, false)))
    .collect()
}

impl Studio {
    fn new(ctx: &egui::Context) -> Self {
        theme::apply(ctx);
        let cfg = Settings::load();
        let excluded_buf = cfg.excluded_apps.join("\n");
        let tab = match std::env::args()
            .find_map(|a| a.strip_prefix("--tab=").map(|s| s.to_ascii_lowercase()))
            .as_deref()
        {
            Some("models" | "providers") => Tab::Providers,
            Some("voice" | "controls" | "safety") => Tab::Controls,
            Some("diagnostics" | "inspector") => Tab::Inspector,
            _ => Tab::Timeline,
        };
        Self {
            smoke_ui: std::env::args().nth(1).as_deref() == Some("--ui-check"),
            tab,
            settings_page:0,
            more_examples:false,
            cfg,
            packs: Default::default(),
            excluded_buf,
            excluded_dirty: false,
            devices: audio::microphones(),
            mic: None,
            level: 0.0,
            speaking: false,
            clipped: false,
            input: String::new(),
            notch_draft: String::new(),
            partial: String::new(),
            status: "Ready".into(),
            engine: String::new(),
            alternative: None,
            recent: vec![],
            target: Default::default(),
            tutor: false,
            key_down: false,
            task: Default::default(),
            overlay: OverlayState::default(),
            inspector_out:
                "Run an inspection action above to capture the active window UIA tree or test vision diffs."
                    .into(),
            expanded_runs: HashSet::new(),
            app_filter: String::new(),
            auth_cache: scan_local_providers(),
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
            self.status = "Stopping microphone…".into();
            return;
        }
        self.status = "Starting local voice engine…".into();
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
                    self.status = if self.cfg.accuracy {
                        "Listening · Checking complete phrases."
                    } else {
                        "Listening · Live mid-flight steering active."
                    }
                    .into();
                }
                Event::Meter(level, speech, clip) => {
                    self.level = level;
                    self.speaking = speech;
                    self.clipped = clip;
                }
                Event::Preview(text) => self.partial = text,
                Event::Steer(decision) => {
                    if matches!(decision, steer::SteerDecision::Stop { .. })
                        || (!self.tutor && !self.cfg.accuracy)
                    {
                        self.task.handle_steer(
                            decision,
                            &self.target,
                            &self.cfg,
                            &mut self.overlay,
                        );
                    }
                }
                Event::Final(text, alt, ms, dispatch) => {
                    self.partial.clear();
                    let context = correction::Context::collect(&self.cfg, &self.target, &text);
                    let (corrected, fuzzy) = context.correct(&self.cfg, &text);
                    let stop =
                        |s: &str| steer::classify_speech_signal(s) == steer::SteerSignal::Stop;
                    let should_stop =
                        stop(&text) || stop(&corrected) || alt.as_deref().is_some_and(stop);
                    let alt_corrected = alt.as_deref().map(|a| context.correct(&self.cfg, a));
                    let supported = alt_corrected
                        .as_ref()
                        .is_some_and(|(other, guess)| !*guess && speech::agree(&corrected, other));
                    self.alternative = alt_corrected.map(|(a, _)| a).filter(|a| {
                        !self.cfg.aliases.contains_key(&Settings::phrase(&text))
                            && !speech::agree(&corrected, a)
                    });
                    if fuzzy && !supported && self.alternative.is_none() {
                        self.alternative = Some(text.clone());
                    }
                    self.input = corrected.clone();
                    self.recent.insert(0, text);
                    self.recent.truncate(8);
                    self.status = format!("Recognized in {ms} ms");
                    if should_stop && self.cfg.accuracy {
                        self.task.agenda.clear_all();
                        self.task.stop(&mut self.overlay);
                        self.status = "Stopped by voice.".into();
                        self.alternative = None;
                    } else if self.alternative.is_some() {
                        self.tab = Tab::Timeline;
                        self.status = "Review the suggested transcript before running.".into();
                    } else if self.tutor {
                        if let Some(a) = desktop::parse(&corrected) {
                            self.status = format!("Guide: {}", a.describe());
                        }
                    } else if dispatch
                        && self.cfg.hands_free
                        && self
                            .mic
                            .as_ref()
                            .is_some_and(|m| !m.stop.load(Ordering::Acquire))
                    {
                        let dec = steer::IncrementalWordSteerer::new(3).finalize(&corrected);
                        self.task
                            .handle_steer(dec, &self.target, &self.cfg, &mut self.overlay);
                    }
                }
                Event::Error(e) => self.status = e,
                Event::Closed => self.stop_mic(),
            }
        }

        self.task.poll(&self.target, &self.cfg, &mut self.overlay);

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
        self.alternative = None;
        if self.tutor {
            if let Some(a) = desktop::parse(trimmed) {
                self.status = format!("Guide: {}", a.describe());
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

    fn current_activity(&self) -> Activity {
        if self.task.activity != Activity::Idle {
            self.task.activity
        } else if self.mic.is_some() {
            Activity::Listening
        } else {
            Activity::Idle
        }
    }
}

fn short_provider_name(name: &str) -> &str {
    match name {
        provider::AGY => "Antigravity",
        provider::CLAUDE => "Claude Code",
        provider::CODEX => "Codex",
        provider::OPENCODE => "OpenCode",
        provider::OPENAI => "OpenAI",
        provider::ANTHROPIC => "Anthropic",
        provider::GEMINI => "Gemini",
        provider::OLLAMA => "Ollama",
        provider::LOCAL => "Offline",
        other => other,
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

impl eframe::App for Studio {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(33));
        if self.smoke_ui && std::env::args().any(|arg| arg == "--check-pill") {
            let frame = ctx.cumulative_pass_nr();
            let stage = frame / 5;
            let partial = if matches!(stage, 1 | 3) {
                "Checking"
            } else {
                ""
            };
            let output = if matches!(stage, 2 | 3) { "Ready" } else { "" };
            overlay::render_dynamic_notch(
                ctx,
                true,
                false,
                Activity::Idle,
                false,
                0.,
                partial,
                "",
                output,
                0,
                &mut self.notch_draft,
            );
            if frame % 5 == 4 {
                overlay::verify_pill();
            }
            if frame >= 24 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
            return;
        }
        if self.smoke_ui {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if !self.smoke_ui {
            self.target.observe();
        }

        // Global Alt+Shift+Space toggles mic anytime (even while a task runs)
        let hot = desktop::talk_key();
        if hot && !self.key_down {
            self.toggle_mic();
        }
        self.key_down = hot;

        // Global Esc emergency stop
        if desktop::pressed(27)
            && (self.mic.is_some() || self.task.busy() || self.overlay.has_visuals())
        {
            self.stop_mic();
            self.task.agenda.clear_all();
            self.task.stop(&mut self.overlay);
            self.status = "Emergency stop (Esc) — all inputs released.".into();
        }

        self.poll(ctx);
        if self.cfg.secondary_cursor && self.task.busy() {
            if let Some(c) = &mut self.overlay.cursor {
                c.updated_at = std::time::Instant::now();
            }
        }

        // 1. Click-Through Desktop Visual Markers (Agent Cursor + Highlights + Set-of-Mark)
        if self.smoke_ui && std::env::args().any(|a| a == "--check-overlay") {
            self.overlay.preview_pointer();
            overlay::render_desktop_overlay(ctx, &mut self.overlay, true);
            markers::verify_preview();
            if let Some(c) = self.overlay.cursor.as_mut() {
                c.cur_x += 42.;
                c.cur_y += 12.;
            }
            markers::render(&self.overlay, true);
            markers::verify_preview();
            markers::render(&self.overlay, false);
        }
        if !self.smoke_ui {
            overlay::render_desktop_overlay(ctx, &mut self.overlay, self.cfg.show_overlay);
        }

        // 2. Floating Command Bar (Dynamic Notch)
        if !self.smoke_ui {
            let notch_activity = self.current_activity();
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
                self.status = "Stopped from floating bar.".into();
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

        // Keyboard navigation shortcuts (Ctrl+1..4 for views, Ctrl+K to focus command input)
        let mut focus_composer = false;
        ctx.input(|i| {
            if i.modifiers.ctrl {
                if i.key_pressed(egui::Key::Num1) {
                    self.tab = Tab::Timeline;
                } else if i.key_pressed(egui::Key::Num2) {
                    self.tab = Tab::Providers;
                } else if i.key_pressed(egui::Key::Num3) {
                    self.tab = Tab::Controls;
                } else if i.key_pressed(egui::Key::Num4) {
                    self.tab = Tab::Inspector;
                } else if i.key_pressed(egui::Key::K) {
                    self.tab = Tab::Timeline;
                    focus_composer = true;
                }
            }
        });
        if focus_composer {
            ctx.memory_mut(|m| m.request_focus(egui::Id::new("command_composer_input")));
        }

        // Keep transparent child viewports clear. Only paint the main window here.
        ctx.layer_painter(egui::LayerId::background()).rect_filled(
            ctx.screen_rect(),
            0,
            theme::BG_APP,
        );
        // 3. Left Navigation Sidebar
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(204.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG_SIDEBAR)
                    .inner_margin(Margin::symmetric(12, 14)),
            )
            .show(ctx, |ui| {
                self.ui_sidebar(ui);
            });

        // 4. Subtle Footer Status Bar
        egui::TopBottomPanel::bottom("footer")
            .show_separator_line(false)
            .exact_height(28.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, theme::BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(18, 0)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let act = self.current_activity();
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.2, act.color());
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width() - 152., 22.),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(theme::body(
                                    &self.status,
                                    11.5,
                                    theme::TEXT_SECONDARY,
                                ))
                                .truncate(),
                            )
                            .on_hover_text(&self.status);
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(theme::mono("Esc · Emergency stop", 11.0, theme::TEXT_MUTED));
                    });
                });
            });

        // 5. Slim Top Context Bar
        egui::TopBottomPanel::top("topbar")
            .show_separator_line(false)
            .exact_height(52.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG_APP)
                    .inner_margin(Margin::symmetric(24, 0)),
            )
            .show(ctx, |ui| {
                let r = ui.max_rect();
                ui.painter().hline(
                    r.x_range(),
                    r.bottom() - 1.,
                    Stroke::new(1_f32, theme::BORDER_SUBTLE),
                );
                self.ui_topbar(ui);
            });

        // 6. Main Scrollable Workspace
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG_APP)
                    .inner_margin(Margin::ZERO),
            )
            .show(ctx, |ui| {
                // Draw subtle right border for sidebar edge
                let panel_rect = ui.max_rect();
                ui.painter().line_segment(
                    [panel_rect.left_top(), panel_rect.left_bottom()],
                    Stroke::new(1.0_f32, theme::BORDER_SUBTLE),
                );

                egui::ScrollArea::vertical()
                    .id_salt(format!("page-{:?}", self.tab))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let avail_w = ui.available_width();
                        let max_w = if self.tab == Tab::Timeline {
                            608.0_f32
                        } else {
                            740.0
                        };
                        let side_pad = ((avail_w - max_w) * 0.5).max(24.0);
                        let mut content = ui
                            .available_rect_before_wrap()
                            .shrink2(egui::vec2(side_pad, 0.));
                        content.min.y += 20.;
                        ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| match self
                            .tab
                        {
                            Tab::Timeline => self.ui_timeline(ui),
                            Tab::Providers => self.ui_providers(ui),
                            Tab::Controls => self.ui_controls(ui),
                            Tab::Inspector => self.ui_inspector(ui),
                        });
                        ui.add_space(28.);
                    });
            });
    }
}

impl Studio {
    fn ui_sidebar(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 4.;
        ui.add_space(6.);
        ui.horizontal(|ui| {
            ui.add_space(6.);
            theme::paint_brand_icon(ui, 34.);
            ui.label(theme::semibold("Bungie Jump", 16., theme::TEXT_PRIMARY));
        });
        ui.add_space(25.);
        for (tab, icon, label, key) in [
            (Tab::Timeline, Icon::Command, "Assistant", "Ctrl+1"),
            (Tab::Providers, Icon::Models, "Models", "Ctrl+2"),
            (Tab::Controls, Icon::Sliders, "Voice & Safety", "Ctrl+3"),
            (Tab::Inspector, Icon::Terminal, "Diagnostics", "Ctrl+4"),
        ] {
            if theme::nav_item(ui, icon, label, self.tab == tab)
                .on_hover_text(key)
                .clicked()
            {
                self.tab = tab;
            }
        }
        if !self.recent.is_empty() && ui.available_height() > 260. {
            ui.add_space(18.);
            ui.label(theme::semibold("   Recent speech", 12., theme::TEXT_MUTED));
            for phrase in &self.recent {
                if ui.available_height() < 230. {
                    break;
                }
                if ui
                    .add(
                        egui::Button::new(theme::body(phrase, 13., theme::TEXT_SECONDARY))
                            .frame(false)
                            .truncate(),
                    )
                    .on_hover_text(phrase)
                    .clicked()
                {
                    self.input = phrase.clone();
                    self.tab = Tab::Timeline;
                    self.alternative = None;
                }
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(4.);
            if theme::nav_item(
                ui,
                if self.mic.is_some() {
                    Icon::MicOff
                } else {
                    Icon::Mic
                },
                if self.mic.is_some() {
                    "Stop listening"
                } else {
                    "Start listening"
                },
                self.mic.is_some(),
            )
            .on_hover_text("Alt+Shift+Space")
            .clicked()
            {
                self.toggle_mic();
            }
            if self.mic.is_some() {
                theme::waveform_bars(
                    ui,
                    Vec2::new(ui.available_width(), 21.),
                    self.level,
                    true,
                    theme::ACCENT,
                );
            }
            if self.task.busy() && theme::danger_button(ui, "Stop task    Esc").clicked() {
                self.task.agenda.clear_all();
                self.task.stop(&mut self.overlay);
            }
            theme::divider(ui);
            if theme::nav_item(
                ui,
                Icon::Sparkles,
                short_provider_name(self.task.config.name),
                false,
            )
            .on_hover_text("Choose an AI provider")
            .clicked()
            {
                self.tab = Tab::Providers;
            }
        });
    }
    fn ui_topbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            ui.label(theme::semibold(self.tab.title(), 17., theme::TEXT_PRIMARY));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let name = if self.target.title.is_empty() {
                    "No window selected"
                } else {
                    &self.target.title
                };
                ui.add(egui::Label::new(theme::body(name, 12.5, theme::TEXT_SECONDARY)).truncate())
                    .on_hover_text(name);
                let (r, _) = ui.allocate_exact_size(Vec2::splat(15.), Sense::hover());
                theme::paint_icon(ui.painter(), r, Icon::Window, theme::TEXT_MUTED);
            });
        });
    }

    fn ui_timeline(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 14.0;

        let idle = self.task.traces.is_empty()
            && !self.task.busy()
            && self.alternative.is_none()
            && self.task.output.is_empty();
        if idle {
            ui.add_space((ui.available_height() * 0.08 - 26.).clamp(0., 56.));
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 6.;
                let live = self.mic.is_some();
                if theme::voice_orb(ui, live, self.level).clicked() {
                    self.toggle_mic();
                }
                ui.label(theme::semibold(
                    if live {
                        "Listening…"
                    } else {
                        "How can I help?"
                    },
                    28.,
                    theme::TEXT_PRIMARY,
                ));
                ui.label(theme::body(
                    if live {
                        "Speak naturally. Press Esc to stop."
                    } else {
                        "Click the microphone or press Alt + Shift + Space to speak."
                    },
                    14.,
                    theme::TEXT_SECONDARY,
                ));
            });
            ui.add_space(10.);
        }

        let composer_border = if !self.partial.is_empty() || self.mic.is_some() {
            theme::ACCENT_BORDER
        } else {
            theme::BORDER_DEFAULT
        };
        egui::Frame::NONE
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1_f32, composer_border))
            .corner_radius(18)
            .shadow(egui::epaint::Shadow {
                offset: [0, 5],
                blur: 22,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(50, 40, 92, 24),
            })
            .inner_margin(Margin::symmetric(16, 14))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 10.0;

                // Live partial speech stream
                if !self.partial.is_empty() {
                    theme::card_styled(
                        ui,
                        theme::ACCENT_SOFT,
                        theme::ACCENT_BORDER,
                        Margin::symmetric(12, 8),
                        |ui| {
                            ui.horizontal(|ui| {
                                theme::waveform_bars(
                                    ui,
                                    Vec2::new(22.0, 13.0),
                                    self.level,
                                    true,
                                    theme::ACCENT,
                                );
                                ui.label(
                                    RichText::new(format!("“{}”", self.partial))
                                        .size(13.0)
                                        .italics()
                                        .color(theme::TEXT_PRIMARY),
                                );
                            });
                        },
                    );
                }

                // Accuracy mode speech disagreement callout
                if let Some(other) = self.alternative.clone() {
                    theme::card_styled(
                        ui,
                        theme::WARNING_SOFT,
                        theme::WARNING_BORDER,
                        Margin::symmetric(12, 10),
                        |ui| {
                            ui.spacing_mut().item_spacing.y = 8.0;
                            ui.horizontal(|ui| {
                                let (ir, _) =
                                    ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                                theme::paint_icon(ui.painter(), ir, Icon::Warning, theme::WARNING);
                                ui.label(theme::semibold(
                                    "Confirm spoken wording before running",
                                    13.0,
                                    theme::WARNING,
                                ));
                            });
                            ui.label(theme::body(
                                format!("Alternative heard: “{other}”"),
                                12.5,
                                theme::TEXT_PRIMARY,
                            ));
                            ui.horizontal_wrapped(|ui| {
                                if theme::secondary_button(ui, "Use alternative", true).clicked() {
                                    self.input = other.clone();
                                    self.alternative = None;
                                }
                                if theme::ghost_button(ui, "Keep current").clicked() {
                                    self.alternative = None;
                                }
                                if theme::ghost_button(ui, "Always remember current")
                                    .on_hover_text("Trust this exact heard phrase next time")
                                    .clicked()
                                {
                                    if let Some(heard) = self.recent.first() {
                                        if !self.input.trim().is_empty() {
                                            self.cfg.aliases.insert(
                                                Settings::phrase(heard),
                                                self.input.clone(),
                                            );
                                            self.status = match self.cfg.save() {
                                                Ok(()) => "Saved speech shortcut.".into(),
                                                Err(e) => e.to_string(),
                                            };
                                            self.alternative = None;
                                        }
                                    }
                                }
                            });
                        },
                    );
                }

                // Main seamless command input
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.input)
                        .id(egui::Id::new("command_composer_input"))
                        .frame(false)
                        .font(egui::FontId::proportional(17.0))
                        .margin(Margin::symmetric(2, 8))
                        .desired_width(f32::INFINITY)
                        .hint_text(
                            RichText::new("Type a command or ask a question…")
                                .color(theme::TEXT_MUTED),
                        ),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    let cmd = self.input.clone();
                    self.run_command(cmd, false);
                }

                // Inline phrase-correction suggestion after user edits a recognized phrase
                if let Some(heard) = self.recent.first().cloned() {
                    let key = Settings::phrase(&heard);
                    if self.input != heard
                        && !self.input.trim().is_empty()
                        && self.cfg.aliases.get(&key) != Some(&self.input)
                    {
                        ui.horizontal(|ui| {
                            ui.label(theme::body(
                                format!(
                                    "Remember “{}” as “{}”?",
                                    truncate_chars(&heard, 24),
                                    truncate_chars(&self.input, 24)
                                ),
                                11.5,
                                theme::TEXT_SECONDARY,
                            ));
                            if theme::ghost_button(ui, "Save shortcut").clicked() {
                                self.cfg.aliases.insert(key, self.input.clone());
                                let _ = self.cfg.save();
                                self.status = "Saved voice shortcut.".into();
                            }
                        });
                    }
                }

                theme::divider(ui);

                // Composer action bar
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    if theme::mode_pill(
                        ui,
                        "Autopilot",
                        &mut self.cfg.autopilot,
                        "Auto-run safe desktop steps while still confirming destructive actions",
                    ) {
                        let _ = self.cfg.save();
                    }

                    theme::mode_pill(
                        ui,
                        "Guide only",
                        &mut self.tutor,
                        "Describe what a command would do without executing it",
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let has_text = !self.input.trim().is_empty();
                        if theme::primary_button(ui, "Run", has_text).clicked() {
                            let cmd = self.input.clone();
                            self.run_command(cmd, false);
                        }
                        if theme::secondary_button(ui, "Ask AI", has_text)
                            .on_hover_text(
                                "Bypass local shortcuts and plan with your selected AI model",
                            )
                            .clicked()
                        {
                            let cmd = self.input.clone();
                            self.run_command(cmd, true);
                        }
                        if has_text || !self.task.output.is_empty() || self.task.busy() {
                            if theme::ghost_button(ui, "Clear").clicked() {
                                self.alternative = None;
                                self.input.clear();
                                self.task.clear(&mut self.overlay);
                            }
                        }
                    });
                });
            });

        // 2. Active Execution, Approvals, Attachments & Replies
        self.task
            .ui_active_panel(ui, &self.target, &self.input, &self.cfg, &mut self.overlay);

        if idle && self.input.is_empty() && self.partial.is_empty() {
            ui.add_space(6.);
            ui.spacing_mut().item_spacing.y = 2.;
            ui.horizontal(|ui| {
                ui.label(theme::semibold("Try a command", 13., theme::TEXT_SECONDARY));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(theme::body("More examples", 12., theme::ACCENT))
                                .frame(false),
                        )
                        .clicked()
                    {
                        self.more_examples = !self.more_examples;
                    }
                });
            });
            ui.add_space(6.);
            let examples = if self.more_examples {
                [
                    (
                        Icon::Command,
                        "Open Calculator",
                        theme::ACCENT,
                        theme::ACCENT_SOFT,
                    ),
                    (
                        Icon::File,
                        "Find files named resume",
                        theme::SUCCESS,
                        theme::SUCCESS_SOFT,
                    ),
                    (
                        Icon::ChevronDown,
                        "Scroll down",
                        theme::WARNING,
                        theme::WARNING_SOFT,
                    ),
                ]
            } else {
                [
                    (
                        Icon::File,
                        "Open Downloads",
                        Color32::from_rgb(37, 119, 211),
                        Color32::from_rgb(228, 241, 255),
                    ),
                    (
                        Icon::Window,
                        "Show numbers",
                        theme::PURPLE,
                        theme::PURPLE_SOFT,
                    ),
                    (
                        Icon::Play,
                        "Open YouTube",
                        theme::DANGER,
                        theme::DANGER_SOFT,
                    ),
                ]
            };
            for (icon, cmd, col, fill) in examples {
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.), Sense::click());
                let p = ui.painter();
                if response.hovered() {
                    p.rect_filled(rect, 10, theme::BG_SURFACE_ALT);
                }
                let center = rect.left_center() + egui::vec2(20., 0.);
                p.rect_filled(
                    egui::Rect::from_center_size(center, Vec2::splat(28.)),
                    8,
                    fill,
                );
                theme::paint_icon(
                    p,
                    egui::Rect::from_center_size(center, Vec2::splat(16.)),
                    icon,
                    col,
                );
                p.text(
                    center + egui::vec2(27., 0.),
                    egui::Align2::LEFT_CENTER,
                    cmd,
                    egui::FontId::proportional(14.),
                    theme::TEXT_PRIMARY,
                );
                theme::paint_icon(
                    p,
                    egui::Rect::from_center_size(
                        rect.right_center() - egui::vec2(18., 0.),
                        Vec2::splat(14.),
                    ),
                    Icon::ChevronRight,
                    theme::TEXT_MUTED,
                );
                if response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Insert command for review")
                    .clicked()
                {
                    self.input = cmd.into();
                    ui.memory_mut(|m| m.request_focus(egui::Id::new("command_composer_input")));
                }
            }
        }
        // 4. Activity Timeline (clean collapsible run cards)
        if !self.task.traces.is_empty() {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(theme::semibold(
                    "Recent Activity",
                    14.5,
                    theme::TEXT_PRIMARY,
                ));
                theme::pill_badge(
                    ui,
                    &self.task.traces.len().to_string(),
                    theme::TEXT_SECONDARY,
                    theme::BG_ELEVATED,
                    false,
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(latest) = self.task.traces.first() {
                        if theme::ghost_button(ui, "Copy JSON").clicked() {
                            ui.ctx().copy_text(latest.to_json());
                            self.status = "Copied latest trace as JSON.".into();
                        }
                        if theme::ghost_button(ui, "Copy Markdown").clicked() {
                            ui.ctx().copy_text(latest.to_markdown());
                            self.status = "Copied latest trace as Markdown.".into();
                        }
                    }
                });
            });

            let mut toggle_id: Option<u64> = None;
            for (idx, run) in self.task.traces.iter().enumerate() {
                let is_latest = idx == 0;
                let expanded = if is_latest {
                    !self.expanded_runs.contains(&run.id)
                } else {
                    self.expanded_runs.contains(&run.id)
                };

                let (status_label, status_fg, status_bg) = if !run.finished {
                    ("Running", theme::ACCENT, theme::ACCENT_SOFT)
                } else if run.success {
                    ("Done", theme::SUCCESS, theme::SUCCESS_SOFT)
                } else {
                    ("Stopped", theme::DANGER, theme::DANGER_SOFT)
                };

                theme::card_styled(
                    ui,
                    theme::BG_SURFACE,
                    if !run.finished {
                        theme::ACCENT_BORDER
                    } else {
                        theme::BORDER_SUBTLE
                    },
                    Margin::symmetric(14, 12),
                    |ui| {
                        // Clickable Run Header
                        let hdr_resp = ui
                            .horizontal(|ui| {
                                let (chev_r, _) =
                                    ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                theme::paint_icon(
                                    ui.painter(),
                                    chev_r,
                                    if expanded {
                                        Icon::ChevronDown
                                    } else {
                                        Icon::ChevronRight
                                    },
                                    theme::TEXT_MUTED,
                                );
                                theme::pill_badge(ui, status_label, status_fg, status_bg, true);
                                ui.label(theme::semibold(
                                    truncate_chars(&run.goal, 54),
                                    13.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(theme::mono(
                                            theme::fmt_duration(run.total_ms),
                                            11.5,
                                            theme::TEXT_MUTED,
                                        ));
                                        ui.label(theme::body(
                                            format!("{} ·", short_provider_name(&run.provider)),
                                            11.5,
                                            theme::TEXT_MUTED,
                                        ));
                                    },
                                );
                            })
                            .response
                            .interact(Sense::click());
                        if hdr_resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if hdr_resp.clicked() {
                            toggle_id = Some(run.id);
                        }

                        if expanded && !run.events.is_empty() {
                            ui.add_space(8.0);
                            theme::divider(ui);
                            ui.add_space(6.0);
                            ui.spacing_mut().item_spacing.y = 5.0;
                            for e in &run.events {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(56.0, 16.0),
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(theme::mono(
                                                format!("+{}ms", e.offset_ms),
                                                11.0,
                                                theme::TEXT_MUTED,
                                            ));
                                        },
                                    );
                                    let kind_col = match e.kind.as_str() {
                                        "error" | "denied" | "gate_reject" => theme::DANGER,
                                        "consent" | "warning" => theme::WARNING,
                                        "done" | "action" | "fast_path" => theme::SUCCESS,
                                        _ => theme::ACCENT,
                                    };
                                    let (dot_r, _) =
                                        ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                    ui.painter().circle_filled(dot_r.center(), 2.8, kind_col);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(96.0, 16.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.label(theme::mono(
                                                e.kind.replace('_', " "),
                                                11.0,
                                                kind_col,
                                            ));
                                        },
                                    );
                                    ui.add(
                                        egui::Label::new(theme::body(
                                            &e.detail,
                                            12.0,
                                            theme::TEXT_SECONDARY,
                                        ))
                                        .wrap(),
                                    );
                                });
                            }
                        }
                    },
                );
            }
            if let Some(id) = toggle_id {
                if !self.expanded_runs.insert(id) {
                    self.expanded_runs.remove(&id);
                }
            }
        }
    }

    fn ui_providers(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 14.0;

        // 1. Active Model Configuration Card
        theme::card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            theme::section_heading(
                ui,
                "Active AI Engine",
                Some("Use a signed-in local CLI subscription or bring your own API key. Keys stay in memory only."),
            );
            theme::divider(ui);
            self.task
                .ui_provider_settings(ui, &self.target, &self.cfg, &mut self.overlay);
        });

        // 2. Local CLI Subscriptions (BYOS)
        theme::card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(theme::semibold(
                        "Local Subscriptions & CLIs",
                        14.5,
                        theme::TEXT_PRIMARY,
                    ));
                    ui.label(theme::body(
                        "Discovered CLIs and local sign-in status. Antigravity and OpenCode keep persistent warm sessions.",
                        12.0,
                        theme::TEXT_SECONDARY,
                    ));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::ghost_button(ui, "Refresh").clicked() {
                        self.auth_cache = scan_local_providers();
                        self.status = "Refreshed local CLI & account status.".into();
                    }
                });
            });
            theme::divider(ui);

            let meta: [(&str, &str, &str); 4] = [
                (
                    "Antigravity",
                    "agy.exe · Persistent warm ACP session",
                    provider::AGY,
                ),
                (
                    "Claude Code",
                    "claude.exe · Streaming local CLI",
                    provider::CLAUDE,
                ),
                ("Codex", "codex · Streaming app-server CLI", provider::CODEX),
                (
                    "OpenCode",
                    "opencode · Persistent warm ACP session",
                    provider::OPENCODE,
                ),
            ];

            let busy = self.task.busy();
            for (idx, (title, subtitle, prov_const)) in meta.iter().enumerate() {
                if idx > 0 {
                    theme::divider(ui);
                }
                let active = self.task.config.name == *prov_const;
                let auth = self
                    .auth_cache
                    .iter()
                    .find(|(p, _)| p == prov_const)
                    .map(|(_, s)| s.clone())
                    .unwrap_or(provider::AuthState::NotInstalled);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(theme::semibold(*title, 13.5, theme::TEXT_PRIMARY));
                        ui.label(theme::body(*subtitle, 11.5, theme::TEXT_MUTED));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if active {
                            theme::pill_badge(
                                ui,
                                "Active",
                                theme::ACCENT,
                                theme::ACCENT_SOFT,
                                true,
                            );
                        }
                        match auth {
                            provider::AuthState::Ready(detail) => {
                                if !active && theme::secondary_button(ui, "Use", !busy).clicked() {
                                    self.task.select_provider(prov_const);
                                    self.status = format!("Switched provider to {title}.");
                                }
                                theme::pill_badge(
                                    ui,
                                    &detail,
                                    theme::SUCCESS,
                                    theme::SUCCESS_SOFT,
                                    true,
                                );
                            }
                            provider::AuthState::NeedsAuth(hint) => {
                                if !active && theme::secondary_button(ui, "Use", !busy).clicked() {
                                    self.task.select_provider(prov_const);
                                    self.status = format!("Switched provider to {title}.");
                                }
                                theme::pill_badge(
                                    ui,
                                    &hint,
                                    theme::WARNING,
                                    theme::WARNING_SOFT,
                                    true,
                                );
                            }
                            provider::AuthState::NotInstalled => {
                                theme::pill_badge(
                                    ui,
                                    "Not installed",
                                    theme::TEXT_MUTED,
                                    theme::BG_SURFACE_ALT,
                                    false,
                                );
                            }
                        }
                    });
                });
            }
        });

        // 3. Built-in MCP Server Card
        theme::card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            theme::section_heading(
                ui,
                "Built-in MCP Server",
                Some("Expose native Windows UI Automation and safety-gated desktop control over stdio."),
            );
            theme::card_styled(
                ui,
                theme::BG_INPUT,
                theme::BORDER_SUBTLE,
                Margin::symmetric(12, 9),
                |ui| {
                    ui.horizontal(|ui| {
                        ui.label(theme::mono(
                            r"release\bungie-jump.exe --mcp",
                            12.5,
                            theme::ACCENT,
                        ));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::ghost_button(ui, "Copy").clicked() {
                                ui.ctx().copy_text(r"release\bungie-jump.exe --mcp".into());
                                self.status = "Copied MCP command to clipboard.".into();
                            }
                        });
                    });
                },
            );
        });
    }

    fn ui_controls(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 14.0;
        let mic_idle = self.mic.is_none();

        egui::Frame::NONE
            .fill(theme::BG_HOVER)
            .inner_margin(3)
            .corner_radius(10)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    let w = (ui.available_width() - 6.) / 4.;
                    for (index, title) in ["Voice", "Automation", "Appearance", "Privacy"]
                        .iter()
                        .enumerate()
                    {
                        let selected = index == self.settings_page;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(w, 30.), Sense::click());
                        if selected || resp.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                7,
                                if selected {
                                    Color32::WHITE
                                } else {
                                    theme::BG_SURFACE_ALT
                                },
                            );
                        }
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            *title,
                            egui::FontId::new(13., theme::semibold_family()),
                            if selected {
                                theme::TEXT_PRIMARY
                            } else {
                                theme::TEXT_SECONDARY
                            },
                        );
                        if resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            self.settings_page = index;
                        }
                    }
                });
            });
        match self.settings_page {
            0 => {
                // 3. Voice Recognition & Microphone Card
                theme::card(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 11.0;
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(theme::semibold(
                                "Voice Recognition & Microphone",
                                14.5,
                                theme::TEXT_PRIMARY,
                            ));
                            ui.label(theme::body(
                                "Speech is recognized on this PC.",
                                12.0,
                                theme::TEXT_SECONDARY,
                            ));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let eng = if self.engine.is_empty() {
                                packs::label(&self.cfg.voice_model)
                            } else {
                                &self.engine
                            };
                            theme::pill_badge(
                                ui,
                                eng,
                                if self.mic.is_some() {
                                    theme::ACCENT
                                } else {
                                    theme::TEXT_SECONDARY
                                },
                                if self.mic.is_some() {
                                    theme::ACCENT_SOFT
                                } else {
                                    theme::BG_ELEVATED
                                },
                                self.mic.is_some(),
                            );
                        });
                    });

                    theme::audio_meter(ui, self.level, self.speaking, self.clipped);

                    if !mic_idle {
                        theme::card_styled(
                            ui,
                            theme::BG_SURFACE_ALT,
                            theme::BORDER_SUBTLE,
                            Margin::symmetric(10, 7),
                            |ui| {
                                ui.label(theme::body(
                            "Mute the microphone to switch speech models, device, or recognition mode.",
                            11.5,
                            theme::TEXT_MUTED,
                        ));
                            },
                        );
                    }

                    theme::divider(ui);

                    let mut changed = false;
                    changed |= theme::setting_row(
                        ui,
                        "Accuracy mode",
                        "Wait for the complete phrase and cross-check models before executing.",
                        &mut self.cfg.accuracy,
                        mic_idle,
                    );
                    theme::divider(ui);
                    changed |= theme::setting_row(
                        ui,
                        "Live 3-word steering",
                        "Act on partial speech mid-sentence (available when Accuracy mode is off).",
                        &mut self.cfg.three_word_steering,
                        !self.cfg.accuracy && mic_idle,
                    );
                    theme::divider(ui);
                    changed |= theme::setting_row(
                        ui,
                        "Context-aware speech correction",
                        "Match spoken app names and visible control labels in Accuracy mode.",
                        &mut self.cfg.context_correction,
                        mic_idle,
                    );
                    if changed {
                        let _ = self.cfg.save();
                    }

                    theme::divider(ui);

                    ui.add_enabled_ui(mic_idle, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;

                // Microphone picker row
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(110.0, 24.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.label(theme::semibold("Microphone", 12.5, theme::TEXT_SECONDARY));
                        },
                    );
                    let cur = &self.cfg.microphone;
                    let mut mic_changed = false;
                    egui::ComboBox::from_id_salt("mic_combo")
                        .width(290.0)
                        .selected_text(if cur.is_empty() {
                            "Windows default"
                        } else {
                            cur.as_str()
                        })
                        .show_ui(ui, |ui| {
                            mic_changed |= ui
                                .selectable_value(
                                    &mut self.cfg.microphone,
                                    String::new(),
                                    "Windows default",
                                )
                                .changed();
                            for d in &self.devices {
                                mic_changed |= ui
                                    .selectable_value(
                                        &mut self.cfg.microphone,
                                        d.clone(),
                                        d.as_str(),
                                    )
                                    .changed();
                            }
                        });
                    if mic_changed {
                        let _ = self.cfg.save();
                    }
                    if theme::ghost_button(ui, "Refresh").clicked() {
                        self.devices = audio::microphones();
                    }
                });

                // Speech Model picker & downloader
                self.packs.ui(ui, &mut self.cfg);

                // Audio tuning & personal vocabulary in a neat collapsible section
                egui::CollapsingHeader::new(theme::semibold(
                    "Audio Tuning & Personal Vocabulary",
                    12.5,
                    theme::TEXT_SECONDARY,
                ))
                .default_open(false)
                .show(ui, |ui| {
                    ui.add_space(6.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let mut tune_changed = false;
                    tune_changed |= ui
                        .add(
                            egui::Slider::new(&mut self.cfg.threshold, 0.20..=0.85)
                                .text("Voice detection threshold"),
                        )
                        .changed();
                    tune_changed |= ui
                        .add(
                            egui::Slider::new(&mut self.cfg.silence, 0.3..=1.6)
                                .text("End-of-speech pause (s)"),
                        )
                        .changed();
                    tune_changed |= ui
                        .add(
                            egui::Slider::new(&mut self.cfg.gain, 0.5..=4.0)
                                .text("Microphone gain"),
                        )
                        .changed();
                    if tune_changed {
                        let _ = self.cfg.save();
                    }

                    ui.add_space(4.0);
                    ui.label(theme::semibold(
                        "Personal speech vocabulary",
                        12.5,
                        theme::TEXT_PRIMARY,
                    ));
                    ui.label(theme::body(
                        "One app or mapping per line (e.g. \"pie charm = PyCharm\"). Applied to launch targets in Accuracy mode.",
                        11.5,
                        theme::TEXT_MUTED,
                    ));
                    let field = ui.add(
                        egui::TextEdit::multiline(&mut self.cfg.vocabulary)
                            .desired_width(f32::INFINITY)
                            .desired_rows(3)
                            .char_limit(4096),
                    );
                    if field.changed() {
                        if let Err(e) = self.cfg.save() {
                            self.status = e.to_string();
                        }
                    }
                });
            });

                    if !self.cfg.aliases.is_empty() {
                        egui::CollapsingHeader::new(theme::semibold(
                            format!("Saved Voice Shortcuts ({})", self.cfg.aliases.len()),
                            12.5,
                            theme::TEXT_SECONDARY,
                        ))
                        .show(ui, |ui| {
                            ui.add_space(4.0);
                            for (k, v) in self.cfg.aliases.clone() {
                                ui.horizontal(|ui| {
                                    ui.label(theme::mono(&k, 12.0, theme::TEXT_SECONDARY));
                                    ui.label(theme::body("→", 12.0, theme::TEXT_MUTED));
                                    ui.label(theme::semibold(&v, 12.0, theme::TEXT_PRIMARY));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if theme::ghost_button(ui, "Remove").clicked() {
                                                self.cfg.aliases.remove(&k);
                                                let _ = self.cfg.save();
                                            }
                                        },
                                    );
                                });
                            }
                        });
                    }
                });
            }
            1 => {
                // 1. Safety & Automation Card
                theme::card(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    theme::section_heading(
                ui,
                "Execution & Safety",
                Some("Control how Bungie Jump executes actions and when it asks for your approval."),
            );
                    theme::divider(ui);

                    let mut changed = false;
                    changed |= theme::setting_row(
                        ui,
                        "Autopilot",
                        "Run safe desktop actions automatically without step-by-step approval.",
                        &mut self.cfg.autopilot,
                        true,
                    );
                    theme::divider(ui);
                    changed |= theme::setting_row(
                        ui,
                        "Confirm consequential actions",
                        "Always prompt before Send, Delete, Pay, Checkout, or Shell commands.",
                        &mut self.cfg.confirm_consequential,
                        true,
                    );
                    theme::divider(ui);
                    changed |= theme::setting_row(
                        ui,
                        "Hands-free voice execution",
                        "Run recognized voice commands immediately after you finish speaking.",
                        &mut self.cfg.hands_free,
                        true,
                    );
                    if changed {
                        let _ = self.cfg.save();
                    }
                });
            }
            2 => {
                // 2. Floating Bar & Visual Overlays Card
                theme::card(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    theme::section_heading(
                        ui,
                        "Floating Bar & Visual Markers",
                        Some("Customize the floating island and click-through desktop indicators."),
                    );
                    theme::divider(ui);

                    let mut changed = false;
                    changed |= theme::setting_row(
                        ui,
                        "Floating command bar",
                        "Keep a compact always-on-top bar visible while you work in other apps.",
                        &mut self.cfg.show_notch,
                        true,
                    );
                    theme::divider(ui);
                    changed |= theme::setting_row(
                        ui,
                        "Dock command bar at bottom",
                        "Position the floating bar above the taskbar instead of top-center.",
                        &mut self.cfg.notch_bottom,
                        self.cfg.show_notch,
                    );
                    theme::divider(ui);

                    // Secondary cursor row with inline Preview action
                    ui.horizontal(|ui| {
                        let avail = ui.available_width();
                        ui.allocate_ui_with_layout(
                            Vec2::new((avail - 138.0).max(120.0), 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.label(theme::semibold(
                                    "Secondary agent cursor",
                                    13.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.label(theme::body(
                            "Act via accessibility and window messages so your mouse stays free.",
                            12.0,
                            theme::TEXT_SECONDARY,
                        ));
                            },
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::toggle_switch(ui, &mut self.cfg.secondary_cursor, true)
                                .changed()
                            {
                                changed = true;
                            }
                            if theme::ghost_button(ui, "Preview").clicked() {
                                self.cfg.show_overlay = true;
                                changed = true;
                                self.overlay.preview_pointer();
                                self.status =
                                    "Previewing secondary cursor · Press Esc to hide.".into();
                            }
                        });
                    });

                    theme::divider(ui);
                    changed |= theme::setting_row(
                        ui,
                        "On-screen visual markers",
                        "Display the agent pointer, target corners, and numbered badges.",
                        &mut self.cfg.show_overlay,
                        true,
                    );
                    theme::divider(ui);
                    changed |= theme::setting_row(
                        ui,
                        "Predictive cursor pre-glide",
                        "Move the agent pointer toward likely UI targets while the model thinks.",
                        &mut self.cfg.thought_preglide,
                        self.cfg.show_overlay,
                    );
                    theme::divider(ui);
                    changed |= theme::setting_row(
                        ui,
                        "Set-of-Mark screenshot badges",
                        "Stamp #1..#48 tags onto screenshots sent to vision-capable models.",
                        &mut self.cfg.set_of_mark,
                        true,
                    );

                    if changed {
                        let _ = self.cfg.save();
                    }
                });
            }
            _ => {
                // 4. Privacy Excluded Apps Card
                theme::card(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(theme::semibold(
                        "Privacy Exclusions",
                        14.5,
                        theme::TEXT_PRIMARY,
                    ));
                    ui.label(theme::body(
                        "Bungie Jump will never observe, capture, or act inside these apps (one per line).",
                        12.0,
                        theme::TEXT_SECONDARY,
                    ));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.excluded_dirty {
                        theme::pill_badge(
                            ui,
                            "Unsaved",
                            theme::WARNING,
                            theme::WARNING_SOFT,
                            true,
                        );
                    }
                });
            });

                    if ui
                        .add(
                            egui::TextEdit::multiline(&mut self.excluded_buf)
                                .font(egui::FontId::monospace(12.0))
                                .desired_rows(4)
                                .desired_width(f32::INFINITY),
                        )
                        .changed()
                    {
                        self.excluded_dirty = true;
                    }

                    ui.horizontal(|ui| {
                        if theme::secondary_button(ui, "Save exclusions", self.excluded_dirty)
                            .clicked()
                        {
                            self.cfg.excluded_apps = self
                                .excluded_buf
                                .lines()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .collect();
                            let _ = self.cfg.save();
                            self.excluded_dirty = false;
                            self.status = "Saved privacy exclusions.".into();
                        }
                    });
                });
            }
        }
    }

    fn ui_inspector(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 14.0;

        // 1. Live Desktop Probes
        theme::card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            theme::section_heading(
                ui,
                "Desktop & Vision Probes",
                Some("Inspect the structured UI Automation tree, Set-of-Mark tags, and 48-tile visual diffs."),
            );
            ui.horizontal_wrapped(|ui| {
                if theme::primary_button(ui, "Inspect UIA Tree", true).clicked() {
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
                if theme::secondary_button(ui, "Show Number Tags", true).clicked() {
                    let hwnd = (self.target.id != 0).then_some(self.target.id);
                    if let Ok(snap) = controls::UiaEngine::global().snapshot(hwnd, 75) {
                        let cands = snap.som_candidates();
                        self.inspector_out =
                            format!("Displayed {} live Set-of-Mark badges on screen.", cands.len());
                        self.overlay.set_numbers(cands);
                    }
                }
                if theme::secondary_button(ui, "Test Vision Diff", true).clicked() {
                    let hwnd = (self.target.id != 0).then_some(self.target.id);
                    match vision::capture_cv_frame(hwnd) {
                        Ok(f1) => {
                            std::thread::sleep(Duration::from_millis(200));
                            if let Ok(f2) = vision::capture_cv_frame(hwnd) {
                                let d = f1.diff(&f2);
                                self.inspector_out = format!(
                                    "48-Tile Vision Diff (200 ms window):\n{}\nchanged_tiles={}/48, global_mad={:.2}, edge_mad={:.2}, settled={}",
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
                if theme::ghost_button(ui, "Clear Overlay").clicked() {
                    self.overlay.clear();
                }
                if theme::ghost_button(ui, "Copy Output").clicked() {
                    ui.ctx().copy_text(self.inspector_out.clone());
                    self.status = "Copied diagnostic output.".into();
                }
            });

            theme::card_styled(
                ui,
                theme::BG_INPUT,
                theme::BORDER_SUBTLE,
                Margin::symmetric(12, 10),
                |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("inspector_output")
                        .max_height(300.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(theme::mono(
                                    &self.inspector_out,
                                    11.5,
                                    theme::TEXT_SECONDARY,
                                ))
                                .wrap()
                                .selectable(true),
                            );
                        });
                },
            );
        });

        // 2. Indexed Start Menu Apps
        theme::card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            let count = controls::catalog().len();
            ui.horizontal(|ui| {
                ui.label(theme::semibold(
                    "Indexed Windows Apps",
                    14.0,
                    theme::TEXT_PRIMARY,
                ));
                theme::pill_badge(
                    ui,
                    &count.to_string(),
                    theme::TEXT_SECONDARY,
                    theme::BG_ELEVATED,
                    false,
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.app_filter)
                            .desired_width(200.0)
                            .hint_text(
                                RichText::new("Filter installed apps…").color(theme::TEXT_MUTED),
                            ),
                    );
                });
            });

            let needle = self.app_filter.trim().to_ascii_lowercase();
            egui::ScrollArea::vertical()
                .id_salt("indexed_apps")
                .max_height(180.0)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for name in controls::catalog().keys() {
                            if !needle.is_empty() && !name.to_ascii_lowercase().contains(&needle) {
                                continue;
                            }
                            if theme::ghost_button(ui, name.as_str()).clicked() {
                                self.input = format!("Open {name}");
                                self.tab = Tab::Timeline;
                            }
                        }
                    });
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
            println!("Bungie Jump — Discovered Providers & Local Auth:");
            for &name in provider::ALL_PROVIDERS {
                let status = match provider::discover_auth(name, false) {
                    provider::AuthState::Ready(d) => format!("[READY]  {d}"),
                    provider::AuthState::NeedsAuth(d) => format!("[AUTH ]  {d}"),
                    provider::AuthState::NotInstalled => "[  -  ]  Not installed".into(),
                };
                println!("  {status:<34} {name}");
            }
            return Ok(());
        }
        Some("--install-voice-runtime") => {
            if let Err(e) = packs::install_runtime(|_| {}) {
                eprintln!("{e:#}");
                std::process::exit(1)
            }
            println!("Verified transcribe.cpp runtime in {}", cohere::runtime_dir().display());
            return Ok(());
        }
        Some("--install-voice") => {
            let Some(spec) = args.get(2).and_then(|s| packs::find(s)) else {
                eprintln!("Choose a speech model by ID");
                std::process::exit(2)
            };
            if let Err(e) = spec.install(|_| {}) {
                eprintln!("{e:#}");
                std::process::exit(1)
            }
            println!("Verified {}", spec.label);
            return Ok(());
        }
        Some("--test-voice") => {
            if let Err(e) = speech::smoke(
                args.get(2)
                    .filter(|s| !s.starts_with("--"))
                    .map(String::as_str),
                if args.iter().any(|s| s == "--moonshine") {
                    Some("base")
                } else {
                    args.iter().find_map(|s| s.strip_prefix("--model="))
                },
                args.iter().any(|s| s == "--compare"),
            ) {
                eprintln!("Voice check failed: {e:#}");
                std::process::exit(1);
            }
            return Ok(());
        }
        Some("--check-command" | "--check-speech") => {
            let cfg = speech::Settings::load();
            for raw in &args[2..] {
                let (corrected, review) = if args[1] == "--check-speech" {
                    correction::Context::collect(&cfg, &desktop::Target::default(), raw)
                        .correct(&cfg, raw)
                } else {
                    (raw.clone(), false)
                };
                let text = corrected.trim();
                if review {
                    println!("Review required for {raw} -> {text}");
                }
                match task::dry_run_route(text, true, None) {
                    task::RoutePreview::FileSearch(term) => {
                        println!("{text} [file search] {term}");
                    }
                    task::RoutePreview::OfflineChain(steps) => {
                        for step in steps {
                            println!("{text} [offline] {} {}", step.tool, step.args);
                        }
                    }
                    task::RoutePreview::LocalFast(fast) => {
                        println!(
                            "{text} [local{}] {} {}",
                            if fast.has_trailing_clause {
                                " then planner"
                            } else {
                                ""
                            },
                            fast.tool,
                            fast.args
                        );
                        if let Some(hint) = fast.follow_up {
                            println!("  follow-up: {hint}");
                        }
                    }
                    task::RoutePreview::NeedsPlanner => {
                        println!("{text} [needs screen or planner]");
                    }
                }
            }
            return Ok(());
        }
        _ => {}
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([984.0, 760.0])
            .with_min_inner_size([748.0, 535.0])
            .with_icon(theme::app_icon()),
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
    fn disagreement_stays_local_and_requires_review() {
        let (mut app, tx) = studio();
        tx.send(Event::Final(
            "Open Calculator".into(),
            Some("Open Calendar".into()),
            20,
            true,
        ))
        .unwrap();
        app.poll(&egui::Context::default());
        assert_eq!(app.alternative.as_deref(), Some("Open Calendar"));
        assert_eq!(app.input, "Open Calculator");
        assert!(app.task.traces.is_empty());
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
