use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SteerSignal {
    #[default]
    Speech,
    Stop,
    Hold,
    PrepareSession,
    DirectLocal,
    UtteranceEnd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerDecision {
    None,
    PrepareSession {
        raw: String,
    },
    Hold {
        raw: String,
        revision: u64,
    },
    Stop {
        raw: String,
        revision: u64,
    },
    EmitPartial {
        full: String,
        delta: String,
        stable_prefix: String,
        provisional_tail: String,
        word_count: usize,
        is_initial: bool,
        target_revised: bool,
        revision: u64,
        signal: SteerSignal,
    },
    Finalize {
        full: String,
        word_count: usize,
        is_initial: bool,
        text_changed: bool,
        revision: u64,
        signal: SteerSignal,
    },
}

/// Thread-safe monotonic fence shared across UI, voice, planner, and execution gate.
/// Guarantees stale responses from cancelled runs or superseded mid-sentence intents never execute.
#[derive(Clone, Default)]
pub struct CancelFence {
    cancel_epoch: Arc<AtomicU64>,
    intent_generation: Arc<AtomicU64>,
}

impl CancelFence {
    pub fn new() -> Self {
        Self {
            cancel_epoch: Arc::new(AtomicU64::new(0)),
            intent_generation: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn snapshot(&self) -> (u64, u64) {
        (
            self.cancel_epoch.load(Ordering::Acquire),
            self.intent_generation.load(Ordering::Acquire),
        )
    }

    pub fn cancel_epoch(&self) -> u64 {
        self.cancel_epoch.load(Ordering::Acquire)
    }

    pub fn intent_generation(&self) -> u64 {
        self.intent_generation.load(Ordering::Acquire)
    }

    pub fn bump_cancel(&self) -> (u64, u64) {
        let c = self.cancel_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let g = self.intent_generation.fetch_add(1, Ordering::AcqRel) + 1;
        (c, g)
    }

    pub fn bump_intent(&self) -> u64 {
        self.intent_generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn is_valid(&self, cancel_epoch: u64, intent_generation: u64) -> bool {
        self.cancel_epoch() == cancel_epoch && self.intent_generation() == intent_generation
    }
}

pub fn classify_speech_signal(raw: &str) -> SteerSignal {
    let clean = raw
        .trim()
        .to_ascii_lowercase()
        .replace('’', "'")
        .trim_end_matches(['.', '!', '?', ','])
        .trim()
        .to_string();
    if clean.is_empty() {
        return SteerSignal::Speech;
    }
    if matches!(
        clean.as_str(),
        "stop"
            | "cancel"
            | "abort"
            | "halt"
            | "stop it"
            | "stop everything"
            | "stop listening"
            | "quit"
    ) {
        return SteerSignal::Stop;
    }
    if [
        "wait",
        "hold on",
        "hold up",
        "pause",
        "hang on",
        "no wait",
        "actually",
    ]
    .iter()
    .any(|p| clean == *p || clean.starts_with(&format!("{p} ")) || clean.starts_with(&format!("{p},")))
    {
        return SteerSignal::Hold;
    }
    if matches!(
        clean.as_str(),
        "uh" | "um"
            | "erm"
            | "hey bungie"
            | "hey dive"
            | "bungie"
            | "can you"
            | "could you"
            | "please"
            | "okay"
            | "ok"
            | "okay so"
    ) {
        return SteerSignal::PrepareSession;
    }
    if [
        "scroll down",
        "scroll up",
        "scroll left",
        "scroll right",
        "more down",
        "more up",
        "go back",
        "go forward",
        "close tab",
        "new tab",
        "next tab",
        "previous tab",
        "show numbers",
        "hide numbers",
        "show controls",
        "clear annotations",
        "hide notch",
        "show notch",
        "open calculator",
        "open notepad",
        "open paint",
        "open downloads",
        "open youtube",
        "open github",
        "open gmail",
    ]
    .iter()
    .any(|p| clean == *p || clean.starts_with(&format!("{p} ")))
    {
        return SteerSignal::DirectLocal;
    }
    SteerSignal::Speech
}

fn norm_word(w: &str) -> String {
    w.trim_matches(|c: char| !c.is_alphanumeric())
        .to_ascii_lowercase()
}

fn words_eq(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| norm_word(x) == norm_word(y))
}

/// Incremental ~3-word mid-flight steerer (modeled on BUADive's `IncrementalWordSteerer`).
/// Emits partial steering updates every `stride` (~3) words, immediately fires Stop/Hold/PrepareSession,
/// detects mid-sentence destination changes (`target_revised`), and emits `UtteranceEnd` cleanly.
#[derive(Debug, Clone)]
pub struct IncrementalWordSteerer {
    stride: usize,
    last_steered_words: Vec<String>,
    prev_hypothesis_words: Vec<String>,
    stable_prefix_words: Vec<String>,
    has_started: bool,
    revision: u64,
    prepared_emitted: bool,
}

impl IncrementalWordSteerer {
    pub fn new(stride: usize) -> Self {
        Self {
            stride: stride.max(1),
            last_steered_words: Vec::new(),
            prev_hypothesis_words: Vec::new(),
            stable_prefix_words: Vec::new(),
            has_started: false,
            revision: 0,
            prepared_emitted: false,
        }
    }

    pub fn reset(&mut self) {
        self.last_steered_words.clear();
        self.prev_hypothesis_words.clear();
        self.stable_prefix_words.clear();
        self.has_started = false;
        self.revision = 0;
        self.prepared_emitted = false;
    }

    #[allow(dead_code)]
    pub fn has_started(&self) -> bool {
        self.has_started
    }

    pub fn on_partial(&mut self, raw_text: &str, require_word_boundary: bool) -> SteerDecision {
        let trimmed = raw_text.trim();
        if trimmed.is_empty() {
            return SteerDecision::None;
        }
        let signal = classify_speech_signal(trimmed);
        match signal {
            SteerSignal::Stop => {
                self.revision += 1;
                return SteerDecision::Stop {
                    raw: trimmed.to_string(),
                    revision: self.revision,
                };
            }
            SteerSignal::Hold => {
                // Only emit Hold if it's a pure hold phrase without a full replacement yet
                if trimmed.split_whitespace().count() <= 2 {
                    self.revision += 1;
                    return SteerDecision::Hold {
                        raw: trimmed.to_string(),
                        revision: self.revision,
                    };
                }
            }
            SteerSignal::PrepareSession => {
                if !self.prepared_emitted && !self.has_started {
                    self.prepared_emitted = true;
                    return SteerDecision::PrepareSession {
                        raw: trimmed.to_string(),
                    };
                }
                return SteerDecision::None;
            }
            _ => {}
        }

        let lower = trimmed.to_ascii_lowercase().replace('’', "'");
        // Hold mid-sentence conversational complaints/control prefixes until complete
        if [
            "no, i said",
            "no i said",
            "no, i told",
            "no i told",
            "no, not ",
            "no not ",
        ]
        .iter()
        .any(|p| lower.starts_with(p))
        {
            return SteerDecision::None;
        }
        if !self.has_started
            && [
                "scratch ",
                "cancel ",
                "forget ",
                "don't ",
                "do not ",
                "never mind",
                "nevermind",
            ]
            .iter()
            .any(|p| lower.starts_with(p))
        {
            return SteerDecision::None;
        }

        // Hold incomplete lead-ins like "Can you open" for a destination
        let stripped = lower
            .trim_start_matches("hey bungie ")
            .trim_start_matches("hey dive ")
            .trim_start_matches("can you ")
            .trim_start_matches("could you ")
            .trim_start_matches("please ")
            .trim();
        if !self.has_started
            && matches!(
                stripped,
                "open" | "launch" | "start" | "go to" | "click" | "search" | "find" | "type" | "send" | "delete"
            )
        {
            return SteerDecision::None;
        }

        let words: Vec<String> = trimmed.split_whitespace().map(str::to_string).collect();
        let has_boundary = raw_text.ends_with(char::is_whitespace)
            || raw_text.ends_with(['.', '!', '?', ',']);
        if require_word_boundary && !has_boundary && words.len() <= self.last_steered_words.len() {
            return SteerDecision::None;
        }

        let mut common = 0usize;
        while common < self.last_steered_words.len()
            && common < words.len()
            && norm_word(&self.last_steered_words[common]) == norm_word(&words[common])
        {
            common += 1;
        }
        let target_revised = self.has_started && common < self.last_steered_words.len();
        let agreed_twice = !words.is_empty() && words_eq(&words, &self.prev_hypothesis_words);
        let early_local = signal == SteerSignal::DirectLocal
            && !self.has_started
            && words.len() >= 2
            && (has_boundary || agreed_twice);
        let new_words = words.len().saturating_sub(self.last_steered_words.len());
        let hit_stride = new_words >= self.stride;

        self.prev_hypothesis_words = words.clone();

        if early_local || hit_stride || target_revised {
            let delta = words[common..].join(" ");
            let is_initial = !self.has_started;
            self.has_started = true;
            self.stable_prefix_words = words[..common].to_vec();
            self.last_steered_words = words.clone();
            self.revision += 1;
            return SteerDecision::EmitPartial {
                full: words.join(" "),
                delta: delta.clone(),
                stable_prefix: self.stable_prefix_words.join(" "),
                provisional_tail: delta,
                word_count: words.len(),
                is_initial,
                target_revised,
                revision: self.revision,
                signal,
            };
        }
        SteerDecision::None
    }

    pub fn finalize(&mut self, raw_text: &str) -> SteerDecision {
        let trimmed = raw_text.trim();
        let words: Vec<String> = trimmed.split_whitespace().map(str::to_string).collect();
        let full = words.join(" ");
        let text_changed = !words_eq(&words, &self.last_steered_words);
        let is_initial = !self.has_started;
        let signal = if text_changed {
            classify_speech_signal(&full)
        } else {
            SteerSignal::UtteranceEnd
        };
        self.revision += 1;
        let rev = self.revision;
        self.reset();
        SteerDecision::Finalize {
            full,
            word_count: words.len(),
            is_initial,
            text_changed,
            revision: rev,
            signal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_word_stride_stop_hold_and_mid_sentence_revision() {
        let mut s = IncrementalWordSteerer::new(3);
        assert!(matches!(
            s.on_partial("uh", false),
            SteerDecision::PrepareSession { .. }
        ));
        assert!(matches!(
            s.on_partial("can you open", false),
            SteerDecision::None
        ));
        let d1 = s.on_partial("open youtube and", false);
        assert!(matches!(
            d1,
            SteerDecision::EmitPartial {
                is_initial: true,
                target_revised: false,
                ..
            }
        ));
        let d2 = s.on_partial("open excalidraw and draw", false);
        assert!(matches!(
            d2,
            SteerDecision::EmitPartial {
                target_revised: true,
                ..
            }
        ));
        assert!(matches!(s.on_partial("stop", false), SteerDecision::Stop { .. }));

        let mut s2 = IncrementalWordSteerer::new(3);
        let _ = s2.on_partial("open youtube now", false);
        let fin = s2.finalize("open youtube now.");
        assert!(matches!(
            fin,
            SteerDecision::Finalize {
                text_changed: false,
                signal: SteerSignal::UtteranceEnd,
                ..
            }
        ));
    }
}
