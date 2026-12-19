use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
#[cfg(feature = "real-whisper")]
use std::time::{Duration, Instant};

#[cfg(feature = "real-whisper")]
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::config::model::WhisperDevice;
use ju_core::shared::error::{JuError, JuResult};

#[cfg(feature = "onnx-asr")]
use super::kanaria_engine::KanariaEngine;
use crate::infra::storage::validate_existing_file_path;

#[cfg(feature = "real-whisper")]
const WHISPER_BASE_TIMEOUT: Duration = Duration::from_secs(30);

#[cfg(all(target_os = "windows", feature = "cuda"))]
fn preferred_cuda_device(model_size: u64) -> Option<i32> {
    const COMPUTE_CAPABILITY_MAJOR: i32 = 75; // cudaDevAttrComputeCapabilityMajor
    const MIN_COMPUTE_CAPABILITY_MAJOR: i32 = 7;
    const WORKSPACE_VRAM_BYTES: u64 = 1024 * 1024 * 1024;

    extern "system" {
        fn cudaGetDeviceCount(count: *mut i32) -> i32;
        fn cudaDeviceGetAttribute(value: *mut i32, attribute: i32, device: i32) -> i32;
        fn cudaSetDevice(device: i32) -> i32;
        fn cudaMemGetInfo(free: *mut usize, total: *mut usize) -> i32;
    }

    let mut count = 0;
    // CUDA returns an error if the driver is missing or unusable.
    if unsafe { cudaGetDeviceCount(&mut count) } != 0 {
        return None;
    }
    let required = model_size.saturating_add(WORKSPACE_VRAM_BYTES);
    (0..count)
        .filter_map(|device| {
            let mut capability = 0;
            if unsafe { cudaDeviceGetAttribute(&mut capability, COMPUTE_CAPABILITY_MAJOR, device) }
                != 0
                || capability < MIN_COMPUTE_CAPABILITY_MAJOR
            {
                return None;
            }
            let (mut free, mut total) = (0, 0);
            if unsafe { cudaSetDevice(device) } != 0
                || unsafe { cudaMemGetInfo(&mut free, &mut total) } != 0
                || (free as u64) < required
            {
                return None;
            }
            Some((device, free))
        })
        .max_by_key(|&(_, free)| free)
        .map(|(device, _)| device)
}

#[cfg(feature = "real-whisper")]
unsafe extern "C" fn whisper_deadline_reached(user_data: *mut std::ffi::c_void) -> bool {
    // The caller keeps the immutable deadline alive throughout the synchronous inference.
    Instant::now() >= unsafe { *user_data.cast::<Instant>() }
}

/// Normalizes a canonical filesystem path into a native path string acceptable by C/C++ `fopen`.
///
/// On Windows, `std::fs::canonicalize` produces `\\?\C:\...` verbatim prefixes, which some C/C++
/// loaders fail to open; stripping `\\?\` (and converting `\\?\UNC\...` to `\\...`) avoids that.
#[cfg_attr(not(feature = "real-whisper"), allow(dead_code))]
pub(crate) fn normalize_native_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(target_os = "windows")]
    {
        if let Some(unc_rest) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc_rest}");
        }
        if let Some(drive_rest) = raw.strip_prefix(r"\\?\") {
            return drive_rest.to_string();
        }
    }
    raw.into_owned()
}

/// Checks the first bytes of a model file so GGUF v3 files produce a clear, actionable error
/// instead of a generic `whisper.cpp` context creation failure.
#[cfg_attr(not(feature = "real-whisper"), allow(dead_code))]
pub(crate) fn inspect_model_header(path: &Path) -> JuResult<()> {
    let mut file = std::fs::File::open(path).map_err(|err| {
        JuError::InferenceError(format!("failed to open Whisper model file: {err}"))
    })?;
    let mut magic = [0u8; 4];
    let read_bytes = file.read(&mut magic).map_err(|err| {
        JuError::InferenceError(format!("failed to read Whisper model header: {err}"))
    })?;
    if read_bytes < 4 {
        return Err(JuError::InferenceError(
            "Whisper model file is too small or empty".to_string(),
        ));
    }
    if &magic == b"GGUF" {
        return Err(JuError::InferenceError(
            "selected file is GGUF v3 format, which whisper.cpp does not support directly; please select the GGML .bin model (e.g. ggml-model.bin)".to_string(),
        ));
    }
    Ok(())
}

/// Execution backend selected by a [`WhisperEngine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputeBackend {
    Cuda,
    Metal,
    Cpu,
    Mock,
}

/// Parameters controlling a single Whisper inference pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TranscriptionRequest {
    pub initial_prompt: Option<String>,
    pub language: Option<String>,
    pub translate: bool,
}

/// Result returned by [`WhisperEngine::infer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptionOutput {
    pub text: String,
    pub backend: ComputeBackend,
}

/// Abstraction over GGUF Whisper model loading and inference.
pub trait WhisperEngine: Send + Sync {
    fn set_device_preference(&mut self, _device: WhisperDevice) {}

    /// Validates and loads the GGUF model at `model_path`, keeping it resident.
    fn load_model(&mut self, model_path: &str) -> JuResult<ComputeBackend>;

    /// Reloads the currently configured model path from disk.
    fn reload_model(&mut self) -> JuResult<ComputeBackend>;

    /// Returns the canonical path of the currently loaded model, if any.
    fn loaded_model_path(&self) -> Option<&Path>;

    /// Returns the active compute backend for the currently loaded model, if any.
    fn active_backend(&self) -> Option<ComputeBackend>;

    /// Runs speech inference on 16kHz mono `f32` PCM samples.
    fn infer(
        &self,
        pcm_16khz_mono: &[f32],
        request: &TranscriptionRequest,
    ) -> JuResult<TranscriptionOutput>;

    /// Convenience helper for standard transcription (`translate = false`).
    fn transcribe(
        &self,
        pcm_16khz_mono: &[f32],
        initial_prompt: Option<&str>,
    ) -> JuResult<TranscriptionOutput> {
        self.infer(
            pcm_16khz_mono,
            &TranscriptionRequest {
                initial_prompt: initial_prompt.map(str::to_string),
                language: Some("ja".to_string()),
                translate: false,
            },
        )
    }

    /// Convenience helper for English translation (`translate = true`).
    fn translate_to_english(
        &self,
        pcm_16khz_mono: &[f32],
        initial_prompt: Option<&str>,
    ) -> JuResult<TranscriptionOutput> {
        self.infer(
            pcm_16khz_mono,
            &TranscriptionRequest {
                initial_prompt: initial_prompt.map(str::to_string),
                language: Some("ja".to_string()),
                translate: true,
            },
        )
    }
}

/// Production `whisper-rs` GGUF inference worker.
///
/// Actual native inference is gated behind the optional Cargo feature `real-whisper`
/// (with `cuda` / `metal` sub-features) so default builds and tests run without
/// native toolchain dependencies (`cmake`, `libclang`, CUDA SDK).
pub struct WhisperRsEngine {
    loaded_path: Option<PathBuf>,
    backend: Option<ComputeBackend>,
    device: WhisperDevice,
    #[cfg(feature = "onnx-asr")]
    kanaria: Option<KanariaEngine>,
    #[cfg(feature = "real-whisper")]
    context: Option<whisper_rs::WhisperContext>,
}

impl WhisperRsEngine {
    /// Creates a new [`WhisperRsEngine`] with no model loaded yet.
    pub fn new() -> Self {
        Self {
            loaded_path: None,
            backend: None,
            device: WhisperDevice::Auto,
            #[cfg(feature = "onnx-asr")]
            kanaria: None,
            #[cfg(feature = "real-whisper")]
            context: None,
        }
    }
}

impl Default for WhisperRsEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "real-whisper")]
impl WhisperRsEngine {
    fn preferred_gpu(model_path: &Path) -> Option<(ComputeBackend, i32)> {
        #[cfg(all(target_os = "windows", feature = "cuda"))]
        {
            let model_size = std::fs::metadata(model_path).ok()?.len();
            preferred_cuda_device(model_size).map(|device| (ComputeBackend::Cuda, device))
        }
        #[cfg(all(target_os = "macos", feature = "metal"))]
        {
            let _ = model_path;
            Some((ComputeBackend::Metal, 0))
        }
        #[cfg(not(any(
            all(target_os = "windows", feature = "cuda"),
            all(target_os = "macos", feature = "metal")
        )))]
        {
            let _ = model_path;
            None
        }
    }

    fn load_context_with_fallback(
        canonical_str: &str,
        gpu: Option<(ComputeBackend, i32)>,
    ) -> JuResult<(whisper_rs::WhisperContext, ComputeBackend)> {
        use whisper_rs::{WhisperContext, WhisperContextParameters};

        if let Some((gpu_backend, device_index)) = gpu {
            let mut gpu_params = WhisperContextParameters::default();
            gpu_params.use_gpu(true).gpu_device(device_index);
            if let Some(ctx) = WhisperContext::new_with_params(canonical_str, gpu_params)
                .ok()
                .filter(|ctx| ctx.create_state().is_ok())
            {
                return Ok((ctx, gpu_backend));
            }
        }

        let mut cpu_params = WhisperContextParameters::default();
        cpu_params.use_gpu(false);
        let ctx = WhisperContext::new_with_params(canonical_str, cpu_params).map_err(|err| {
            JuError::InferenceError(format!("failed to load Whisper GGUF model: {err}"))
        })?;
        Ok((ctx, ComputeBackend::Cpu))
    }
}

impl WhisperEngine for WhisperRsEngine {
    fn set_device_preference(&mut self, device: WhisperDevice) {
        self.device = device;
    }

    fn load_model(&mut self, model_path: &str) -> JuResult<ComputeBackend> {
        let canonical = validate_existing_file_path(model_path, "model_path")?;

        if canonical
            .file_name()
            .is_some_and(|name| name == "model.json")
        {
            #[cfg(feature = "onnx-asr")]
            {
                self.kanaria = Some(KanariaEngine::load(&canonical)?);
                #[cfg(feature = "real-whisper")]
                {
                    self.context = None;
                }
                self.loaded_path = Some(canonical);
                self.backend = Some(ComputeBackend::Cpu);
                return Ok(ComputeBackend::Cpu);
            }
            #[cfg(not(feature = "onnx-asr"))]
            return Err(JuError::InferenceError(
                "Kanaria を使用するには onnx-asr 対応ビルドが必要です".into(),
            ));
        }

        #[cfg(feature = "real-whisper")]
        {
            inspect_model_header(&canonical)?;
            let native_path = normalize_native_path(&canonical);
            let gpu = match self.device {
                WhisperDevice::Auto => Self::preferred_gpu(&canonical),
                WhisperDevice::Cpu => None,
            };
            let (ctx, backend) = Self::load_context_with_fallback(&native_path, gpu)?;
            #[cfg(feature = "onnx-asr")]
            {
                self.kanaria = None;
            }
            self.context = Some(ctx);
            self.loaded_path = Some(canonical);
            self.backend = Some(backend);
            Ok(backend)
        }

        #[cfg(not(feature = "real-whisper"))]
        {
            let _ = canonical;
            Err(JuError::InferenceError(
                "real-whisper feature is disabled; rebuild with --features real-whisper"
                    .to_string(),
            ))
        }
    }

    fn reload_model(&mut self) -> JuResult<ComputeBackend> {
        let path = self
            .loaded_path
            .as_ref()
            .and_then(|p| p.to_str())
            .map(str::to_string)
            .ok_or_else(|| JuError::InferenceError("no Whisper model loaded".to_string()))?;
        self.load_model(&path)
    }

    fn loaded_model_path(&self) -> Option<&Path> {
        self.loaded_path.as_deref()
    }

    fn active_backend(&self) -> Option<ComputeBackend> {
        self.backend
    }

    fn infer(
        &self,
        pcm_16khz_mono: &[f32],
        request: &TranscriptionRequest,
    ) -> JuResult<TranscriptionOutput> {
        if pcm_16khz_mono.is_empty() {
            return Err(JuError::AudioError(
                "cannot run inference on empty PCM buffer".to_string(),
            ));
        }

        #[cfg(feature = "onnx-asr")]
        if let Some(engine) = &self.kanaria {
            if request.translate || request.language.as_deref().is_some_and(|lang| lang != "ja") {
                return Err(JuError::InferenceError(
                    "Kanaria は日本語の文字起こしに対応します".into(),
                ));
            }
            return Ok(TranscriptionOutput {
                text: engine.transcribe(pcm_16khz_mono)?,
                backend: ComputeBackend::Cpu,
            });
        }

        #[cfg(feature = "real-whisper")]
        {
            use whisper_rs::{FullParams, SamplingStrategy};

            let ctx = self
                .context
                .as_ref()
                .ok_or_else(|| JuError::InferenceError("no Whisper model loaded".to_string()))?;
            let backend = self.backend.unwrap_or(ComputeBackend::Cpu);

            let mut state = ctx.create_state().map_err(|err| {
                JuError::InferenceError(format!("failed to create Whisper state: {err}"))
            })?;

            let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            params.set_translate(request.translate);
            params.set_language(request.language.as_deref());
            if let Some(prompt) = request.initial_prompt.as_deref() {
                params.set_initial_prompt(prompt);
            }
            params.set_print_special(false);
            params.set_print_progress(false);
            params.set_print_realtime(false);
            params.set_print_timestamps(false);

            let audio_duration = Duration::from_secs_f64(
                pcm_16khz_mono.len() as f64 / f64::from(TARGET_SAMPLE_RATE_HZ),
            );
            let deadline = Instant::now() + WHISPER_BASE_TIMEOUT + audio_duration;
            // whisper.cpp calls the callback synchronously and does not retain the deadline.
            unsafe {
                params.set_abort_callback(Some(whisper_deadline_reached));
                params
                    .set_abort_callback_user_data(std::ptr::from_ref(&deadline).cast_mut().cast());
            }
            let result = state.full(params, pcm_16khz_mono);
            if Instant::now() >= deadline {
                return Err(JuError::InferenceError(
                    "音声認識がタイムアウトしました".to_string(),
                ));
            }
            result.map_err(|err| {
                JuError::InferenceError(format!("Whisper inference failed: {err}"))
            })?;

            let num_segments = state.full_n_segments();

            let mut text = String::new();
            for idx in 0..num_segments {
                if let Some(seg) = state.get_segment(idx) {
                    let seg_text = seg.to_str_lossy().map_err(|err| {
                        JuError::InferenceError(format!(
                            "failed to read Whisper segment {idx}: {err}"
                        ))
                    })?;
                    text.push_str(&seg_text);
                }
            }

            Ok(TranscriptionOutput {
                text: text.trim().to_string(),
                backend,
            })
        }

        #[cfg(not(feature = "real-whisper"))]
        {
            let _ = request;
            Err(JuError::InferenceError(
                "real-whisper feature is disabled; rebuild with --features real-whisper"
                    .to_string(),
            ))
        }
    }
}

/// Deterministic mock [`WhisperEngine`] for fast offline unit and integration tests.
#[derive(Debug)]
pub struct MockWhisperEngine {
    loaded_path: Option<PathBuf>,
    backend: Option<ComputeBackend>,
    reload_count: usize,
    transcribe_text: String,
    translate_text: String,
    recorded_requests: Mutex<Vec<TranscriptionRequest>>,
    fail_on_infer: Option<String>,
}

impl MockWhisperEngine {
    /// Creates a new [`MockWhisperEngine`] returning canned transcription and translation text.
    pub fn new(transcribe_text: impl Into<String>, translate_text: impl Into<String>) -> Self {
        Self {
            loaded_path: None,
            backend: None,
            reload_count: 0,
            transcribe_text: transcribe_text.into(),
            translate_text: translate_text.into(),
            recorded_requests: Mutex::new(Vec::new()),
            fail_on_infer: None,
        }
    }

    /// Configures inference calls to fail with `message`.
    pub fn set_fail_on_infer(&mut self, message: impl Into<String>) {
        self.fail_on_infer = Some(message.into());
    }

    /// Returns the number of times [`WhisperEngine::reload_model`] succeeded.
    pub fn reload_count(&self) -> usize {
        self.reload_count
    }

    /// Returns all [`TranscriptionRequest`] instances received by `infer`.
    pub fn recorded_requests(&self) -> Vec<TranscriptionRequest> {
        match self.recorded_requests.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

impl WhisperEngine for MockWhisperEngine {
    fn load_model(&mut self, model_path: &str) -> JuResult<ComputeBackend> {
        let canonical = validate_existing_file_path(model_path, "model_path")?;
        self.loaded_path = Some(canonical);
        self.backend = Some(ComputeBackend::Mock);
        Ok(ComputeBackend::Mock)
    }

    fn reload_model(&mut self) -> JuResult<ComputeBackend> {
        let path = self
            .loaded_path
            .as_ref()
            .and_then(|p| p.to_str())
            .map(str::to_string)
            .ok_or_else(|| JuError::InferenceError("no mock Whisper model loaded".to_string()))?;
        let backend = self.load_model(&path)?;
        self.reload_count += 1;
        Ok(backend)
    }

    fn loaded_model_path(&self) -> Option<&Path> {
        self.loaded_path.as_deref()
    }

    fn active_backend(&self) -> Option<ComputeBackend> {
        self.backend
    }

    fn infer(
        &self,
        pcm_16khz_mono: &[f32],
        request: &TranscriptionRequest,
    ) -> JuResult<TranscriptionOutput> {
        if self.loaded_path.is_none() {
            return Err(JuError::InferenceError(
                "no mock Whisper model loaded".to_string(),
            ));
        }
        if pcm_16khz_mono.is_empty() {
            return Err(JuError::AudioError(
                "cannot run inference on empty PCM buffer".to_string(),
            ));
        }
        if let Some(err_msg) = &self.fail_on_infer {
            return Err(JuError::InferenceError(err_msg.clone()));
        }

        if let Ok(mut guard) = self.recorded_requests.lock() {
            guard.push(request.clone());
        }

        let text = if request.translate {
            self.translate_text.clone()
        } else {
            self.transcribe_text.clone()
        };

        Ok(TranscriptionOutput {
            text,
            backend: ComputeBackend::Mock,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{inspect_model_header, normalize_native_path};

    #[test]
    fn inspect_model_header_rejects_gguf_v3_with_clear_message_and_accepts_ggml() {
        let dir = tempfile::tempdir().expect("tempdir");

        let gguf_path = dir.path().join("model.gguf");
        std::fs::write(&gguf_path, b"GGUF\x03\x00\x00\x00").expect("write gguf header");
        let err = inspect_model_header(&gguf_path).expect_err("GGUF v3 should be rejected");
        assert!(err.to_string().contains("GGML .bin"));

        let ggml_path = dir.path().join("ggml-model.bin");
        std::fs::write(&ggml_path, b"lmgg\x01\x00\x00\x00").expect("write ggml header");
        inspect_model_header(&ggml_path).expect("GGML header should be accepted");
    }

    #[test]
    fn normalize_native_path_strips_windows_verbatim_prefix() {
        #[cfg(target_os = "windows")]
        {
            assert_eq!(
                normalize_native_path(Path::new(r"\\?\C:\models\ggml-model.bin")),
                r"C:\models\ggml-model.bin"
            );
            assert_eq!(
                normalize_native_path(Path::new(r"\\?\UNC\server\share\ggml-model.bin")),
                r"\\server\share\ggml-model.bin"
            );
        }
        assert_eq!(
            normalize_native_path(Path::new("/tmp/ggml-model.bin")),
            "/tmp/ggml-model.bin"
        );
    }
}
