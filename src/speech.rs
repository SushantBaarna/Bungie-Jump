use crate::audio::{self, FRAME, RATE};
use crate::steer::{IncrementalWordSteerer, SteerDecision};
use anyhow::{ensure, Context, Result};
use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, VadModelConfig, VoiceActivityDetector, Wave,
};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{RecvTimeoutError, Sender},
        Arc,
    },
    time::{Duration, Instant},
};

const BASE: &str = "sherpa-onnx-moonshine-base-en-int8";

pub fn models() -> PathBuf {
    std::env::var_os("BUNGIE_MODELS")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("models"))
}

#[derive(Clone)]
pub struct Settings {
    pub microphone: String,
    pub threshold: f32,
    pub silence: f32,
    pub gain: f32,
    pub accuracy: bool,
    pub secondary_cursor: bool,
    pub preview: bool,
    pub voice_model: String,
    pub context_correction: bool,
    pub vocabulary: String,
    pub hands_free: bool,
    /// Agent and safety toggles (all persisted locally; API keys are NEVER written to disk).
    pub autopilot: bool,
    pub three_word_steering: bool,
    pub show_notch: bool,
    pub notch_bottom: bool,
    pub show_overlay: bool,
    pub thought_preglide: bool,
    pub set_of_mark: bool,
    pub confirm_consequential: bool,
    pub excluded_apps: Vec<String>,
    pub aliases: std::collections::BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            microphone: String::new(),
            threshold: 0.43,
            silence: 0.85,
            gain: 1.0,
            accuracy: true,
            secondary_cursor: true,
            preview: true,
            hands_free: true,
            autopilot: true,
            three_word_steering: true,
            show_notch: true,
            notch_bottom: false,
            show_overlay: true,
            thought_preglide: true,
            set_of_mark: true,
            confirm_consequential: true,
            excluded_apps: crate::gate::default_excluded_apps(),
            aliases: Default::default(),
            voice_model: if crate::cohere::installed() {
                "Cohere2Nano"
            } else {
                "base"
            }
            .into(),
            context_correction: true,
            vocabulary: String::new(),
        }
    }
}

impl Settings {
    pub fn phrase(text: &str) -> String {
        text.trim()
            .trim_end_matches(['.', '!', '?'])
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }

    pub fn correct(&self, text: &str) -> String {
        self.aliases
            .get(&Self::phrase(text))
            .cloned()
            .unwrap_or_else(|| text.to_owned())
    }

    fn path() -> Option<PathBuf> {
        Some(
            PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
                .join("BungieJumpRust")
                .join("audio.json"),
        )
    }

    pub fn load() -> Self {
        let mut cfg = Self::default();
        let Some(bytes) = Self::path().and_then(|p| std::fs::read(p).ok()) else {
            return cfg;
        };
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return cfg;
        };
        cfg.microphone = v["microphone"].as_str().unwrap_or("").into();
        cfg.threshold = (v["threshold"].as_f64().unwrap_or(0.43) as f32).clamp(0.20, 0.85);
        cfg.silence = (v["silence"].as_f64().unwrap_or(0.85) as f32).clamp(0.3, 1.6);
        cfg.gain = (v["gain"].as_f64().unwrap_or(1.0) as f32).clamp(0.5, 4.0);
        cfg.aliases = serde_json::from_value(v["aliases"].clone()).unwrap_or_default();
        cfg.hands_free = v["hands_free"].as_bool().unwrap_or(true);
        cfg.vocabulary = v["vocabulary"].as_str().unwrap_or_default().to_owned();
        cfg.context_correction = v["context_correction"].as_bool().unwrap_or(true);
        if let Some(m) = v["voice_model"].as_str() {
            cfg.voice_model = m.into();
        } else if v["cohere"] == false {
            cfg.voice_model = "base".into();
        }
        if cfg.voice_model != "base"
            && !(crate::cohere::runtime()
                && crate::packs::find(&cfg.voice_model)
                    .and_then(|p| p.path())
                    .is_some())
        {
            cfg.voice_model = "base".into();
        }
        cfg.accuracy = v["accuracy"].as_bool().unwrap_or(true);
        cfg.secondary_cursor = v["secondary_cursor"].as_bool().unwrap_or(true);
        cfg.preview = v["preview"].as_bool().unwrap_or(true);
        cfg.autopilot = v["autopilot"].as_bool().unwrap_or(true);
        cfg.three_word_steering = v["three_word_steering"].as_bool().unwrap_or(true);
        cfg.show_notch = v["show_notch"].as_bool().unwrap_or(true);
        cfg.notch_bottom = v["notch_bottom"].as_bool().unwrap_or(false);
        cfg.show_overlay = v["show_overlay"].as_bool().unwrap_or(true);
        cfg.thought_preglide = v["thought_preglide"].as_bool().unwrap_or(true);
        cfg.set_of_mark = v["set_of_mark"].as_bool().unwrap_or(true);
        cfg.confirm_consequential = v["confirm_consequential"].as_bool().unwrap_or(true);
        if let Ok(ex) = serde_json::from_value::<Vec<String>>(v["excluded_apps"].clone()) {
            if !ex.is_empty() {
                cfg.excluded_apps = ex;
            }
        }
        cfg
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path().context("No local application data directory")?;
        std::fs::create_dir_all(path.parent().context("No settings directory")?)?;
        let settings = serde_json::json!({
            "aliases": self.aliases,
            "hands_free": self.hands_free,
            "voice_model": self.voice_model,
            "vocabulary":self.vocabulary,
            "context_correction":self.context_correction,
            "microphone": self.microphone,
            "threshold": self.threshold,
            "silence": self.silence,
            "gain": self.gain,
            "accuracy":self.accuracy,
            "secondary_cursor":self.secondary_cursor,
            "preview": self.preview,
            "autopilot": self.autopilot,
            "three_word_steering": self.three_word_steering,
            "show_notch": self.show_notch,
            "notch_bottom": self.notch_bottom,
            "show_overlay": self.show_overlay,
            "thought_preglide": self.thought_preglide,
            "set_of_mark": self.set_of_mark,
            "confirm_consequential": self.confirm_consequential,
            "excluded_apps": self.excluded_apps,
        });
        std::fs::write(path, settings.to_string())?;
        Ok(())
    }
}

pub enum Event {
    Ready(String),
    Meter(f32, bool, bool),
    Preview(String),
    Steer(SteerDecision),
    Final(String, Option<String>, u128, bool),
    Error(String),
    Closed,
}

fn asset(path: PathBuf) -> Result<String> {
    ensure!(
        path.is_file(),
        "Missing {}. Run setup.ps1 to install the voice pack.",
        path.display()
    );
    Ok(path.to_string_lossy().into_owned())
}

enum Decoder {
    Moon(OfflineRecognizer),
    Cohere(crate::cohere::Cohere),
}

struct Engine {
    asr: Decoder,
    check: Option<Decoder>,
    vad: VoiceActivityDetector,
}

impl Engine {
    fn load(cfg: &Settings) -> Result<Self> {
        let moon = || -> Result<Decoder> {
            let base = models().join(BASE);
            let mut config = OfflineRecognizerConfig::default();
            let model = &mut config.model_config;
            model.moonshine.preprocessor = Some(asset(base.join("preprocess.onnx"))?);
            model.moonshine.encoder = Some(asset(base.join("encode.int8.onnx"))?);
            model.moonshine.uncached_decoder = Some(asset(base.join("uncached_decode.int8.onnx"))?);
            model.moonshine.cached_decoder = Some(asset(base.join("cached_decode.int8.onnx"))?);
            model.tokens = Some(asset(base.join("tokens.txt"))?);
            model.provider = Some("cpu".into());
            model.num_threads = 4;
            Ok(Decoder::Moon(
                OfflineRecognizer::create(&config).context("Moonshine model could not load")?,
            ))
        };
        let asr = if cfg.voice_model == "base" {
            moon()?
        } else {
            let spec = crate::packs::find(&cfg.voice_model)
                .context("Select a valid speech model in Voice & Safety")?;
            Decoder::Cohere(crate::cohere::Cohere::open(spec).with_context(|| {
                format!(
                    "Cannot load {}. Select Moonshine Base or install the model in Voice & Safety.",
                    spec.label
                )
            })?)
        };
        let mut vc = VadModelConfig::default();
        vc.silero_vad.model = Some(asset(models().join("silero_vad.onnx"))?);
        vc.silero_vad.threshold = cfg.threshold;
        vc.silero_vad.window_size = FRAME as i32;
        vc.silero_vad.min_silence_duration = cfg.silence;
        vc.silero_vad.min_speech_duration = 0.16;
        vc.silero_vad.max_speech_duration = 18.0;
        vc.sample_rate = RATE as i32;
        vc.num_threads = 1;
        vc.provider = Some("cpu".into());
        let vad =
            VoiceActivityDetector::create(&vc, 40.0).context("Silero model could not load")?;

        let check = if cfg.accuracy {
            match &asr {
                Decoder::Cohere(c)
                    if matches!(
                        c.model.id,
                        "Cohere2Nano" | "Cohere2Q6" | "Cohere2Q8" | "Moonshine"
                    ) =>
                {
                    moon().ok()
                }
                Decoder::Moon(_) if crate::cohere::installed() => {
                    crate::cohere::Cohere::open(&crate::packs::PACKS[0])
                        .ok()
                        .map(Decoder::Cohere)
                }
                _ => None,
            }
        } else {
            None
        };
        Ok(Self { asr, vad, check })
    }

    fn name(&self) -> &'static str {
        match &self.asr {
            Decoder::Moon(_) => "Moonshine Base",
            Decoder::Cohere(c) => c.model.label,
        }
    }

    fn decode(&mut self, data: &[f32]) -> Result<String> {
        if let Some(quick) = &mut self.check {
            if matches!(&self.asr,Decoder::Cohere(c) if c.model.size_bytes()>1_000_000_000) {
                return quick.decode(data);
            }
        }
        self.asr.decode(data)
    }
    fn final_text(&mut self, data: &[f32]) -> Result<(String, Option<String>)> {
        let cleaned = level_voice(data);
        let main = self.asr.decode(&cleaned);
        let alternate = self
            .check
            .as_mut()
            .and_then(|d| d.decode(&cleaned).ok())
            .filter(|s| !s.trim().is_empty());
        match main {
            Ok(s) if !s.trim().is_empty() => Ok((s, alternate)),
            Ok(_) => Ok((alternate.unwrap_or_default(), None)),
            Err(e) => alternate.map(|a| (a, None)).ok_or(e),
        }
    }
}
fn level_voice(data: &[f32]) -> Vec<f32> {
    let peak = data.iter().fold(0f32, |p, x| p.max(x.abs()));
    let gain = if peak > 0.002 {
        (0.55 / peak).clamp(1., 4.)
    } else {
        1.
    };
    data.iter().map(|x| x * gain).collect()
}
impl Decoder {
    fn decode(&mut self, data: &[f32]) -> Result<String> {
        let asr = match self {
            Decoder::Moon(r) => r,
            Decoder::Cohere(c) => return c.decode(data),
        };
        let stream = asr.create_stream();
        stream.accept_waveform(RATE as i32, data);
        asr.decode(&stream);
        Ok(stream
            .get_result()
            .map(|r| r.text.trim().to_owned())
            .unwrap_or_default())
    }
}

pub fn smoke(wav: Option<&str>, model: Option<&str>, compare: bool) -> Result<()> {
    let mut engine = Engine::load(&Settings {
        accuracy: compare,
        voice_model: model
            .map(str::to_owned)
            .unwrap_or_else(|| Settings::load().voice_model),
        ..Default::default()
    })?;
    println!("Engine: {}", engine.name());
    let path = wav
        .map(PathBuf::from)
        .unwrap_or_else(|| models().join(BASE).join("test_wavs/0.wav"));
    let wave = Wave::read(&asset(path)?).context("Failed to read WAV")?;
    let mut resampler = audio::Sampler::new(wave.sample_rate() as u32);
    let mut pcm = vec![];
    for &x in wave.samples() {
        resampler.push(x, &mut pcm);
    }
    pcm.extend(vec![0.0; RATE]);
    let mut words = 0;
    for frame in pcm.chunks(FRAME) {
        engine.vad.accept_waveform(frame);
        while let Some(part) = engine.vad.front() {
            let (text, other) = engine.final_text(part.samples())?;
            if compare {
                let other = other.context("Second decoder unavailable")?;
                println!("Alternative: {other} (agree={})", agree(&text, &other));
            }
            words += text.split_whitespace().count();
            println!("{text}");
            engine.vad.pop();
        }
    }
    engine.vad.flush();
    while let Some(part) = engine.vad.front() {
        let (text, other) = engine.final_text(part.samples())?;
        if compare {
            let other = other.context("Second decoder unavailable")?;
            println!("Alternative: {other} (agree={})", agree(&text, &other));
        }
        words += text.split_whitespace().count();
        println!("{text}");
        engine.vad.pop();
    }
    ensure!(words > 0, "No transcript from the test WAV");
    Ok(())
}

pub fn listen(cfg: Settings, stop: Arc<AtomicBool>, tx: &Sender<Event>) -> Result<()> {
    let mut engine = Engine::load(&cfg)?;
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let capture = audio::open(&cfg.microphone)?;
    tx.send(Event::Ready(format!(
        "{} | {}",
        if engine.check.is_some() {
            format!("{} + second opinion", engine.name())
        } else {
            engine.name().into()
        },
        capture.description
    )))?;
    let mut steerer = IncrementalWordSteerer::new(3);
    let mut queue = VecDeque::new();
    let mut history = VecDeque::<f32>::with_capacity(22 * RATE);
    let mut seen = 0usize;
    let mut onset = None;
    let mut last_preview = 0;
    let mut last_input = Instant::now();
    let mut meter = Instant::now();
    let mut peak = 0.0_f32;

    while !stop.load(Ordering::Acquire) {
        ensure!(
            !capture.failed.load(Ordering::Acquire),
            "Audio interrupted or overloaded. Reselect your mic or turn off live previews."
        );
        let batch = match capture.rx.recv_timeout(Duration::from_millis(80)) {
            Ok(pcm) => pcm,
            Err(RecvTimeoutError::Timeout) if last_input.elapsed().as_secs() < 5 => continue,
            Err(_) => anyhow::bail!("No audio arriving from the selected input"),
        };
        last_input = Instant::now();
        queue.extend(batch.into_iter().map(|x| (x * cfg.gain).clamp(-1.0, 1.0)));
        while queue.len() >= FRAME {
            if stop.load(Ordering::Acquire) {
                break;
            }
            let frame: Vec<_> = queue.drain(..FRAME).collect();
            for &x in &frame {
                peak = peak.max(x.abs());
            }
            history.extend(frame.iter().copied());
            seen += FRAME;
            if history.len() > 21 * RATE {
                history.drain(..FRAME);
            }
            let offset = seen - history.len();
            engine.vad.accept_waveform(&frame);
            let speaking = engine.vad.detected();
            if meter.elapsed().as_millis() >= 65 {
                tx.send(Event::Meter(peak, speaking, peak >= 0.995))?;
                peak = 0.0;
                meter = Instant::now();
            }

            // Completed VAD utterance (250ms pre-pad, 120ms post-pad)
            while let Some(part) = engine.vad.front() {
                let start = part.start().max(0) as usize;
                let from = start.saturating_sub(RATE / 4).max(offset);
                let to = (start + part.samples().len() + RATE * 12 / 100).min(seen);
                let pcm = if from < to && start >= offset {
                    history
                        .range(from - offset..to - offset)
                        .copied()
                        .collect::<Vec<_>>()
                } else {
                    part.samples().to_vec()
                };
                engine.vad.pop();
                onset = None;
                let began = Instant::now();
                let (text, alt) = engine.final_text(&pcm)?;
                if !text.is_empty() {
                    if !cfg.accuracy && !stop.load(Ordering::Acquire) {
                        let _ = tx.send(Event::Steer(steerer.finalize(&cfg.correct(&text))));
                    }
                    tx.send(Event::Final(
                        text,
                        alt,
                        began.elapsed().as_millis(),
                        cfg.accuracy && !stop.load(Ordering::Acquire),
                    ))?;
                }
                steerer.reset();
            }

            // Live mid-utterance preview & 3-word steering (~450ms cadence!)
            if speaking && (cfg.preview || cfg.three_word_steering) {
                let begin = *onset.get_or_insert_with(|| {
                    last_preview = seen;
                    seen.saturating_sub(RATE / 2)
                });
                if seen - last_preview >= RATE * (if cfg.accuracy { 75 } else { 45 }) / 100
                    && seen - begin < 12 * RATE
                {
                    last_preview = seen;
                    let clip: Vec<_> = history
                        .range(begin.saturating_sub(offset)..)
                        .copied()
                        .collect();
                    let text = engine.decode(&clip)?;
                    if !text.is_empty() {
                        let _ = tx.send(Event::Preview(text.clone()));
                        if cfg.three_word_steering
                            && (!cfg.accuracy
                                || crate::steer::classify_speech_signal(&text)
                                    == crate::steer::SteerSignal::Stop)
                        {
                            let dec = steerer.on_partial(&text, false);
                            if !matches!(dec, SteerDecision::None) {
                                let _ = tx.send(Event::Steer(dec));
                            }
                        }
                    }
                }
            } else if !speaking {
                onset = None;
            }
        }
    }

    drop(capture.stream);
    for batch in capture.rx.try_iter() {
        queue.extend(batch.into_iter().map(|x| (x * cfg.gain).clamp(-1., 1.)));
    }
    for chunk in queue.make_contiguous().chunks(FRAME) {
        engine.vad.accept_waveform(chunk);
    }
    engine.vad.flush();
    while let Some(part) = engine.vad.front() {
        let began = Instant::now();
        let (text, alt) = engine.final_text(part.samples())?;
        engine.vad.pop();
        if !text.is_empty() {
            tx.send(Event::Final(text, alt, began.elapsed().as_millis(), false))?;
        }
    }
    Ok(())
}

pub fn agree(a: &str, b: &str) -> bool {
    let normalize = |s: &str| {
        Settings::phrase(s)
            .split_whitespace()
            .map(|t| t.trim_end_matches(','))
            .collect::<Vec<_>>()
            .join(" ")
    };
    if a.to_ascii_lowercase().starts_with("type ") || b.to_ascii_lowercase().starts_with("type ") {
        return a == b;
    }
    normalize(a) == normalize(b)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn agreement_preserves_meaning() {
        assert!(agree("Open YouTube.", "open youtube"));
        assert!(!agree("Click Save", "Click Send"));
        assert!(!agree("Type hello.", "Type hello"));
        assert!(!agree("Open file 13", "Open file 30"));
    }
    #[test]
    fn quiet_audio_has_bounded_gain() {
        assert_eq!(level_voice(&[0.01, -0.01]), [0.04, -0.04]);
        assert_eq!(level_voice(&[0., 0.]), [0., 0.]);
        assert_eq!(level_voice(&[0.95, -0.7]), [0.95, -0.7]);
    }
}
