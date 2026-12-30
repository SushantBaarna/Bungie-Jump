use std::time::Instant;

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct PausedTask {
    pub goal: String,
    pub actions: Vec<String>,
    pub window_title: String,
    pub created_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgendaChange {
    None,
    Stop,
    Discard {
        dropped: Option<String>,
        resumed: Option<String>,
    },
    DropPrevious {
        dropped: Option<String>,
    },
    Replace {
        goal: String,
    },
    Interrupt {
        goal: String,
        paused_count: usize,
    },
}

/// LIFO Task Stack for nested mid-task voice/text interruptions (modeled on BUADive's `agenda.rs`).
#[derive(Default, Clone, Debug)]
pub struct TaskAgenda {
    pub active: Option<PausedTask>,
    pub paused: Vec<PausedTask>,
}

fn clean(s: &str) -> String {
    s.trim()
        .trim_end_matches(['.', '!', '?', ','])
        .to_ascii_lowercase()
        .replace('’', "'")
}

fn retires_closed_app(old_goal: &str, close_cmd: &str) -> bool {
    let old = clean(old_goal);
    let cmd = clean(close_cmd);
    let is_close = ["close ", "quit ", "exit ", "shut ", "kill "]
        .iter()
        .any(|v| cmd.starts_with(v) || cmd.contains(&format!(" {v}")));
    if !is_close {
        return false;
    }
    const APPS: &[(&str, &[&str])] = &[
        ("paint", &["paint", "mspaint", "draw", "sketch"]),
        ("youtube", &["youtube", "video"]),
        ("notepad", &["notepad"]),
        ("calculator", &["calculator", "calc"]),
        ("browser", &["browser", "chrome", "edge", "firefox", "brave", "dia"]),
        ("github", &["github"]),
    ];
    for (canonical, aliases) in APPS {
        let cmd_hit = cmd.contains(canonical)
            || aliases
                .iter()
                .any(|a| format!(" {cmd} ").contains(&format!(" {a} ")));
        if cmd_hit {
            let old_hit = old.contains(canonical)
                || aliases
                    .iter()
                    .any(|a| format!(" {old} ").contains(&format!(" {a} ")));
            if old_hit {
                return true;
            }
        }
    }
    false
}

fn clears_pending_on_replace(raw: &str) -> bool {
    let low = clean(raw);
    [
        "you know what",
        "leave that",
        "scrap that",
        "forget everything",
        "scratch everything",
        "scratch all",
        "cancel everything",
    ]
    .iter()
    .any(|p| low.contains(p))
}

impl TaskAgenda {
    pub fn start_task(&mut self, goal: impl Into<String>, window_title: impl Into<String>) {
        self.active = Some(PausedTask {
            goal: goal.into(),
            actions: Vec::new(),
            window_title: window_title.into(),
            created_at: Instant::now(),
        });
    }

    pub fn record_action(&mut self, summary: impl Into<String>) {
        if let Some(active) = &mut self.active {
            active.actions.push(summary.into());
        }
    }

    pub fn clear_all(&mut self) {
        self.active = None;
        self.paused.clear();
    }

    pub fn classify_mid_run(&mut self, raw_text: &str, window_title: &str) -> AgendaChange {
        let low = clean(raw_text);
        if low.is_empty() {
            return AgendaChange::None;
        }
        if matches!(
            low.as_str(),
            "stop" | "cancel everything" | "abort" | "stop everything"
        ) {
            self.clear_all();
            return AgendaChange::Stop;
        }
        if matches!(
            low.as_str(),
            "scratch that" | "never mind" | "nevermind" | "forget that" | "cancel that"
        ) {
            let dropped = self.active.take().map(|t| t.goal);
            let resumed = self.paused.pop();
            let resumed_goal = resumed.as_ref().map(|t| t.goal.clone());
            self.active = resumed;
            return AgendaChange::Discard {
                dropped,
                resumed: resumed_goal,
            };
        }
        if [
            "don't do the previous task",
            "do not do the previous task",
            "drop the previous task",
            "skip the previous task",
            "forget the previous task",
        ]
        .iter()
        .any(|p| low.starts_with(p))
        {
            let dropped = self.paused.pop().map(|t| t.goal);
            return AgendaChange::DropPrevious { dropped };
        }

        // Retire any paused tasks whose app is explicitly being closed
        self.paused
            .retain(|t| !retires_closed_app(&t.goal, raw_text));

        // Mid-sentence self-reversal ("... scratch that, open docs")
        for marker in [" scratch that", " never mind", " nevermind", " forget that"] {
            if let Some(pos) = low.rfind(marker) {
                let tail = raw_text
                    .get(pos + marker.len()..)
                    .unwrap_or("")
                    .trim_start_matches([' ', ',', '.', '?', '!'])
                    .trim();
                if !tail.is_empty() {
                    self.start_task(tail, window_title);
                    return AgendaChange::Replace {
                        goal: tail.to_string(),
                    };
                }
            }
        }

        // In-place refinement ("actually make it red", "instead ...", "no, the second one", "also ...")
        let is_refinement = [
            "actually",
            "instead",
            "no,",
            "make it",
            "change it",
            "use the",
            "also ",
            "and then ",
        ]
        .iter()
        .any(|p| low.starts_with(p))
            || low.ends_with(" instead");

        if is_refinement {
            if clears_pending_on_replace(raw_text) {
                self.paused.clear();
            }
            let merged = match &self.active {
                Some(prev) => format!("{} -> {}", prev.goal, raw_text.trim()),
                None => raw_text.trim().to_string(),
            };
            let actions = self
                .active
                .as_ref()
                .map(|a| a.actions.clone())
                .unwrap_or_default();
            self.active = Some(PausedTask {
                goal: merged.clone(),
                actions,
                window_title: window_title.to_string(),
                created_at: Instant::now(),
            });
            return AgendaChange::Replace { goal: merged };
        }

        // Nested interruption: push current active task onto LIFO paused stack
        if let Some(prev) = self.active.take() {
            if !retires_closed_app(&prev.goal, raw_text) && prev.goal.split_whitespace().count() >= 2
            {
                self.paused.push(prev);
            }
        }
        self.start_task(raw_text.trim(), window_title);
        AgendaChange::Interrupt {
            goal: raw_text.trim().to_string(),
            paused_count: self.paused.len(),
        }
    }

    pub fn complete_active(&mut self) -> Option<PausedTask> {
        self.active = self.paused.pop();
        self.active.clone()
    }

    pub fn paused_goals(&self) -> Vec<String> {
        self.paused.iter().map(|t| t.goal.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_interrupt_scratch_that_and_close_retirement() {
        let mut ag = TaskAgenda::default();
        ag.start_task("Open Paint and draw a house", "Paint");

        let ch = ag.classify_mid_run("Open Calculator", "Paint");
        assert!(matches!(ch, AgendaChange::Interrupt { paused_count: 1, .. }));

        let drop = ag.classify_mid_run("Scratch that", "Calculator");
        assert_eq!(
            drop,
            AgendaChange::Discard {
                dropped: Some("Open Calculator".into()),
                resumed: Some("Open Paint and draw a house".into()),
            }
        );

        let _ = ag.classify_mid_run("Open Notepad", "Paint");
        assert_eq!(ag.paused.len(), 1);
        let _ = ag.classify_mid_run("Close Paint", "Notepad");
        assert!(!ag.paused.iter().any(|t| t.goal.contains("Paint")));
        assert!(ag.paused.iter().any(|t| t.goal == "Open Notepad"));
    }
}
