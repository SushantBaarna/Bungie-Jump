//! Pinned GGUF voice model packs and upstream transcribe.cpp runtime installer.
//! Each weight file is verified by exact length and SHA-256 and carries its own model license.
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::Duration,
};

pub const RUNTIME_URL: &str = "https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0/transcribe-native-0.6.0-windows-x86_64-cpu-vulkan.tar.gz";
pub const RUNTIME_SHA256: &str = "d30604227513b5b6545544940806379b5d4e2349efd47265d4db6611cdab453f";
const RUNTIME_MAX_BYTES: u64 = 128 * 1024 * 1024;
pub struct Pack {
    pub id: &'static str,
    pub label: &'static str,
    pub file: &'static str,
    url: &'static str,
    size: u64,
    hash: &'static str,
}
pub static PACKS:&[Pack]=&[
Pack{id:"Cohere2Nano",label:"Cohere 2 Nano",file:"cohere-transcribe-2.0-nano-Q4_K_M.gguf",url:"https://huggingface.co/handy-computer/cohere-transcribe-2.0-nano-gguf/resolve/e964315c3683c5c767418452ccce0819f455ac11/cohere-transcribe-2.0-nano-Q4_K_M.gguf",size:334728224,hash:"96685bb54510d43e6cd7c729d02931a232466721cc4de3cec5d5d4f3438bcf81"},
Pack{id:"Moonshine",label:"Moonshine Medium (English)",file:"moonshine-streaming-medium-Q8_0.gguf",url:"https://huggingface.co/handy-computer/moonshine-streaming-medium-gguf/resolve/56302cde2ae162d1357a833d91775bcd06e91e1b/moonshine-streaming-medium-Q8_0.gguf",size:295793568,hash:"f7c9564249b508f6012927ec4f9e536087da53a7047f858ca9975bea5f75299e"},
Pack{id:"GigaAm",label:"GigaAM v4",file:"gigaam-v4-e2e-rnnt-Q8_0.gguf",url:"https://huggingface.co/handy-computer/gigaam-v4-e2e-rnnt-gguf/resolve/442d9ac7b0e71f6db48ad8021600a51bf48509c8/gigaam-v4-e2e-rnnt-Q8_0.gguf",size:255076352,hash:"debd6179b9948beba5c60c0944285e577f732610dd50dee1233884e4b46e3e29"},
Pack{id:"WhisperUrdu",label:"Whisper Small (Urdu)",file:"whisper-small-Q5_K_M.gguf",url:"https://huggingface.co/handy-computer/whisper-small-gguf/resolve/4afdc7942ecf1997f359deae48a63506b062eac4/whisper-small-Q5_K_M.gguf",size:193749056,hash:"326cd00c3e7217c751667c7c1600eaf7e0de174e186ca2c16b4bf590251c3c3b"},
Pack{id:"Cohere2Q6",label:"Cohere 2 Q6",file:"cohere-transcribe-2.0-Q6_K.gguf",url:"https://huggingface.co/handy-computer/cohere-transcribe-2.0-gguf/resolve/c5ee570b152bafdede71a08da15a10526d889209/cohere-transcribe-2.0-Q6_K.gguf",size:1838045568,hash:"917dce43b6fa76512bb33d1beb80b67e626e578b0fb7791639bf3de2ffb08f09"},
Pack{id:"Cohere2Q8",label:"Cohere 2 Q8",file:"cohere-transcribe-2.0-Q8_0.gguf",url:"https://huggingface.co/handy-computer/cohere-transcribe-2.0-gguf/resolve/c5ee570b152bafdede71a08da15a10526d889209/cohere-transcribe-2.0-Q8_0.gguf",size:2352361856,hash:"5541edf296d1c2eac72aa299d653ad750dc1161c8986e1a3df560c3f1507d9ca"},
Pack{id:"IndicFlexBengali",label:"Indic Flex (Bengali)",file:"indic-transcribe-flex-Q8_0.gguf",url:"https://huggingface.co/paribompally/indic-transcribe-flex-gguf/resolve/63c619e5b16cca525294143a679a5a74b3c8f5b9/indic-transcribe-flex-Q8_0.gguf",size:1410453952,hash:"1084edcfe3abc21c413ae956580d761f844baf4d687d385c94b09a54fe57e2ab"},
Pack{id:"WhisperTurkish",label:"Whisper Medium (Turkish)",file:"whisper-medium-Q8_0.gguf",url:"https://huggingface.co/ZannCudo/whisper-medium-gguf/resolve/434f24bd8df082dee0e43dd445f97c51af41b607/whisper-medium-Q8_0.gguf",size:831538144,hash:"09e6a65e7de377aa5b10bae24608bc6f8ca2ed04b3993ef10d4a02bcd9a82adf"},
Pack{id:"WhisperBengali",label:"Whisper Medium (Bengali)",file:"bengali-whisper-medium-Q5_K_M.gguf",url:"https://huggingface.co/omnixima/bengaliai-whisper-medium-gguf/resolve/a14de0c3232eafdbea1180b49aff0de7e63c1d0c/bengali-whisper-medium-Q5_K_M.gguf",size:582392928,hash:"50da164da9e0e1f222ac575cc0b478aad2857dc947d2acb8926b05b11fa2d9db"},
Pack{id:"Qwen3Asr",label:"Qwen3-ASR 0.6B",file:"Qwen3-ASR-0.6B-Q4_K_M.gguf",url:"https://huggingface.co/handy-computer/Qwen3-ASR-0.6B-gguf/resolve/7e7c69a577fa2725dfedbe34b5e999336e30a19b/Qwen3-ASR-0.6B-Q4_K_M.gguf",size:589560480,hash:"5b58f32a58ffa2c8783e0b0963485623e286e6272d953dfc9e28bc3447dee0c0"},
Pack{id:"ParakeetUltra",label:"Parakeet Ultra",file:"parakeet-ultra-Q4_K_M.gguf",url:"https://huggingface.co/handy-computer/parakeet-ultra-gguf/resolve/a1539be1b849ea7463b88343e5277b373d0c4ea9/parakeet-ultra-Q4_K_M.gguf",size:486280096,hash:"c69b7a5f9071a7afd8a1818ef7ae542c386c4b01ed0cac380c19a99947646bf9"},
];
pub fn find(id: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|p| p.id.eq_ignore_ascii_case(id))
}
pub fn label(id: &str) -> &'static str {
    find(id).map_or("Moonshine Base (English)", |p| p.label)
}
impl Pack {
    pub fn size_bytes(&self) -> u64 {
        self.size
    }
    fn local(&self) -> PathBuf {
        crate::speech::models().join("voice").join(self.file)
    }
    pub fn path(&self) -> Option<PathBuf> {
        [self.local(), crate::cohere::runtime_dir().join(self.file)]
            .into_iter()
            .find(|p| p.metadata().is_ok_and(|m| m.len() == self.size))
    }
    fn verify(
        &self,
        r: impl Read,
        mut out: impl Write,
        mut progress: impl FnMut(u64),
    ) -> Result<()> {
        let mut input = r.take(self.size + 1);
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0;
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            hash.update(&buf[..n]);
            total += n as u64;
            progress(total);
        }
        ensure!(
            total == self.size
                && hash
                    .finalize()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
                    == self.hash,
            "Incomplete or incorrect voice file. Nothing installed."
        );
        Ok(())
    }
    pub fn install(&self, progress: impl FnMut(u64)) -> Result<()> {
        if !crate::cohere::runtime() {
            install_runtime(|_| {})?;
        }
        if let Some(path) = self.path() {
            return self.verify(fs::File::open(path)?, std::io::sink(), progress);
        }
        let dest = self.local();
        fs::create_dir_all(dest.parent().unwrap())?;
        ensure!(
            !dest.exists(),
            "Existing file has an unexpected size. Check {}",
            dest.display()
        );
        let response = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(12))
            .timeout_read(Duration::from_secs(90))
            .build()
            .get(self.url)
            .call()
            .context("Cannot download voice model from Hugging Face")?;
        let tmp = dest.with_extension(format!("{}.part", std::process::id()));
        let mut file = fs::File::create_new(&tmp)?;
        let result = self
            .verify(response.into_reader(), &mut file, progress)
            .and_then(|_| Ok(file.sync_all()?));
        drop(file);
        let result = result.and_then(|_| Ok(fs::rename(&tmp, &dest)?));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

fn is_safe_archive_entry(entry: &str) -> bool {
    let e = entry.trim();
    if e.is_empty() || e.starts_with('/') || e.starts_with('\\') || e.contains(':') || e.contains('\\') {
        return false;
    }
    !e.split('/').any(|seg| seg == "..")
}

fn collect_dlls(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_dlls(&path, out)?;
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
        {
            out.push(path);
        }
    }
    Ok(())
}

pub fn install_runtime(mut progress: impl FnMut(u64)) -> Result<()> {
    if crate::cohere::runtime() {
        return Ok(());
    }
    let dest_dir = crate::cohere::runtime_dir();
    fs::create_dir_all(&dest_dir)?;

    let pid = std::process::id();
    let archive = dest_dir.join(format!("transcribe-runtime-{pid}.tar.gz.part"));
    let extract_dir = dest_dir.join(format!(".extract-{pid}"));

    let outcome = (|| -> Result<()> {
        let response = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(120))
            .build()
            .get(RUNTIME_URL)
            .call()
            .context("Cannot download transcribe.cpp runtime from GitHub")?;

        let mut reader = response.into_reader().take(RUNTIME_MAX_BYTES + 1);
        let mut file = fs::File::create(&archive)?;
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0u64;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            ensure!(
                total <= RUNTIME_MAX_BYTES,
                "Voice runtime archive exceeded maximum expected size."
            );
            file.write_all(&buf[..n])?;
            hash.update(&buf[..n]);
            progress(total);
        }
        file.sync_all()?;
        drop(file);

        let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        ensure!(
            digest == RUNTIME_SHA256,
            "transcribe.cpp runtime checksum mismatch. Nothing installed."
        );

        let list = Command::new("tar.exe")
            .arg("-tzf")
            .arg(&archive)
            .creation_flags(0x08000000)
            .output()
            .context("Failed to inspect runtime archive with tar.exe")?;
        ensure!(list.status.success(), "Voice runtime archive is invalid.");
        let listing = String::from_utf8_lossy(&list.stdout);
        for line in listing.lines().filter(|l| !l.trim().is_empty()) {
            ensure!(
                is_safe_archive_entry(line),
                "Rejected unsafe archive path in voice runtime: {line}"
            );
        }

        fs::create_dir_all(&extract_dir)?;
        let extract = Command::new("tar.exe")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&extract_dir)
            .creation_flags(0x08000000)
            .output()
            .context("Failed to extract runtime archive with tar.exe")?;
        ensure!(
            extract.status.success(),
            "Could not extract transcribe.cpp runtime archive."
        );

        let mut dlls = Vec::new();
        collect_dlls(&extract_dir, &mut dlls)?;
        ensure!(
            !dlls.is_empty(),
            "No DLL files found inside transcribe.cpp runtime archive."
        );
        for dll in dlls {
            if let Some(name) = dll.file_name() {
                let target = dest_dir.join(name);
                if target.exists() {
                    let _ = fs::remove_file(&target);
                }
                if fs::rename(&dll, &target).is_err() {
                    fs::copy(&dll, &target)?;
                }
            }
        }
        ensure!(
            crate::cohere::runtime(),
            "transcribe.dll missing after extracting transcribe.cpp runtime."
        );
        Ok(())
    })();

    let _ = fs::remove_file(&archive);
    let _ = fs::remove_dir_all(&extract_dir);
    outcome
}
#[derive(Default)]
pub struct Manager {
    rx: Option<mpsc::Receiver<Result<u64, String>>>,
    status: String,
    choice: String,
    bytes: u64,
}
impl Manager {
    pub fn ui(&mut self, ui: &mut eframe::egui::Ui, cfg: &mut crate::speech::Settings) {
        use crate::theme;
        use eframe::egui::{self, CornerRadius, Margin, Vec2};
        let mut finished = false;
        if let Some(rx) = &self.rx {
            for update in rx.try_iter() {
                match update {
                    Ok(0) => {
                        finished = true;
                        self.status = "Verified. Select the model above to use it.".into();
                    }
                    Ok(n) => self.bytes = n,
                    Err(e) => {
                        finished = true;
                        self.status = e;
                    }
                }
            }
        }
        if finished {
            self.rx = None;
        }
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(110.0, 24.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.label(theme::semibold("Speech model", 12.5, theme::TEXT_SECONDARY));
                },
            );
            egui::ComboBox::from_id_salt("speech_model_combo")
                .width(290.0)
                .selected_text(label(&cfg.voice_model))
                .show_ui(ui, |ui| {
                    changed |= ui
                        .selectable_value(
                            &mut cfg.voice_model,
                            "base".into(),
                            "Moonshine Base (English)",
                        )
                        .changed();
                    for p in PACKS
                        .iter()
                        .filter(|p| crate::cohere::runtime() && p.path().is_some())
                    {
                        changed |= ui
                            .selectable_value(&mut cfg.voice_model, p.id.into(), p.label)
                            .changed();
                    }
                });
        });
        if changed {
            self.status = cfg
                .save()
                .err()
                .map_or_else(|| "Speech model saved.".into(), |e| e.to_string());
        }
        egui::CollapsingHeader::new(theme::semibold(
            "Download Additional Voice Models",
            12.5,
            theme::TEXT_SECONDARY,
        ))
        .default_open(false)
        .show(ui, |ui| {
            ui.add_space(4.0);
            if self.choice.is_empty() {
                self.choice = "Cohere2Q6".into();
            }
            theme::card_styled(
                ui,
                theme::BG_SURFACE_ALT,
                theme::BORDER_SUBTLE,
                Margin::symmetric(12, 10),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.label(theme::body(
                        "Try Cohere 2 Q6 for maximum accuracy, Moonshine Medium for fast English, or Qwen3-ASR for multilingual audio.",
                        11.5,
                        theme::TEXT_MUTED,
                    ));
                    if !crate::cohere::runtime() {
                        ui.label(theme::body(
                            "First install also downloads the verified transcribe.cpp v0.6.0 CPU/Vulkan runtime (~17 MB) into models\\voice-runtime.",
                            11.0,
                            theme::TEXT_MUTED,
                        ));
                    }
                    let p = find(&self.choice).unwrap();
                    ui.horizontal_wrapped(|ui| {
                        ui.add_enabled_ui(self.rx.is_none(), |ui| {
                            egui::ComboBox::from_id_salt("voice-download")
                                .width(270.0)
                                .selected_text(format!(
                                    "{} ({} MB)",
                                    p.label,
                                    p.size / 1_048_576
                                ))
                                .show_ui(ui, |ui| {
                                    for pack in PACKS {
                                        ui.selectable_value(
                                            &mut self.choice,
                                            pack.id.into(),
                                            format!(
                                                "{}  ·  {} MB",
                                                pack.label,
                                                pack.size / 1_048_576
                                            ),
                                        );
                                    }
                                });
                        });
                        ui.hyperlink_to(
                            theme::body("Model card & license", 12.0, theme::ACCENT),
                            p.url.split("/resolve/").next().unwrap(),
                        );
                    });

                    if self.rx.is_some() {
                        let frac = (self.bytes as f32 / p.size as f32).clamp(0.0, 1.0);
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .fill(theme::ACCENT)
                                .corner_radius(CornerRadius::same(6))
                                .show_percentage(),
                        );
                    } else {
                        let btn_text = if p.path().is_some() {
                            "Verify Installed Model".to_owned()
                        } else {
                            format!("Download & Verify ({} MB)", p.size / 1_048_576)
                        };
                        if theme::secondary_button(ui, &btn_text, true).clicked() {
                            let (tx, rx) = mpsc::channel();
                            self.rx = Some(rx);
                            self.bytes = 0;
                            self.status.clear();
                            std::thread::spawn(move || {
                                let mut last = 0;
                                let r = p.install(|n| {
                                    if n - last >= 1_048_576 {
                                        last = n;
                                        let _ = tx.send(Ok(n));
                                    }
                                });
                                let _ = tx.send(r.map(|_| 0).map_err(|e| format!("{e:#}")));
                            });
                        }
                    }
                },
            );
        });
        if !self.status.is_empty() {
            ui.label(theme::body(&self.status, 12.0, theme::ACCENT));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn files_are_pinned_and_corruption_is_rejected() {
        assert!(RUNTIME_URL.starts_with("https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0/"));
        assert_eq!(RUNTIME_SHA256.len(), 64);
        assert!(is_safe_archive_entry("bin/transcribe.dll"));
        assert!(!is_safe_archive_entry("../evil.dll"));
        assert!(!is_safe_archive_entry("/abs/path.dll"));
        assert!(!is_safe_archive_entry("C:/evil.dll"));
        for p in PACKS {
            assert!(p.url.ends_with(p.file) && p.hash.len() == 64 && !p.url.contains("/main/"));
        }
        assert!(PACKS[0]
            .verify(&b"bad"[..], std::io::sink(), |_| {})
            .is_err());
    }
}
