use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::config::service::validate_path_lexical;
use ju_core::features::training::model::{
    DatasetSplit, StockSummary, StockedUtterance, UtteranceLogEntry,
};
use ju_core::features::training::service::{
    build_manifest_jsonl, build_metadata_csv, encode_wav_pcm16_mono, f32_to_pcm16, log_audio_ids,
    mark_exported, parse_log_json, parse_stock_json, prune_expired_log, push_log_entry,
    remove_stock, select_for_export, serialize_log_json, serialize_stock_json,
    set_stock_transcription, stock_from_log, summarize_stock, upsert_stock, validate_utterance_id,
};
use ju_core::shared::error::{JuError, JuResult};
use serde::Serialize;

use crate::infra::storage::{atomic_write_bytes, validate_existing_file_within_base};

const LOG_DIR: &str = "utterance_log";
const STOCK_DIR: &str = "training_stock";
const AUDIO_DIR: &str = "audio";
const LOG_FILE: &str = "log.json";
const STOCK_FILE: &str = "stock.json";
const WAV_EXTENSION: &str = "wav";
const METADATA_CSV_FILE: &str = "metadata.csv";
const MANIFEST_FILE: &str = "ju_manifest.jsonl";
const EMPTY_JSON_ARRAY: &str = "[]\n";
const VERBATIM_UNC_PREFIX: &str = r"\\?\UNC\";
const VERBATIM_PREFIX: &str = r"\\?\";
/// Upper bound for a WAV sent to the UI for playback: a 30 s 16 kHz mono PCM16 clip plus headroom.
pub const MAX_PLAYBACK_WAV_BYTES: u64 = 2 * 1024 * 1024;
const WAV_HEADER_MIN_BYTES: usize = 12;
const RIFF_MAGIC: &[u8; 4] = b"RIFF";
const WAVE_MAGIC: &[u8; 4] = b"WAVE";
const WAVE_MAGIC_OFFSET: usize = 8;

/// Which managed folder a playback request reads from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSource {
    /// `utterance_log/audio/`
    Log,
    /// `training_stock/audio/`
    Stock,
}

impl AudioSource {
    fn dir(self) -> &'static str {
        match self {
            Self::Log => LOG_DIR,
            Self::Stock => STOCK_DIR,
        }
    }
}

/// Outcome of [`TrainingStore::export`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportResult {
    pub dir: PathBuf,
    pub count: usize,
    pub train_count: usize,
    pub validation_count: usize,
    pub total_duration_ms: u64,
}

/// Persists the 24-hour utterance log, the training stock and dataset exports (spec 004).
#[derive(Debug)]
pub struct TrainingStore {
    base_dir: PathBuf,
    lock: Mutex<()>,
}

fn wav_name(id: &str) -> String {
    format!("{id}.{WAV_EXTENSION}")
}

fn rel(parts: &[&str]) -> PathBuf {
    parts.iter().collect()
}

fn path_str(path: &Path) -> JuResult<&str> {
    path.to_str()
        .ok_or_else(|| JuError::ValidationError("path contains invalid UTF-8".to_string()))
}

fn io_error(context: &str, err: std::io::Error) -> JuError {
    JuError::OutputError(format!("{context}: {err}"))
}

/// Removes the Windows verbatim prefix that `canonicalize` adds, for display only.
fn display_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(VERBATIM_UNC_PREFIX) {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(VERBATIM_PREFIX) {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn validate_dir_name(name: &str) -> JuResult<()> {
    let invalid =
        name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':', '\0']);
    if invalid {
        return Err(JuError::ValidationError(format!(
            "invalid export folder name: {name:?}"
        )));
    }
    Ok(())
}

impl TrainingStore {
    /// Creates a store rooted at `base_dir` (the app data folder); folders are created lazily.
    pub fn new(base_dir: impl Into<PathBuf>) -> Self {
        Self {
            base_dir: base_dir.into(),
            lock: Mutex::new(()),
        }
    }

    fn guard(&self) -> MutexGuard<'_, ()> {
        match self.lock.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn canonical_base(&self) -> JuResult<PathBuf> {
        std::fs::canonicalize(&self.base_dir).map_err(|err| {
            JuError::ValidationError(format!("failed to canonicalize base directory: {err}"))
        })
    }

    /// Returns the managed directory if it exists, rejecting symlinks and escapes from the base.
    fn existing_dir(&self, relative: &Path) -> JuResult<Option<PathBuf>> {
        let candidate = self.base_dir.join(relative);
        match std::fs::symlink_metadata(&candidate) {
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(io_error("failed to inspect data folder", err)),
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                Err(JuError::ValidationError(format!(
                    "{} must be a regular directory",
                    relative.display()
                )))
            }
            Ok(_) => {
                let canonical = std::fs::canonicalize(&candidate)
                    .map_err(|err| io_error("failed to canonicalize data folder", err))?;
                if !canonical.starts_with(self.canonical_base()?) {
                    return Err(JuError::ValidationError(
                        "data folder escapes the app data directory".to_string(),
                    ));
                }
                Ok(Some(canonical))
            }
        }
    }

    fn ensure_dir(&self, relative: &Path) -> JuResult<PathBuf> {
        if let Some(dir) = self.existing_dir(relative)? {
            return Ok(dir);
        }
        let mut current = PathBuf::new();
        for component in relative.components() {
            current.push(component);
            if self.existing_dir(&current)?.is_none() {
                match std::fs::create_dir(self.base_dir.join(&current)) {
                    Ok(()) => {}
                    Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(io_error("failed to create data folder", err)),
                }
            }
        }
        self.existing_dir(relative)?
            .ok_or_else(|| JuError::OutputError(format!("failed to create {}", relative.display())))
    }

    fn read_managed_file(&self, relative: &Path, field: &str) -> JuResult<Option<String>> {
        let candidate = self.base_dir.join(relative);
        match std::fs::symlink_metadata(&candidate) {
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(io_error(&format!("failed to inspect {field}"), err)),
            Ok(_) => {
                let validated = validate_existing_file_within_base(
                    &self.base_dir,
                    path_str(&candidate)?,
                    field,
                )?;
                std::fs::read_to_string(&validated)
                    .map(Some)
                    .map_err(|err| io_error(&format!("failed to read {field}"), err))
            }
        }
    }

    fn read_log(&self) -> JuResult<Vec<UtteranceLogEntry>> {
        match self.read_managed_file(&rel(&[LOG_DIR, LOG_FILE]), "log.json")? {
            Some(content) => parse_log_json(&content),
            None => Ok(Vec::new()),
        }
    }

    fn save_log(&self, entries: &[UtteranceLogEntry]) -> JuResult<()> {
        self.ensure_dir(Path::new(LOG_DIR))?;
        let mut json = serialize_log_json(entries)?;
        json.push('\n');
        atomic_write_bytes(&self.base_dir, &rel(&[LOG_DIR, LOG_FILE]), json.as_bytes())
    }

    fn read_stock(&self) -> JuResult<Vec<StockedUtterance>> {
        match self.read_managed_file(&rel(&[STOCK_DIR, STOCK_FILE]), "stock.json")? {
            Some(content) => parse_stock_json(&content),
            None => Ok(Vec::new()),
        }
    }

    fn save_stock(&self, stock: &[StockedUtterance]) -> JuResult<()> {
        self.ensure_dir(Path::new(STOCK_DIR))?;
        let mut json = serialize_stock_json(stock)?;
        json.push('\n');
        atomic_write_bytes(
            &self.base_dir,
            &rel(&[STOCK_DIR, STOCK_FILE]),
            json.as_bytes(),
        )
    }

    fn read_wav(&self, dir: &str, id: &str) -> JuResult<Vec<u8>> {
        let candidate = self.base_dir.join(rel(&[dir, AUDIO_DIR, &wav_name(id)]));
        let validated =
            validate_existing_file_within_base(&self.base_dir, path_str(&candidate)?, "audio")?;
        std::fs::read(&validated).map_err(|err| io_error("failed to read audio", err))
    }

    fn write_wav(&self, dir: &str, id: &str, bytes: &[u8]) -> JuResult<()> {
        self.ensure_dir(&rel(&[dir, AUDIO_DIR]))?;
        atomic_write_bytes(
            &self.base_dir,
            &rel(&[dir, AUDIO_DIR, &wav_name(id)]),
            bytes,
        )
    }

    /// Deletes `<dir>/audio/<id>.wav` if it is a regular file (symlinks are left alone).
    fn remove_wav(&self, dir: &str, id: &str) -> JuResult<()> {
        let Some(audio_dir) = self.existing_dir(&rel(&[dir, AUDIO_DIR]))? else {
            return Ok(());
        };
        let path = audio_dir.join(wav_name(id));
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {
                std::fs::remove_file(&path).map_err(|err| io_error("failed to delete audio", err))
            }
            Ok(_) => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(err) => Err(io_error("failed to inspect audio", err)),
        }
    }

    /// Deletes `utterance_log/audio/*.wav` files whose id is not in `keep`.
    fn remove_orphan_log_audio(&self, keep: &[String]) -> JuResult<()> {
        let Some(audio_dir) = self.existing_dir(&rel(&[LOG_DIR, AUDIO_DIR]))? else {
            return Ok(());
        };
        let keep: HashSet<&str> = keep.iter().map(String::as_str).collect();
        let entries = std::fs::read_dir(&audio_dir)
            .map_err(|err| io_error("failed to list log audio", err))?;
        let mut first_error = None;
        for entry in entries {
            let entry = entry.map_err(|err| io_error("failed to list log audio", err))?;
            let path = entry.path();
            let is_wav = path.extension().and_then(|ext| ext.to_str()) == Some(WAV_EXTENSION);
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if !is_wav || keep.contains(stem) {
                continue;
            }
            let is_regular_file = std::fs::symlink_metadata(&path)
                .map(|meta| meta.is_file())
                .unwrap_or(false);
            if !is_regular_file {
                continue;
            }
            if let Err(err) = std::fs::remove_file(&path) {
                first_error.get_or_insert(io_error("failed to delete log audio", err));
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Adds an utterance to the log, writing its 16 kHz WAV first when `entry.has_audio`.
    pub fn append_log(
        &self,
        entry: UtteranceLogEntry,
        samples: Option<&[f32]>,
        now_ms: u64,
    ) -> JuResult<()> {
        validate_utterance_id(&entry.id)?;
        let _guard = self.guard();
        let mut entries = self.read_log()?;
        if entry.has_audio {
            let samples = samples.ok_or_else(|| {
                JuError::ValidationError("audio samples are required for has_audio".to_string())
            })?;
            let wav = encode_wav_pcm16_mono(&f32_to_pcm16(samples), TARGET_SAMPLE_RATE_HZ);
            self.write_wav(LOG_DIR, &entry.id, &wav)?;
        }
        push_log_entry(&mut entries, entry);
        prune_expired_log(&mut entries, now_ms);
        self.save_log(&entries)?;
        self.remove_orphan_log_audio(&log_audio_ids(&entries))
    }

    fn prune_locked(&self, now_ms: u64) -> JuResult<Vec<UtteranceLogEntry>> {
        if self.existing_dir(Path::new(LOG_DIR))?.is_none() {
            return Ok(Vec::new());
        }
        let mut entries = self.read_log()?;
        if !prune_expired_log(&mut entries, now_ms).is_empty() {
            self.save_log(&entries)?;
        }
        self.remove_orphan_log_audio(&log_audio_ids(&entries))?;
        Ok(entries)
    }

    /// Drops expired log entries and deletes WAV files no longer referenced by the log.
    pub fn prune_log(&self, now_ms: u64) -> JuResult<()> {
        let _guard = self.guard();
        self.prune_locked(now_ms).map(|_| ())
    }

    /// Returns the log (newest first) after pruning expired entries.
    pub fn load_log(&self, now_ms: u64) -> JuResult<Vec<UtteranceLogEntry>> {
        let _guard = self.guard();
        self.prune_locked(now_ms)
    }

    /// Empties the log without reading it (so a corrupt `log.json` can be discarded).
    pub fn clear_log(&self) -> JuResult<()> {
        let _guard = self.guard();
        if self.existing_dir(Path::new(LOG_DIR))?.is_none() {
            return Ok(());
        }
        atomic_write_bytes(
            &self.base_dir,
            &rel(&[LOG_DIR, LOG_FILE]),
            EMPTY_JSON_ARRAY.as_bytes(),
        )?;
        self.remove_orphan_log_audio(&[])
    }

    /// Stocks a logged utterance (copying its WAV), or only updates the text if already stocked.
    pub fn stock(
        &self,
        id: &str,
        transcription: &str,
        stocked_at: &str,
    ) -> JuResult<StockedUtterance> {
        validate_utterance_id(id)?;
        let _guard = self.guard();
        let mut stock = self.read_stock()?;
        if stock.iter().any(|item| item.id == id) {
            set_stock_transcription(&mut stock, id, transcription)?;
            self.save_stock(&stock)?;
            return stock
                .into_iter()
                .find(|item| item.id == id)
                .ok_or_else(|| JuError::ValidationError(format!("stock item {id:?} vanished")));
        }

        let log = self.read_log()?;
        let entry = log.iter().find(|entry| entry.id == id).ok_or_else(|| {
            JuError::ValidationError(format!("utterance {id:?} is not in the log"))
        })?;
        let item = stock_from_log(entry, transcription, stocked_at)?;
        if !entry.has_audio {
            return Err(JuError::ValidationError(format!(
                "utterance {id:?} has no audio"
            )));
        }
        let wav = self.read_wav(LOG_DIR, id)?;
        self.write_wav(STOCK_DIR, id, &wav)?;
        upsert_stock(&mut stock, item.clone());
        if let Err(err) = self.save_stock(&stock) {
            let _ = self.remove_wav(STOCK_DIR, id);
            return Err(err);
        }
        Ok(item)
    }

    /// Reads `<source>/audio/<id>.wav` for playback, rejecting missing, oversized or non-WAV files.
    pub fn read_audio(&self, source: AudioSource, id: &str) -> JuResult<Vec<u8>> {
        validate_utterance_id(id)?;
        let _guard = self.guard();
        let candidate = self
            .base_dir
            .join(rel(&[source.dir(), AUDIO_DIR, &wav_name(id)]));
        match std::fs::symlink_metadata(&candidate) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Err(JuError::ValidationError("音声がありません".to_string()));
            }
            Err(err) => return Err(io_error("failed to inspect audio", err)),
            Ok(_) => {}
        }
        let validated =
            validate_existing_file_within_base(&self.base_dir, path_str(&candidate)?, "audio")?;
        let len = std::fs::metadata(&validated)
            .map_err(|err| io_error("failed to inspect audio", err))?
            .len();
        if len > MAX_PLAYBACK_WAV_BYTES {
            return Err(JuError::ValidationError(format!(
                "audio is too large to play ({len} bytes, limit {MAX_PLAYBACK_WAV_BYTES})"
            )));
        }
        let bytes =
            std::fs::read(&validated).map_err(|err| io_error("failed to read audio", err))?;
        let is_wav = bytes.len() >= WAV_HEADER_MIN_BYTES
            && bytes.starts_with(RIFF_MAGIC)
            && &bytes[WAVE_MAGIC_OFFSET..WAV_HEADER_MIN_BYTES] == WAVE_MAGIC;
        if !is_wav {
            return Err(JuError::ValidationError(
                "audio is not a WAV file".to_string(),
            ));
        }
        Ok(bytes)
    }

    /// Returns the stock (newest first).
    pub fn load_stock(&self) -> JuResult<Vec<StockedUtterance>> {
        let _guard = self.guard();
        self.read_stock()
    }

    /// Updates the text of a stocked utterance.
    pub fn update_transcription(&self, id: &str, text: &str) -> JuResult<()> {
        validate_utterance_id(id)?;
        let _guard = self.guard();
        let mut stock = self.read_stock()?;
        if !set_stock_transcription(&mut stock, id, text)? {
            return Err(JuError::ValidationError(format!(
                "utterance {id:?} is not stocked"
            )));
        }
        self.save_stock(&stock)
    }

    /// Removes a stocked utterance, saving `stock.json` before deleting its WAV.
    pub fn delete(&self, id: &str) -> JuResult<()> {
        validate_utterance_id(id)?;
        let _guard = self.guard();
        let mut stock = self.read_stock()?;
        if !remove_stock(&mut stock, id) {
            return Err(JuError::ValidationError(format!(
                "utterance {id:?} is not stocked"
            )));
        }
        self.save_stock(&stock)?;
        self.remove_wav(STOCK_DIR, id)
    }

    /// Counts and total duration of the stock.
    pub fn summary(&self) -> JuResult<StockSummary> {
        let _guard = self.guard();
        Ok(summarize_stock(&self.read_stock()?))
    }

    /// Writes a dataset folder `<parent_dir>/<dir_name>` and marks the exported items.
    pub fn export(
        &self,
        parent_dir: &Path,
        only_unexported: bool,
        dir_name: &str,
        now_rfc3339: &str,
        ju_version: &str,
    ) -> JuResult<ExportResult> {
        validate_dir_name(dir_name)?;
        validate_path_lexical(path_str(parent_dir)?, "parent_dir")?;
        let meta = std::fs::symlink_metadata(parent_dir).map_err(|err| {
            JuError::ValidationError(format!("export folder does not exist: {err}"))
        })?;
        if meta.file_type().is_symlink() {
            return Err(JuError::ValidationError(
                "export folder must not be a symbolic link".to_string(),
            ));
        }
        if !meta.is_dir() {
            return Err(JuError::ValidationError(
                "export folder must be a directory".to_string(),
            ));
        }
        let parent = std::fs::canonicalize(parent_dir).map_err(|err| {
            JuError::ValidationError(format!("failed to canonicalize export folder: {err}"))
        })?;

        let _guard = self.guard();
        let mut stock = self.read_stock()?;
        let rows = select_for_export(&stock, only_unexported);
        if rows.is_empty() {
            return Err(JuError::ValidationError(
                "書き出すデータがありません".to_string(),
            ));
        }

        let export_dir = parent.join(dir_name);
        std::fs::create_dir(&export_dir)
            .map_err(|err| io_error("failed to create export folder", err))?;
        std::fs::create_dir(export_dir.join(AUDIO_DIR))
            .map_err(|err| io_error("failed to create export audio folder", err))?;
        for row in &rows {
            let wav = self.read_wav(STOCK_DIR, &row.id)?;
            atomic_write_bytes(&export_dir, &rel(&[AUDIO_DIR, &wav_name(&row.id)]), &wav)?;
        }
        atomic_write_bytes(
            &export_dir,
            Path::new(METADATA_CSV_FILE),
            build_metadata_csv(&rows).as_bytes(),
        )?;
        atomic_write_bytes(
            &export_dir,
            Path::new(MANIFEST_FILE),
            build_manifest_jsonl(&rows, ju_version)?.as_bytes(),
        )?;

        let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        mark_exported(&mut stock, &ids, now_rfc3339);
        self.save_stock(&stock)?;

        let validation_count = rows
            .iter()
            .filter(|row| row.split == DatasetSplit::Validation)
            .count();
        Ok(ExportResult {
            dir: display_path(&export_dir),
            count: rows.len(),
            train_count: rows.len() - validation_count,
            validation_count,
            total_duration_ms: rows.iter().map(|row| row.duration_ms).sum(),
        })
    }
}
