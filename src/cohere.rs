// C ABI bindings for handy-computer/transcribe.cpp (MIT License, Copyright (c) 2026 The transcribe.cpp authors).
// Header reference: https://github.com/handy-computer/transcribe.cpp/blob/v0.6.0/include/transcribe.h
use anyhow::{ensure, Context, Result};
use libloading::os::windows::Library;
use std::{
    ffi::{c_char, c_int, c_void, CStr, CString},
    path::PathBuf,
};
#[repr(C)]
pub struct TranscribeExt {
    pub size: u64,
    pub kind: u32,
}
#[repr(C)]
pub struct TranscribeModelLoadParams {
    pub struct_size: u64,
    pub backend: c_int,
    pub device: *mut c_void,
    pub no_mmap: bool,
    pub metadata_only: bool,
}
#[repr(C)]
pub struct TranscribeSessionParams {
    pub struct_size: u64,
    pub n_threads: c_int,
    pub kv_type: c_int,
    pub n_ctx: i32,
}
#[repr(C)]
pub struct TranscribeRunParams {
    pub struct_size: u64,
    pub task: c_int,
    pub timestamps: c_int,
    pub pnc: c_int,
    pub itn: c_int,
    pub diarize: c_int,
    pub language: *const c_char,
    pub target_language: *const c_char,
    pub keep_special_tags: bool,
    pub family: *const TranscribeExt,
    pub spec_k_drafts: i32,
    pub vocabulary: *const *const c_char,
    pub n_vocabulary: i32,
    pub prompt: *const c_char,
    pub prefix: *const c_char,
    pub transcript_style: c_int,
}
type FnOpen = unsafe extern "C" fn(
    *const c_char,
    *const TranscribeModelLoadParams,
    *const TranscribeSessionParams,
    *mut *mut c_void,
) -> c_int;
type FnClose = unsafe extern "C" fn(*mut c_void);
type FnRun =
    unsafe extern "C" fn(*mut c_void, *const f32, c_int, *const TranscribeRunParams) -> c_int;
type FnFullText = unsafe extern "C" fn(*mut c_void) -> *const c_char;

pub fn runtime_dir() -> PathBuf {
    crate::speech::models().join("voice-runtime")
}
pub fn runtime() -> bool {
    runtime_dir().join("transcribe.dll").is_file()
}
pub fn installed() -> bool {
    runtime() && crate::packs::PACKS[0].path().is_some()
}

pub struct Cohere {
    pub model: &'static crate::packs::Pack,
    _dll: Library,
    handle: *mut c_void,
    close: FnClose,
    run: FnRun,
    text: FnFullText,
    init: unsafe extern "C" fn(*mut TranscribeRunParams),
}
impl Drop for Cohere {
    fn drop(&mut self) {
        unsafe { (self.close)(self.handle) }
    }
}
impl Cohere {
    pub fn open(spec: &'static crate::packs::Pack) -> Result<Self> {
        let dir_path = runtime_dir();
        let folder = dir_path.canonicalize()?;
        let path = spec
            .path()
            .context("Missing model. Download it in Voice & Safety.")?;
        let model = CString::new(path.to_string_lossy().as_bytes())?;
        let dir = CString::new(dir_path.to_string_lossy().as_bytes())?;
        unsafe {
            // Search only the DLL folder and System32 for native dependencies.
            let dll = Library::load_with_flags(folder.join("transcribe.dll"), 0x100 | 0x800)?;
            let size: unsafe extern "C" fn(i32) -> usize =
                *dll.get(b"transcribe_abi_struct_size\0")?;
            for (id, ours) in [
                std::mem::size_of::<TranscribeModelLoadParams>(),
                std::mem::size_of::<TranscribeSessionParams>(),
                std::mem::size_of::<TranscribeRunParams>(),
            ]
            .into_iter()
            .enumerate()
            {
                ensure!(
                    size(id as i32) == ours,
                    "Incompatible transcribe.dll structure {id}"
                );
            }
            let backends: unsafe extern "C" fn(*const c_char) -> i32 =
                *dll.get(b"transcribe_init_backends\0")?;
            let load: unsafe extern "C" fn(*mut TranscribeModelLoadParams) =
                *dll.get(b"transcribe_model_load_params_init\0")?;
            let session: unsafe extern "C" fn(*mut TranscribeSessionParams) =
                *dll.get(b"transcribe_session_params_init\0")?;
            let open: FnOpen = *dll.get(b"transcribe_open\0")?;
            let close = *dll.get::<FnClose>(b"transcribe_close\0")?;
            let run = *dll.get::<FnRun>(b"transcribe_run\0")?;
            let text = *dll.get::<FnFullText>(b"transcribe_full_text\0")?;
            let init = *dll.get::<unsafe extern "C" fn(*mut TranscribeRunParams)>(
                b"transcribe_run_params_init\0",
            )?;
            backends(dir.as_ptr());
            let mut params = std::mem::zeroed();
            let mut cfg = std::mem::zeroed();
            load(&mut params);
            session(&mut cfg);
            params.backend = 1;
            cfg.n_threads = 6;
            let mut handle = std::ptr::null_mut();
            let rc = open(model.as_ptr(), &params, &cfg, &mut handle);
            ensure!(
                rc == 0 && !handle.is_null(),
                "Voice model load failed ({rc})"
            );
            Ok(Self {
                model: spec,
                _dll: dll,
                handle,
                close,
                run,
                text,
                init,
            })
        }
    }
    pub fn decode(&mut self, samples: &[f32]) -> Result<String> {
        unsafe {
            let mut cfg = std::mem::zeroed();
            (self.init)(&mut cfg);
            cfg.language = match self.model.id {
                "WhisperUrdu" => c"ur".as_ptr(),
                "WhisperTurkish" => c"tr".as_ptr(),
                "WhisperBengali" => c"bn".as_ptr(),
                _ => std::ptr::null(),
            };
            let rc = (self.run)(
                self.handle,
                samples.as_ptr(),
                samples.len().try_into()?,
                &cfg,
            );
            ensure!(rc == 0, "Voice transcription failed ({rc})");
            let ptr = (self.text)(self.handle);
            let ptr = std::ptr::NonNull::new(ptr.cast_mut()).context("No text returned")?;
            Ok(CStr::from_ptr(ptr.as_ptr())
                .to_string_lossy()
                .trim()
                .to_owned())
        }
    }
}
