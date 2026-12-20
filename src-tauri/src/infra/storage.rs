use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ju_core::features::config::model::{AppConfig, TranscriptionRecord};
use ju_core::features::config::service::{
    parse_config_json, parse_history_json, push_history_record, serialize_config_json,
    serialize_history_json, validate_path_lexical,
};
use ju_core::shared::error::{JuError, JuResult};

pub const CONFIG_FILE_NAME: &str = "config.json";
pub const ONNX_CONFIG_FILE_NAME: &str = "config-onnx.json";
pub const HISTORY_FILE_NAME: &str = "history.json";

/// Config file name used by the current build flavor (ONNX-only uses `config-onnx.json`).
pub fn active_config_file_name() -> &'static str {
    #[cfg(all(feature = "onnx-asr", not(feature = "real-whisper")))]
    {
        ONNX_CONFIG_FILE_NAME
    }
    #[cfg(not(all(feature = "onnx-asr", not(feature = "real-whisper"))))]
    {
        CONFIG_FILE_NAME
    }
}

/// Short label identifying the speech-recognition backend compiled into this binary.
pub fn active_build_variant() -> &'static str {
    match (cfg!(feature = "real-whisper"), cfg!(feature = "onnx-asr")) {
        (true, true) if cfg!(feature = "cuda") => "cuda+onnx",
        (true, true) => "whisper+onnx",
        (false, true) => "onnx",
        (true, false) if cfg!(feature = "cuda") => "cuda",
        (true, false) if cfg!(feature = "metal") => "metal",
        (true, false) => "whisper",
        (false, false) => "stub",
    }
}

fn is_kanaria_model_path(path: &str) -> bool {
    Path::new(path.trim()).file_name() == Some(OsStr::new("model.json"))
}

fn validate_config_file_name(name: &str) -> JuResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains(['/', '\\', '\0'])
    {
        return Err(JuError::ValidationError(
            "config_file_name must be a plain file name".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Validates an existing user-specified file path (e.g. `.gguf` model or `voice-glossary.yaml`).
///
/// Rejects empty paths, lexical traversal (`..` / NUL), symlinks at the target path,
/// non-existent paths, and non-file targets, returning the canonicalized path.
pub fn validate_existing_file_path(raw_path: &str, field_name: &str) -> JuResult<PathBuf> {
    if raw_path.trim().is_empty() {
        return Err(JuError::ValidationError(format!(
            "{field_name} must not be empty"
        )));
    }

    validate_path_lexical(raw_path, field_name)?;

    let path = Path::new(raw_path);
    let meta = std::fs::symlink_metadata(path).map_err(|err| {
        JuError::ValidationError(format!(
            "{field_name} does not exist or cannot be inspected: {err}"
        ))
    })?;

    if meta.file_type().is_symlink() {
        return Err(JuError::ValidationError(format!(
            "{field_name} must not be a symbolic link"
        )));
    }

    let canonical = std::fs::canonicalize(path).map_err(|err| {
        JuError::ValidationError(format!("failed to canonicalize {field_name}: {err}"))
    })?;

    if !canonical.is_file() {
        return Err(JuError::ValidationError(format!(
            "{field_name} must refer to a regular file"
        )));
    }

    Ok(canonical)
}

/// Validates an existing file path and ensures its canonical path remains inside `base_dir`.
pub fn validate_existing_file_within_base(
    base_dir: &Path,
    raw_path: &str,
    field_name: &str,
) -> JuResult<PathBuf> {
    if raw_path.trim().is_empty() {
        return Err(JuError::ValidationError(format!(
            "{field_name} must not be empty"
        )));
    }

    validate_path_lexical(raw_path, field_name)?;

    let canonical_base = std::fs::canonicalize(base_dir).map_err(|err| {
        JuError::ValidationError(format!("failed to canonicalize base directory: {err}"))
    })?;

    let raw = Path::new(raw_path);
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        canonical_base.join(raw)
    };

    let meta = std::fs::symlink_metadata(&candidate).map_err(|err| {
        JuError::ValidationError(format!(
            "{field_name} does not exist or cannot be inspected: {err}"
        ))
    })?;

    if meta.file_type().is_symlink() {
        return Err(JuError::ValidationError(format!(
            "{field_name} must not be a symbolic link"
        )));
    }

    let canonical = std::fs::canonicalize(&candidate).map_err(|err| {
        JuError::ValidationError(format!("failed to canonicalize {field_name}: {err}"))
    })?;

    if !canonical.starts_with(&canonical_base) {
        return Err(JuError::ValidationError(format!(
            "{field_name} escapes the allowed base directory"
        )));
    }

    if !canonical.is_file() {
        return Err(JuError::ValidationError(format!(
            "{field_name} must refer to a regular file"
        )));
    }

    Ok(canonical)
}

/// Validates a target write path inside `base_dir` before creating or overwriting it.
///
/// Canonicalizes both `base_dir` and the target's parent directory to prevent symlink escapes
/// outside `base_dir`, and verifies that an existing target is a regular file (not a symlink).
pub fn resolve_managed_write_path(base_dir: &Path, target_path: &Path) -> JuResult<PathBuf> {
    let target_str = target_path.to_str().ok_or_else(|| {
        JuError::ValidationError("target path contains invalid UTF-8".to_string())
    })?;
    if target_str.trim().is_empty() {
        return Err(JuError::ValidationError(
            "target path must not be empty".to_string(),
        ));
    }
    validate_path_lexical(target_str, "target_path")?;

    let canonical_base = std::fs::canonicalize(base_dir).map_err(|err| {
        JuError::ValidationError(format!("failed to canonicalize base directory: {err}"))
    })?;

    let candidate = if target_path.is_absolute() {
        target_path.to_path_buf()
    } else {
        canonical_base.join(target_path)
    };

    let file_name = candidate
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && *name != "." && *name != "..")
        .ok_or_else(|| {
            JuError::ValidationError("target path must include a valid file name".to_string())
        })?;

    let parent = candidate.parent().ok_or_else(|| {
        JuError::ValidationError("target path must have a parent directory".to_string())
    })?;

    let canonical_parent = std::fs::canonicalize(parent).map_err(|err| {
        JuError::ValidationError(format!("failed to canonicalize parent directory: {err}"))
    })?;

    if !canonical_parent.starts_with(&canonical_base) {
        return Err(JuError::ValidationError(
            "target path parent escapes the allowed base directory".to_string(),
        ));
    }

    let resolved = canonical_parent.join(file_name);

    match std::fs::symlink_metadata(&resolved) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(JuError::ValidationError(
                    "target write path must not be a symbolic link".to_string(),
                ));
            }
            if !meta.is_file() {
                return Err(JuError::ValidationError(
                    "target write path exists and is not a regular file".to_string(),
                ));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(JuError::ValidationError(format!(
                "failed to inspect target write path: {err}"
            )));
        }
    }

    Ok(resolved)
}

/// Atomically writes `data` to `target_path` inside `base_dir` using a same-directory
/// temporary file (`<.<name>.tmp.<pid>.<counter>`), `sync_all()`, and `rename`.
pub fn atomic_write_bytes(base_dir: &Path, target_path: &Path, data: &[u8]) -> JuResult<()> {
    let resolved = resolve_managed_write_path(base_dir, target_path)?;
    let parent = resolved.parent().ok_or_else(|| {
        JuError::OutputError("resolved target path has no parent directory".to_string())
    })?;
    let file_name = resolved
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| JuError::OutputError("resolved target path has no file name".to_string()))?;

    let pid = std::process::id();
    let (temp_path, mut file) = loop {
        let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.tmp.{pid}.{counter}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(JuError::OutputError(format!(
                    "failed to create temporary file: {err}"
                )));
            }
        }
    };

    let write_result = (|| -> std::io::Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();

    drop(file);

    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(JuError::OutputError(format!(
            "failed to write temporary file: {err}"
        )));
    }

    if let Err(err) = std::fs::rename(&temp_path, &resolved) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(JuError::OutputError(format!(
            "failed to atomically rename temporary file: {err}"
        )));
    }

    Ok(())
}

/// Manages local JSON persistence (`config.json` / `config-onnx.json` and `history.json`).
#[derive(Debug, Clone)]
pub struct AppStorage {
    base_dir: PathBuf,
    config_file_name: String,
}

impl AppStorage {
    /// Creates an [`AppStorage`] using the config file for the compiled build flavor.
    pub fn new(base_dir: impl Into<PathBuf>) -> JuResult<Self> {
        Self::with_config_file_name(base_dir, active_config_file_name())
    }

    /// Creates an [`AppStorage`] using an explicit config file name inside `base_dir`.
    pub fn with_config_file_name(
        base_dir: impl Into<PathBuf>,
        config_file_name: impl Into<String>,
    ) -> JuResult<Self> {
        let config_file_name = validate_config_file_name(&config_file_name.into())?;
        let raw_dir = base_dir.into();
        let raw_str = raw_dir.to_string_lossy();
        validate_path_lexical(&raw_str, "base_dir")?;

        if let Ok(meta) = std::fs::symlink_metadata(&raw_dir) {
            if meta.file_type().is_symlink() {
                return Err(JuError::ValidationError(
                    "base_dir must not be a symbolic link".to_string(),
                ));
            }
        }

        std::fs::create_dir_all(&raw_dir).map_err(|err| {
            JuError::OutputError(format!("failed to create storage directory: {err}"))
        })?;

        let canonical_base = std::fs::canonicalize(&raw_dir).map_err(|err| {
            JuError::ValidationError(format!("failed to canonicalize base_dir: {err}"))
        })?;

        if !canonical_base.is_dir() {
            return Err(JuError::ValidationError(
                "base_dir must be a directory".to_string(),
            ));
        }

        Ok(Self {
            base_dir: canonical_base,
            config_file_name,
        })
    }

    /// Returns the canonicalized base directory path.
    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Returns the config JSON file name managed by this storage.
    pub fn config_file_name(&self) -> &str {
        &self.config_file_name
    }

    fn seed_onnx_config_from_legacy(&self) -> Option<AppConfig> {
        let validated =
            validate_existing_file_within_base(&self.base_dir, CONFIG_FILE_NAME, "config_path")
                .ok()?;
        let content = std::fs::read_to_string(&validated).ok()?;
        let mut cfg = parse_config_json(&content).ok()?;
        if !cfg.model_path.trim().is_empty() && !is_kanaria_model_path(&cfg.model_path) {
            cfg.model_path.clear();
        }
        Some(cfg)
    }

    /// Loads the active config file, initializing it (or seeding `config-onnx.json` once from
    /// `config.json`) when absent.
    pub fn load_or_init_config(&self) -> JuResult<AppConfig> {
        let target = self.base_dir.join(&self.config_file_name);
        match std::fs::symlink_metadata(&target) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let initial_config = if self.config_file_name == ONNX_CONFIG_FILE_NAME {
                    self.seed_onnx_config_from_legacy().unwrap_or_default()
                } else {
                    AppConfig::default()
                };
                self.save_config(&initial_config)?;
                Ok(initial_config)
            }
            Err(err) => Err(JuError::ValidationError(format!(
                "failed to inspect {}: {err}",
                self.config_file_name
            ))),
            Ok(_) => {
                let validated = validate_existing_file_within_base(
                    &self.base_dir,
                    &self.config_file_name,
                    "config_path",
                )?;
                let content = std::fs::read_to_string(&validated).map_err(|err| {
                    JuError::OutputError(format!("failed to read {}: {err}", self.config_file_name))
                })?;
                parse_config_json(&content)
            }
        }
    }

    /// Validates and atomically saves the active config file.
    pub fn save_config(&self, config: &AppConfig) -> JuResult<()> {
        let mut json = serialize_config_json(config)?;
        json.push('\n');
        atomic_write_bytes(
            &self.base_dir,
            Path::new(&self.config_file_name),
            json.as_bytes(),
        )
    }

    /// Loads `history.json`, returning an empty list if the file does not exist yet.
    pub fn load_history(&self) -> JuResult<Vec<TranscriptionRecord>> {
        let target = self.base_dir.join(HISTORY_FILE_NAME);
        match std::fs::symlink_metadata(&target) {
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(err) => Err(JuError::ValidationError(format!(
                "failed to inspect history.json: {err}"
            ))),
            Ok(_) => {
                let validated = validate_existing_file_within_base(
                    &self.base_dir,
                    HISTORY_FILE_NAME,
                    "history_path",
                )?;
                let content = std::fs::read_to_string(&validated).map_err(|err| {
                    JuError::OutputError(format!("failed to read history.json: {err}"))
                })?;
                parse_history_json(&content)
            }
        }
    }

    /// Atomically saves `history.json` (capped at 20 entries).
    pub fn save_history(&self, records: &[TranscriptionRecord]) -> JuResult<()> {
        let mut json = serialize_history_json(records)?;
        json.push('\n');
        atomic_write_bytes(
            &self.base_dir,
            Path::new(HISTORY_FILE_NAME),
            json.as_bytes(),
        )
    }

    /// Prepends a new record to `history.json`, retaining at most 20 entries.
    pub fn append_history(
        &self,
        record: TranscriptionRecord,
    ) -> JuResult<Vec<TranscriptionRecord>> {
        let mut records = self.load_history()?;
        push_history_record(&mut records, record);
        self.save_history(&records)?;
        Ok(records)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn onnx_config_seeds_from_legacy_config_and_drops_whisper_model_path() {
        let temp = TempDir::new().expect("tempdir");
        let legacy = AppStorage::with_config_file_name(temp.path(), CONFIG_FILE_NAME).unwrap();
        let legacy_cfg = AppConfig {
            model_path: r"C:\models\ggml-kotoba.bin".to_string(),
            hotkey: "RightCtrl".to_string(),
            glossary_path: r"C:\Users\me\.toranomaki\voice-glossary.yaml".to_string(),
            ..AppConfig::default()
        };
        legacy.save_config(&legacy_cfg).expect("save legacy");

        let onnx = AppStorage::with_config_file_name(temp.path(), ONNX_CONFIG_FILE_NAME).unwrap();
        let seeded = onnx.load_or_init_config().expect("seed onnx config");
        assert_eq!(seeded.model_path, "");
        assert_eq!(seeded.hotkey, "RightCtrl");
        assert_eq!(seeded.glossary_path, legacy_cfg.glossary_path);

        // Legacy config.json must stay untouched.
        let legacy_after = legacy.load_or_init_config().expect("reload legacy");
        assert_eq!(legacy_after.model_path, legacy_cfg.model_path);
    }

    #[test]
    fn onnx_config_keeps_kanaria_model_json_on_seed_and_stays_isolated() {
        let temp = TempDir::new().expect("tempdir");
        let legacy = AppStorage::with_config_file_name(temp.path(), CONFIG_FILE_NAME).unwrap();
        let legacy_cfg = AppConfig {
            model_path: r"C:\models\kanaria\model.json".to_string(),
            hotkey: "Alt+Space".to_string(),
            ..AppConfig::default()
        };
        legacy.save_config(&legacy_cfg).expect("save legacy");

        let onnx = AppStorage::with_config_file_name(temp.path(), ONNX_CONFIG_FILE_NAME).unwrap();
        let mut seeded = onnx.load_or_init_config().expect("seed onnx config");
        assert_eq!(seeded.model_path, legacy_cfg.model_path);

        seeded.hotkey = "RightAlt".to_string();
        onnx.save_config(&seeded).expect("save onnx");

        assert_eq!(onnx.load_or_init_config().unwrap().hotkey, "RightAlt");
        assert_eq!(legacy.load_or_init_config().unwrap().hotkey, "Alt+Space");
    }

    #[test]
    fn rejects_invalid_config_file_names() {
        let temp = TempDir::new().expect("tempdir");
        for bad in ["", " ", "..", "sub/config.json", r"sub\config.json"] {
            assert!(AppStorage::with_config_file_name(temp.path(), bad).is_err());
        }
    }
}
