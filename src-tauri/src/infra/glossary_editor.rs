use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ju_core::features::glossary::edit::{
    backup_file_name, backups_to_remove, parse_glossary_document, render_glossary_document,
    EditOutcome, GlossaryDocument,
};
use ju_core::features::glossary::model::VoiceGlossary;
use ju_core::features::glossary::service::parse_glossary_yaml;
use ju_core::shared::error::{JuError, JuResult};

use crate::infra::storage::{atomic_write_bytes, validate_existing_file_path};

/// Folder (inside the app data folder) that keeps glossary backups.
pub const GLOSSARY_BACKUP_DIR_NAME: &str = "glossary_backups";
/// Number of newest backups kept.
pub const GLOSSARY_BACKUPS_KEPT: usize = 3;

const GLOSSARY_FIELD: &str = "glossary_path";

/// Called with the glossary path right before the pre-write re-read (tests inject changes here).
pub type BeforeRecheckHook = Box<dyn Fn(&Path) + Send + Sync>;

/// Edits the shared glossary file in place with backups and a concurrent-change check (ADR-003).
pub struct GlossaryEditor {
    backup_dir: PathBuf,
    lock: Mutex<()>,
    before_recheck: Mutex<Option<BeforeRecheckHook>>,
}

fn lock_or_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn read_file(path: &Path) -> JuResult<Vec<u8>> {
    std::fs::read(path)
        .map_err(|err| JuError::OutputError(format!("failed to read glossary: {err}")))
}

fn decode(bytes: &[u8]) -> JuResult<&str> {
    std::str::from_utf8(bytes)
        .map_err(|_| JuError::GlossaryParseError("glossary is not valid UTF-8".to_string()))
}

fn validated_glossary_path(glossary_path: &str) -> JuResult<PathBuf> {
    if glossary_path.trim().is_empty() {
        return Err(JuError::ValidationError(
            "辞書ファイルを設定してください".to_string(),
        ));
    }
    validate_existing_file_path(glossary_path, GLOSSARY_FIELD)
}

fn is_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

impl GlossaryEditor {
    /// Creates an editor writing backups into `backup_dir` (created on first save).
    pub fn new(backup_dir: impl Into<PathBuf>) -> Self {
        Self {
            backup_dir: backup_dir.into(),
            lock: Mutex::new(()),
            before_recheck: Mutex::new(None),
        }
    }

    /// Returns the backup folder.
    pub fn backup_dir(&self) -> &Path {
        &self.backup_dir
    }

    /// Replaces the hook run before the pre-write re-read (`None` in production).
    pub fn set_before_recheck_hook(&self, hook: Option<BeforeRecheckHook>) {
        *lock_or_recover(&self.before_recheck) = hook;
    }

    /// Reads and parses the glossary for queries that do not write.
    pub fn read_document(&self, glossary_path: &str) -> JuResult<GlossaryDocument> {
        let path = validated_glossary_path(glossary_path)?;
        let bytes = read_file(&path)?;
        parse_glossary_document(decode(&bytes)?)
    }

    /// Reads, edits with `f`, backs up the original, and atomically replaces the glossary.
    pub fn edit(
        &self,
        glossary_path: &str,
        now_ms: u64,
        f: impl FnOnce(&mut GlossaryDocument) -> JuResult<EditOutcome>,
    ) -> JuResult<(VoiceGlossary, EditOutcome)> {
        let _guard = lock_or_recover(&self.lock);
        let path = validated_glossary_path(glossary_path)?;
        let original = read_file(&path)?;
        let mut document = parse_glossary_document(decode(&original)?)?;
        let mut outcome = f(&mut document)?;
        let rendered = render_glossary_document(&document)?;

        if let Some(hook) = lock_or_recover(&self.before_recheck).as_ref() {
            hook(&path);
        }
        let path = validated_glossary_path(glossary_path)?;
        if read_file(&path)? != original {
            return Err(JuError::ValidationError(
                "辞書がほかで更新されました。読み直してから、もう一度保存してください".to_string(),
            ));
        }

        self.write_backup(now_ms, &original)?;
        outcome.warnings.extend(self.prune_backups());

        let parent = path.parent().ok_or_else(|| {
            JuError::OutputError("glossary path has no parent directory".to_string())
        })?;
        atomic_write_bytes(parent, &path, rendered.as_bytes())?;
        let glossary = parse_glossary_yaml(&rendered)?;
        Ok((glossary, outcome))
    }

    fn ensure_backup_dir(&self) -> JuResult<()> {
        match std::fs::symlink_metadata(&self.backup_dir) {
            Ok(meta) if meta.file_type().is_dir() => Ok(()),
            Ok(_) => Err(JuError::ValidationError(
                "glossary backup folder must be a regular directory".to_string(),
            )),
            Err(err) if err.kind() == ErrorKind::NotFound => {
                std::fs::create_dir_all(&self.backup_dir).map_err(|err| {
                    JuError::OutputError(format!("failed to create glossary backup folder: {err}"))
                })
            }
            Err(err) => Err(JuError::OutputError(format!(
                "failed to inspect glossary backup folder: {err}"
            ))),
        }
    }

    fn write_backup(&self, now_ms: u64, original: &[u8]) -> JuResult<()> {
        self.ensure_backup_dir()?;
        let mut seq = 0u32;
        let name = loop {
            let candidate = backup_file_name(now_ms, seq);
            match std::fs::symlink_metadata(self.backup_dir.join(&candidate)) {
                Err(err) if err.kind() == ErrorKind::NotFound => break candidate,
                Err(err) => {
                    return Err(JuError::OutputError(format!(
                        "failed to inspect glossary backup: {err}"
                    )))
                }
                Ok(_) => {
                    seq = seq.checked_add(1).ok_or_else(|| {
                        JuError::OutputError("too many glossary backups in one second".to_string())
                    })?;
                }
            }
        };
        atomic_write_bytes(&self.backup_dir, Path::new(&name), original)
    }

    fn prune_backups(&self) -> Vec<String> {
        let entries = match std::fs::read_dir(&self.backup_dir) {
            Ok(entries) => entries,
            Err(err) => return vec![format!("古いバックアップを確かめられませんでした: {err}")],
        };
        let names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter(|entry| is_regular_file(&entry.path()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        let mut warnings = Vec::new();
        for name in backups_to_remove(&names, GLOSSARY_BACKUPS_KEPT) {
            let target = self.backup_dir.join(&name);
            if !is_regular_file(&target) {
                continue;
            }
            if let Err(err) = std::fs::remove_file(&target) {
                warnings.push(format!("古いバックアップ {name} を消せませんでした: {err}"));
            }
        }
        warnings
    }
}
