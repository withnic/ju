use std::collections::HashSet;

use serde::Serialize;

use crate::features::training::model::{
    DatasetSplit, ExportRow, StockSummary, StockedUtterance, TrainabilityIssue, UtteranceLogEntry,
};
use crate::shared::clock::utc_compact_timestamp;
use crate::shared::error::{JuError, JuResult};

/// Shortest utterance usable for training (seimon accepts 0.2–30 s).
pub const MIN_TRAINABLE_MS: u64 = 200;
/// Longest utterance usable for training.
pub const MAX_TRAINABLE_MS: u64 = 30_000;
/// How long utterance log entries are kept (24 hours).
pub const LOG_RETENTION_MS: u64 = 86_400_000;
/// Share of exported utterances assigned to the validation split.
pub const EXPORT_EVAL_RATIO: f64 = 0.1;
/// Maximum transcription length in Unicode scalar values.
pub const MAX_TRANSCRIPTION_CHARS: usize = 500;
/// Maximum utterance id length (ids are used as file names).
pub const MAX_UTTERANCE_ID_LEN: usize = 64;

const SOURCE_NAME: &str = "ju";
const EXPORT_DIR_PREFIX: &str = "ju-dataset-";
const METADATA_CSV_HEADER: &str = "file_name,transcription,split";

const WAV_HEADER_LEN: usize = 44;
const WAV_RIFF_HEADER_LEN: usize = 12;
const WAV_CHUNK_HEADER_LEN: usize = 8;
const WAV_FMT_MIN_LEN: usize = 16;
const WAV_FMT_CHUNK_LEN: u32 = 16;
const WAV_FORMAT_PCM: u16 = 1;
const WAV_CHANNELS: u16 = 1;
const WAV_BITS_PER_SAMPLE: u16 = 16;
const WAV_BYTES_PER_SAMPLE: u32 = 2;
const PCM16_SCALE: f32 = 32_768.0;
/// Bytes of the RIFF chunk counted before the `data` payload (header minus `RIFF` + size).
const WAV_RIFF_OVERHEAD: u32 = 36;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
/// Bits kept from the hash to build a uniform `f64` in `[0, 1)`.
const SPLIT_HASH_SHIFT: u32 = 11;
const SPLIT_HASH_BITS: u32 = 53;

/// Checks that an utterance length is within the trainable range.
pub fn check_trainable_duration(duration_ms: u64) -> Result<(), TrainabilityIssue> {
    if duration_ms < MIN_TRAINABLE_MS {
        Err(TrainabilityIssue::TooShort)
    } else if duration_ms > MAX_TRAINABLE_MS {
        Err(TrainabilityIssue::TooLong)
    } else {
        Ok(())
    }
}

/// Replaces CR/LF/tab with spaces, trims, and checks length and control characters.
pub fn normalize_transcription(text: &str) -> JuResult<String> {
    let replaced: String = text
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\t') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let trimmed = replaced.trim();
    let len = trimmed.chars().count();
    if len == 0 {
        return Err(JuError::ValidationError(
            "transcription must not be empty".to_string(),
        ));
    }
    if len > MAX_TRANSCRIPTION_CHARS {
        return Err(JuError::ValidationError(format!(
            "transcription must be at most {MAX_TRANSCRIPTION_CHARS} characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(JuError::ValidationError(
            "transcription must not contain control characters".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Accepts only `^[A-Za-z0-9_-]{1,64}$` so ids are safe as file names.
pub fn validate_utterance_id(id: &str) -> JuResult<()> {
    let valid_chars = id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if id.is_empty() || id.len() > MAX_UTTERANCE_ID_LEN || !valid_chars {
        return Err(JuError::ValidationError(format!(
            "invalid utterance id: {id:?}"
        )));
    }
    Ok(())
}

/// Converts f32 samples to 16-bit PCM, clamping to `[-1.0, 1.0]` and mapping NaN to 0.
pub fn f32_to_pcm16(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|&s| {
            if s.is_nan() {
                0
            } else {
                (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
            }
        })
        .collect()
}

/// Builds a mono 16-bit PCM RIFF/WAVE file in memory.
pub fn encode_wav_pcm16_mono(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = u32::try_from(samples.len())
        .unwrap_or(u32::MAX / WAV_BYTES_PER_SAMPLE)
        .saturating_mul(WAV_BYTES_PER_SAMPLE);
    let block_align = WAV_CHANNELS * WAV_BITS_PER_SAMPLE / 8;
    let byte_rate = sample_rate * u32::from(block_align);

    let mut out = Vec::with_capacity(WAV_HEADER_LEN + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(WAV_RIFF_OVERHEAD + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&WAV_FMT_CHUNK_LEN.to_le_bytes());
    out.extend_from_slice(&WAV_FORMAT_PCM.to_le_bytes());
    out.extend_from_slice(&WAV_CHANNELS.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&WAV_BITS_PER_SAMPLE.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn read_u16_le(bytes: &[u8], offset: usize) -> JuResult<u16> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| JuError::ValidationError("unexpected end of WAV header".to_string()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> JuResult<u32> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| JuError::ValidationError("unexpected end of WAV header".to_string()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Decodes a 16-bit PCM RIFF/WAVE file into normalized mono `f32` samples and sample rate.
pub fn decode_wav_pcm16_mono(bytes: &[u8]) -> JuResult<(Vec<f32>, u32)> {
    if bytes.len() < WAV_RIFF_HEADER_LEN || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(JuError::ValidationError(
            "audio is not a valid RIFF/WAVE file".to_string(),
        ));
    }

    let mut fmt_info: Option<(u16, u32)> = None;
    let mut data_slice: Option<&[u8]> = None;
    let mut offset = WAV_RIFF_HEADER_LEN;

    while offset + WAV_CHUNK_HEADER_LEN <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size = usize::try_from(read_u32_le(bytes, offset + 4)?).unwrap_or(usize::MAX);
        let payload_start = offset + WAV_CHUNK_HEADER_LEN;
        let payload_end = payload_start.saturating_add(chunk_size).min(bytes.len());
        let payload = &bytes[payload_start..payload_end];

        if chunk_id == b"fmt " {
            if payload.len() < WAV_FMT_MIN_LEN {
                return Err(JuError::ValidationError(
                    "WAV fmt chunk is truncated".to_string(),
                ));
            }
            let audio_format = read_u16_le(payload, 0)?;
            let channels = read_u16_le(payload, 2)?;
            let sample_rate = read_u32_le(payload, 4)?;
            let bits_per_sample = read_u16_le(payload, 14)?;
            if audio_format != WAV_FORMAT_PCM || bits_per_sample != WAV_BITS_PER_SAMPLE {
                return Err(JuError::ValidationError(
                    "unsupported WAV format: expected 16-bit PCM".to_string(),
                ));
            }
            if channels == 0 || sample_rate == 0 {
                return Err(JuError::ValidationError(
                    "WAV header has invalid channels or sample rate".to_string(),
                ));
            }
            fmt_info = Some((channels, sample_rate));
        } else if chunk_id == b"data" {
            data_slice = Some(payload);
        }

        // RIFF chunks are padded to an even byte boundary.
        let padded_size = chunk_size.saturating_add(chunk_size & 1);
        offset = payload_start.saturating_add(padded_size);
    }

    let (channels, sample_rate) = fmt_info
        .ok_or_else(|| JuError::ValidationError("WAV file is missing fmt chunk".to_string()))?;
    let data = data_slice
        .ok_or_else(|| JuError::ValidationError("WAV file is missing data chunk".to_string()))?;
    let frame_bytes = usize::from(channels) * usize::from(WAV_BYTES_PER_SAMPLE as u16);
    if data.is_empty() || !data.len().is_multiple_of(frame_bytes) {
        return Err(JuError::ValidationError(
            "WAV data chunk is empty or misaligned".to_string(),
        ));
    }

    let mut mono = Vec::with_capacity(data.len() / frame_bytes);
    let inv_channels = 1.0_f32 / f32::from(channels);
    for frame in data.chunks_exact(frame_bytes) {
        let mut sum = 0.0_f32;
        let (chunks, _) = frame.as_chunks::<2>();
        for &[b0, b1] in chunks {
            let s = i16::from_le_bytes([b0, b1]);
            sum += f32::from(s) / PCM16_SCALE;
        }
        mono.push(sum * inv_channels);
    }

    Ok((mono, sample_rate))
}

/// Drops entries older than [`LOG_RETENTION_MS`] and returns their ids; future entries stay.
pub fn prune_expired_log(entries: &mut Vec<UtteranceLogEntry>, now_ms: u64) -> Vec<String> {
    let mut removed = Vec::new();
    entries.retain(|entry| {
        let expired = now_ms.saturating_sub(entry.recorded_at_ms) > LOG_RETENTION_MS;
        if expired {
            removed.push(entry.id.clone());
        }
        !expired
    });
    removed
}

/// Ids of log entries whose audio was saved.
pub fn log_audio_ids(entries: &[UtteranceLogEntry]) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| entry.has_audio)
        .map(|entry| entry.id.clone())
        .collect()
}

/// Adds an entry at the front, replacing any entry with the same id.
pub fn push_log_entry(entries: &mut Vec<UtteranceLogEntry>, entry: UtteranceLogEntry) {
    entries.retain(|existing| existing.id != entry.id);
    entries.insert(0, entry);
}

fn validate_unique_ids<'a>(ids: impl Iterator<Item = &'a str>, file: &str) -> JuResult<()> {
    let mut seen = HashSet::new();
    for id in ids {
        validate_utterance_id(id)?;
        if !seen.insert(id) {
            return Err(JuError::ValidationError(format!(
                "duplicate id {id:?} in {file}"
            )));
        }
    }
    Ok(())
}

/// Parses `log.json`, rejecting malformed or duplicate ids.
pub fn parse_log_json(json: &str) -> JuResult<Vec<UtteranceLogEntry>> {
    let entries: Vec<UtteranceLogEntry> = serde_json::from_str(json)
        .map_err(|err| JuError::ValidationError(format!("invalid log JSON: {err}")))?;
    validate_unique_ids(entries.iter().map(|e| e.id.as_str()), "log.json")?;
    Ok(entries)
}

/// Serializes the utterance log to pretty-printed JSON.
pub fn serialize_log_json(entries: &[UtteranceLogEntry]) -> JuResult<String> {
    serde_json::to_string_pretty(entries)
        .map_err(|err| JuError::ValidationError(format!("failed to serialize log: {err}")))
}

/// Parses `stock.json`, rejecting malformed or duplicate ids.
pub fn parse_stock_json(json: &str) -> JuResult<Vec<StockedUtterance>> {
    let stock: Vec<StockedUtterance> = serde_json::from_str(json)
        .map_err(|err| JuError::ValidationError(format!("invalid stock JSON: {err}")))?;
    validate_unique_ids(stock.iter().map(|s| s.id.as_str()), "stock.json")?;
    Ok(stock)
}

/// Serializes the stock to pretty-printed JSON.
pub fn serialize_stock_json(stock: &[StockedUtterance]) -> JuResult<String> {
    serde_json::to_string_pretty(stock)
        .map_err(|err| JuError::ValidationError(format!("failed to serialize stock: {err}")))
}

fn trainability_error(issue: TrainabilityIssue) -> JuError {
    let message = match issue {
        TrainabilityIssue::TooShort => "utterance is too short for training",
        TrainabilityIssue::TooLong => "utterance is longer than 30 seconds",
    };
    JuError::ValidationError(message.to_string())
}

/// Builds a stock item from a log entry after validating id, length and text.
pub fn stock_from_log(
    entry: &UtteranceLogEntry,
    transcription: &str,
    stocked_at: &str,
) -> JuResult<StockedUtterance> {
    validate_utterance_id(&entry.id)?;
    check_trainable_duration(entry.duration_ms).map_err(trainability_error)?;
    let transcription = normalize_transcription(transcription)?;
    Ok(StockedUtterance {
        id: entry.id.clone(),
        recorded_at: entry.recorded_at.clone(),
        stocked_at: stocked_at.to_string(),
        transcription,
        raw_text: entry.raw_text.clone(),
        duration_ms: entry.duration_ms,
        exported_at: None,
    })
}

fn apply_transcription(item: &mut StockedUtterance, transcription: String) {
    if item.transcription != transcription {
        item.transcription = transcription;
        item.exported_at = None;
    }
}

/// Inserts a new item at the front, or only updates the text of an existing one.
/// Returns `true` when the item was newly inserted.
pub fn upsert_stock(stock: &mut Vec<StockedUtterance>, item: StockedUtterance) -> bool {
    if let Some(existing) = stock.iter_mut().find(|s| s.id == item.id) {
        apply_transcription(existing, item.transcription);
        false
    } else {
        stock.insert(0, item);
        true
    }
}

/// Updates the text of a stocked item; returns `Ok(false)` if the id is not stocked.
pub fn set_stock_transcription(
    stock: &mut [StockedUtterance],
    id: &str,
    transcription: &str,
) -> JuResult<bool> {
    let transcription = normalize_transcription(transcription)?;
    match stock.iter_mut().find(|s| s.id == id) {
        Some(item) => {
            apply_transcription(item, transcription);
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Removes a stocked item; returns whether it existed.
pub fn remove_stock(stock: &mut Vec<StockedUtterance>, id: &str) -> bool {
    let before = stock.len();
    stock.retain(|s| s.id != id);
    stock.len() != before
}

/// Sets `exported_at` on the given ids.
pub fn mark_exported(stock: &mut [StockedUtterance], ids: &[String], exported_at: &str) {
    let targets: HashSet<&str> = ids.iter().map(String::as_str).collect();
    for item in stock.iter_mut().filter(|s| targets.contains(s.id.as_str())) {
        item.exported_at = Some(exported_at.to_string());
    }
}

/// Counts and total duration of the stock.
pub fn summarize_stock(stock: &[StockedUtterance]) -> StockSummary {
    StockSummary {
        count: stock.len(),
        total_duration_ms: stock.iter().map(|s| s.duration_ms).sum(),
        unexported_count: stock.iter().filter(|s| s.exported_at.is_none()).count(),
    }
}

/// FNV-1a 64-bit hash (stable across Rust versions, unlike `DefaultHasher`).
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(FNV_OFFSET_BASIS, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
    })
}

/// Deterministically assigns an id to the train or validation split.
pub fn assign_split(id: &str) -> DatasetSplit {
    let hash = fnv1a64(id.as_bytes());
    let unit = (hash >> SPLIT_HASH_SHIFT) as f64 / (1u64 << SPLIT_HASH_BITS) as f64;
    if unit < EXPORT_EVAL_RATIO {
        DatasetSplit::Validation
    } else {
        DatasetSplit::Train
    }
}

/// Selects stock items to export, oldest `recorded_at` first (ties by id).
pub fn select_for_export(stock: &[StockedUtterance], only_unexported: bool) -> Vec<ExportRow> {
    let mut rows: Vec<ExportRow> = stock
        .iter()
        .filter(|s| !only_unexported || s.exported_at.is_none())
        .map(|s| ExportRow {
            id: s.id.clone(),
            transcription: s.transcription.clone(),
            split: assign_split(&s.id),
            recorded_at: s.recorded_at.clone(),
            duration_ms: s.duration_ms,
            raw_text: s.raw_text.clone(),
        })
        .collect();
    rows.sort_by(|a, b| {
        a.recorded_at
            .cmp(&b.recorded_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

/// Name of the export folder created inside the chosen parent directory.
pub fn export_dir_name(now_ms: u64) -> String {
    format!("{EXPORT_DIR_PREFIX}{}Z", utc_compact_timestamp(now_ms))
}

fn audio_file_name(id: &str) -> String {
    format!("audio/{id}.wav")
}

fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// Builds `metadata.csv` (RFC 4180 quoting, LF line endings).
pub fn build_metadata_csv(rows: &[ExportRow]) -> String {
    let mut out = String::from(METADATA_CSV_HEADER);
    out.push('\n');
    for row in rows {
        out.push_str(&csv_field(&audio_file_name(&row.id)));
        out.push(',');
        out.push_str(&csv_field(&row.transcription));
        out.push(',');
        out.push_str(row.split.as_str());
        out.push('\n');
    }
    out
}

#[derive(Serialize)]
struct ManifestLine<'a> {
    id: &'a str,
    file_name: String,
    transcription: &'a str,
    split: &'static str,
    recorded_at: &'a str,
    duration_ms: u64,
    raw_text: &'a str,
    source: &'static str,
    ju_version: &'a str,
}

/// Builds `ju_manifest.jsonl`: one JSON object per line, each ending in LF.
pub fn build_manifest_jsonl(rows: &[ExportRow], ju_version: &str) -> JuResult<String> {
    let mut out = String::new();
    for row in rows {
        let line = ManifestLine {
            id: &row.id,
            file_name: audio_file_name(&row.id),
            transcription: &row.transcription,
            split: row.split.as_str(),
            recorded_at: &row.recorded_at,
            duration_ms: row.duration_ms,
            raw_text: &row.raw_text,
            source: SOURCE_NAME,
            ju_version,
        };
        let json = serde_json::to_string(&line)
            .map_err(|err| JuError::ValidationError(format!("failed to build manifest: {err}")))?;
        out.push_str(&json);
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::audio::service::TARGET_SAMPLE_RATE_HZ;

    fn log_entry(id: &str, recorded_at_ms: u64, duration_ms: u64) -> UtteranceLogEntry {
        UtteranceLogEntry {
            id: id.to_string(),
            recorded_at: format!("2026-01-01T00:00:{:02}Z", recorded_at_ms % 60),
            recorded_at_ms,
            duration_ms,
            raw_text: format!("raw {id}"),
            source_text: format!("source {id}"),
            has_audio: true,
        }
    }

    fn stock_item(id: &str, recorded_at: &str, exported_at: Option<&str>) -> StockedUtterance {
        StockedUtterance {
            id: id.to_string(),
            recorded_at: recorded_at.to_string(),
            stocked_at: "2026-01-02T00:00:00Z".to_string(),
            transcription: format!("text {id}"),
            raw_text: format!("raw {id}"),
            duration_ms: 1_000,
            exported_at: exported_at.map(str::to_string),
        }
    }

    fn row(id: &str, transcription: &str) -> ExportRow {
        ExportRow {
            id: id.to_string(),
            transcription: transcription.to_string(),
            split: DatasetSplit::Train,
            recorded_at: "2026-01-01T00:00:00Z".to_string(),
            duration_ms: 1_500,
            raw_text: "raw".to_string(),
        }
    }

    // --- T2 ---

    #[test]
    fn trainable_duration_bounds() {
        assert_eq!(
            check_trainable_duration(199),
            Err(TrainabilityIssue::TooShort)
        );
        assert_eq!(check_trainable_duration(200), Ok(()));
        assert_eq!(check_trainable_duration(30_000), Ok(()));
        assert_eq!(
            check_trainable_duration(30_001),
            Err(TrainabilityIssue::TooLong)
        );
    }

    #[test]
    fn normalize_transcription_replaces_newlines_and_tabs() {
        assert_eq!(normalize_transcription("a\r\nb\tc\nd").unwrap(), "a  b c d");
    }

    #[test]
    fn normalize_transcription_trims_surrounding_whitespace() {
        assert_eq!(
            normalize_transcription("  \n こんにちは \t").unwrap(),
            "こんにちは"
        );
    }

    #[test]
    fn normalize_transcription_rejects_empty_and_blank() {
        assert!(normalize_transcription("").is_err());
        assert!(normalize_transcription(" \r\n\t ").is_err());
    }

    #[test]
    fn normalize_transcription_length_limit() {
        let ok = "あ".repeat(500);
        assert_eq!(normalize_transcription(&ok).unwrap(), ok);
        assert!(normalize_transcription(&"あ".repeat(501)).is_err());
    }

    #[test]
    fn normalize_transcription_rejects_control_characters() {
        assert!(normalize_transcription("a\0b").is_err());
        assert!(normalize_transcription("a\u{7}b").is_err());
    }

    #[test]
    fn validate_utterance_id_accepts_history_ids() {
        assert!(validate_utterance_id("rec-1765170000000-3").is_ok());
        assert!(validate_utterance_id("A_z-09").is_ok());
        assert!(validate_utterance_id(&"a".repeat(64)).is_ok());
    }

    #[test]
    fn validate_utterance_id_rejects_unsafe_ids() {
        for bad in [
            "",
            &"a".repeat(65),
            "..",
            "a/b",
            "a\\b",
            "a b",
            "録音",
            "a\0",
            "../x",
        ] {
            assert!(
                validate_utterance_id(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    // --- T3 ---

    #[test]
    fn pcm16_clamps() {
        let out = f32_to_pcm16(&[1.5, -1.5, 1.0, -1.0, 0.0, f32::NAN]);
        assert_eq!(out, vec![32_767, -32_767, 32_767, -32_767, 0, 0]);
    }

    #[test]
    fn wav_header_fields() {
        let samples = [0i16, 1, -1, i16::MAX, i16::MIN];
        let wav = encode_wav_pcm16_mono(&samples, TARGET_SAMPLE_RATE_HZ);
        let u16_at = |i: usize| u16::from_le_bytes([wav[i], wav[i + 1]]);
        let u32_at = |i: usize| u32::from_le_bytes([wav[i], wav[i + 1], wav[i + 2], wav[i + 3]]);

        assert_eq!(wav.len(), 44 + samples.len() * 2);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(u32_at(4) as usize, wav.len() - 8);
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u32_at(16), 16);
        assert_eq!(u16_at(20), 1);
        assert_eq!(u16_at(22), 1);
        assert_eq!(u32_at(24), 16_000);
        assert_eq!(u32_at(28), 32_000);
        assert_eq!(u16_at(32), 2);
        assert_eq!(u16_at(34), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32_at(40) as usize, samples.len() * 2);
        assert_eq!(i16::from_le_bytes([wav[44 + 6], wav[44 + 7]]), i16::MAX);
        assert_eq!(i16::from_le_bytes([wav[44 + 8], wav[44 + 9]]), i16::MIN);
    }

    #[test]
    fn decode_wav_roundtrips_and_rejects_invalid_inputs() {
        let samples = [0i16, 16_384, -16_384, i16::MAX, i16::MIN];
        let wav = encode_wav_pcm16_mono(&samples, 16_000);
        let (decoded, rate) = decode_wav_pcm16_mono(&wav).expect("valid wav should decode");
        assert_eq!(rate, 16_000);
        assert_eq!(decoded.len(), samples.len());
        assert!((decoded[1] - 0.5).abs() < 1e-4);
        assert!((decoded[2] + 0.5).abs() < 1e-4);

        // Invalid header
        assert!(matches!(
            decode_wav_pcm16_mono(b"NOT_A_WAV_FILE"),
            Err(JuError::ValidationError(_))
        ));

        // Non-PCM16 format (audio_format = 3 IEEE float)
        let mut non_pcm = wav.clone();
        non_pcm[20..22].copy_from_slice(&3u16.to_le_bytes());
        assert!(matches!(
            decode_wav_pcm16_mono(&non_pcm),
            Err(JuError::ValidationError(_))
        ));

        // Missing data chunk
        assert!(matches!(
            decode_wav_pcm16_mono(&wav[..36]),
            Err(JuError::ValidationError(_))
        ));

        // Empty data chunk
        let empty_wav = encode_wav_pcm16_mono(&[], 16_000);
        assert!(matches!(
            decode_wav_pcm16_mono(&empty_wav),
            Err(JuError::ValidationError(_))
        ));
    }

    // --- T4 ---

    #[test]
    fn prune_expired_log_entries() {
        let now = 100_000_000;
        let mut entries = vec![
            log_entry("future", now + 5, 1_000),
            log_entry("exact", now - LOG_RETENTION_MS, 1_000),
            log_entry("expired", now - LOG_RETENTION_MS - 1, 1_000),
            log_entry("recent", now - 1, 1_000),
        ];
        let removed = prune_expired_log(&mut entries, now);
        assert_eq!(removed, vec!["expired".to_string()]);
        let ids: Vec<_> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["future", "exact", "recent"]);
    }

    #[test]
    fn log_audio_ids_and_push_log_entry() {
        let mut entries = vec![log_entry("a", 1, 1_000)];
        let mut no_audio = log_entry("b", 2, 100);
        no_audio.has_audio = false;
        push_log_entry(&mut entries, no_audio);
        push_log_entry(&mut entries, log_entry("c", 3, 1_000));
        let mut replaced = log_entry("a", 4, 2_000);
        replaced.raw_text = "new".to_string();
        push_log_entry(&mut entries, replaced);

        let ids: Vec<_> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "c", "b"]);
        assert_eq!(entries[0].raw_text, "new");
        assert_eq!(
            log_audio_ids(&entries),
            vec!["a".to_string(), "c".to_string()]
        );
    }

    // --- T5 ---

    #[test]
    fn assign_split_is_stable() {
        for id in ["rec-1", "rec-1765170000000-3", "x"] {
            assert_eq!(assign_split(id), assign_split(id));
        }
        // FNV-1a 64 reference vectors.
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn assign_split_ratio() {
        let total = 10_000;
        let validation = (0..total)
            .filter(|i| assign_split(&format!("rec-{i}")) == DatasetSplit::Validation)
            .count();
        let ratio = validation as f64 / f64::from(total);
        assert!((0.07..=0.13).contains(&ratio), "ratio was {ratio}");
    }

    // --- T6 ---

    #[test]
    fn metadata_csv_header_and_plain_rows() {
        let mut validation = row("rec-2", "二つ目");
        validation.split = DatasetSplit::Validation;
        let csv = build_metadata_csv(&[row("rec-1", "こんにちは"), validation]);
        assert_eq!(
            csv,
            "file_name,transcription,split\naudio/rec-1.wav,こんにちは,train\naudio/rec-2.wav,二つ目,validation\n"
        );
        assert_eq!(build_metadata_csv(&[]), "file_name,transcription,split\n");
    }

    #[test]
    fn metadata_csv_quotes_special_characters() {
        let csv = build_metadata_csv(&[
            row("a", "x,y"),
            row("b", "say \"hi\""),
            row("c", "line\nbreak"),
            row("d", "cr\rhere"),
        ]);
        let expected = "file_name,transcription,split\n\
            audio/a.wav,\"x,y\",train\n\
            audio/b.wav,\"say \"\"hi\"\"\",train\n\
            audio/c.wav,\"line\nbreak\",train\n\
            audio/d.wav,\"cr\rhere\",train\n";
        assert_eq!(csv, expected);
    }

    #[test]
    fn manifest_jsonl_lines_parse_with_all_fields() {
        let mut second = row("rec-2", "改行\"引用\"");
        second.split = DatasetSplit::Validation;
        let jsonl = build_manifest_jsonl(&[row("rec-1", "一"), second], "1.2.3").unwrap();
        assert!(jsonl.ends_with('\n'));
        assert!(!jsonl.contains('\r'));
        let lines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(lines.len(), 2);

        let v: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        let obj = v.as_object().unwrap();
        assert_eq!(obj.len(), 9);
        assert_eq!(obj["id"], "rec-2");
        assert_eq!(obj["file_name"], "audio/rec-2.wav");
        assert_eq!(obj["transcription"], "改行\"引用\"");
        assert_eq!(obj["split"], "validation");
        assert_eq!(obj["recorded_at"], "2026-01-01T00:00:00Z");
        assert_eq!(obj["duration_ms"], 1_500);
        assert_eq!(obj["raw_text"], "raw");
        assert_eq!(obj["source"], "ju");
        assert_eq!(obj["ju_version"], "1.2.3");

        let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["split"], "train");
    }

    #[test]
    fn manifest_jsonl_empty_rows() {
        assert_eq!(build_manifest_jsonl(&[], "0.1.0").unwrap(), "");
    }

    #[test]
    fn export_dir_name_epoch() {
        assert_eq!(export_dir_name(0), "ju-dataset-19700101-000000Z");
    }

    #[test]
    fn export_dir_name_leap_day_and_truncates_millis() {
        // 2024-02-29T12:34:56.789Z
        assert_eq!(
            export_dir_name(1_709_210_096_789),
            "ju-dataset-20240229-123456Z"
        );
        // 2024-03-01T00:00:00.000Z
        assert_eq!(
            export_dir_name(1_709_251_200_000),
            "ju-dataset-20240301-000000Z"
        );
    }

    #[test]
    fn export_dir_name_year_end_does_not_roll_over() {
        // 2023-12-31T23:59:59.999Z
        assert_eq!(
            export_dir_name(1_704_067_199_999),
            "ju-dataset-20231231-235959Z"
        );
        assert_eq!(
            export_dir_name(1_704_067_200_000),
            "ju-dataset-20240101-000000Z"
        );
    }

    // --- T7 ---

    #[test]
    fn stock_from_log_validates_inputs() {
        let entry = log_entry("rec-1", 1, 1_000);
        let item = stock_from_log(&entry, " 正解\n", "2026-01-02T00:00:00Z").unwrap();
        assert_eq!(item.transcription, "正解");
        assert_eq!(item.id, "rec-1");
        assert_eq!(item.raw_text, entry.raw_text);
        assert_eq!(item.recorded_at, entry.recorded_at);
        assert_eq!(item.exported_at, None);

        assert!(stock_from_log(&log_entry("rec-1", 1, 199), "x", "t").is_err());
        assert!(stock_from_log(&log_entry("rec-1", 1, 30_001), "x", "t").is_err());
        assert!(stock_from_log(&log_entry("../x", 1, 1_000), "x", "t").is_err());
        assert!(stock_from_log(&entry, "  ", "t").is_err());
    }

    #[test]
    fn stock_upsert_inserts_new_at_front_and_updates_existing_text_only() {
        let mut stock = vec![stock_item("a", "2026-01-01T00:00:00Z", None)];
        assert!(upsert_stock(
            &mut stock,
            stock_item("b", "2026-01-01T00:00:01Z", None)
        ));
        assert_eq!(stock[0].id, "b");

        let mut update = stock_item("a", "changed", None);
        update.transcription = "新しい".to_string();
        update.raw_text = "changed".to_string();
        assert!(!upsert_stock(&mut stock, update));
        assert_eq!(stock.len(), 2);
        assert_eq!(stock[1].transcription, "新しい");
        assert_eq!(stock[1].raw_text, "raw a");
        assert_eq!(stock[1].recorded_at, "2026-01-01T00:00:00Z");
    }

    #[test]
    fn stock_upsert_resets_or_keeps_exported_at() {
        let mut stock = vec![stock_item("a", "r", Some("e"))];
        assert!(!upsert_stock(&mut stock, stock_item("a", "r", None)));
        assert_eq!(stock[0].exported_at.as_deref(), Some("e"));

        let mut changed = stock_item("a", "r", None);
        changed.transcription = "別".to_string();
        upsert_stock(&mut stock, changed);
        assert_eq!(stock[0].exported_at, None);
    }

    #[test]
    fn stock_set_transcription_resets_or_keeps_exported_at() {
        let mut stock = vec![stock_item("a", "r", Some("e"))];
        assert!(set_stock_transcription(&mut stock, "a", " text a\n").unwrap());
        assert_eq!(stock[0].exported_at.as_deref(), Some("e"));

        assert!(set_stock_transcription(&mut stock, "a", "直した").unwrap());
        assert_eq!(stock[0].transcription, "直した");
        assert_eq!(stock[0].exported_at, None);

        assert!(!set_stock_transcription(&mut stock, "missing", "x").unwrap());
        assert!(set_stock_transcription(&mut stock, "a", "").is_err());
        assert_eq!(stock[0].transcription, "直した");
    }

    #[test]
    fn stock_remove_and_mark_exported() {
        let mut stock = vec![
            stock_item("a", "r1", None),
            stock_item("b", "r2", None),
            stock_item("c", "r3", Some("old")),
        ];
        assert!(remove_stock(&mut stock, "b"));
        assert!(!remove_stock(&mut stock, "b"));
        assert_eq!(stock.len(), 2);

        mark_exported(&mut stock, &["a".to_string(), "c".to_string()], "now");
        assert!(stock
            .iter()
            .all(|s| s.exported_at.as_deref() == Some("now")));
    }

    #[test]
    fn stock_select_for_export_filters_and_orders() {
        let stock = vec![
            stock_item("z", "2026-01-01T00:00:02Z", None),
            stock_item("b", "2026-01-01T00:00:01Z", None),
            stock_item("a", "2026-01-01T00:00:01Z", Some("e")),
            stock_item("c", "2026-01-01T00:00:00Z", None),
        ];
        let all: Vec<_> = select_for_export(&stock, false)
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(all, vec!["c", "a", "b", "z"]);

        let rows = select_for_export(&stock, true);
        let ids: Vec<_> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["c", "b", "z"]);
        assert_eq!(rows[0].split, assign_split("c"));
        assert_eq!(rows[0].transcription, "text c");
        assert_eq!(rows[0].raw_text, "raw c");
        assert_eq!(rows[0].duration_ms, 1_000);
    }

    #[test]
    fn stock_summarize() {
        let mut stock = vec![stock_item("a", "r", None), stock_item("b", "r", Some("e"))];
        stock[1].duration_ms = 2_500;
        assert_eq!(
            summarize_stock(&stock),
            StockSummary {
                count: 2,
                total_duration_ms: 3_500,
                unexported_count: 1
            }
        );
        assert_eq!(summarize_stock(&[]), StockSummary::default());
    }

    #[test]
    fn parse_log_json_round_trip() {
        let entries = vec![log_entry("rec-2", 2, 1_000), log_entry("rec-1", 1, 100)];
        let json = serialize_log_json(&entries).unwrap();
        assert_eq!(parse_log_json(&json).unwrap(), entries);
        assert_eq!(parse_log_json("[]").unwrap(), vec![]);
    }

    #[test]
    fn parse_log_json_rejects_bad_ids_duplicates_and_broken_json() {
        let bad = serde_json::to_string(&[log_entry("../x", 1, 1_000)]).unwrap();
        assert!(parse_log_json(&bad).is_err());
        let dup = serde_json::to_string(&[log_entry("a", 1, 1), log_entry("a", 2, 2)]).unwrap();
        assert!(parse_log_json(&dup).is_err());
        assert!(parse_log_json("[{").is_err());
        assert!(parse_log_json("{}").is_err());
    }

    #[test]
    fn parse_stock_json_round_trip() {
        let stock = vec![stock_item("a", "r", Some("e")), stock_item("b", "r", None)];
        let json = serialize_stock_json(&stock).unwrap();
        assert_eq!(parse_stock_json(&json).unwrap(), stock);
    }

    #[test]
    fn parse_stock_json_rejects_bad_ids_duplicates_and_broken_json() {
        let bad = serde_json::to_string(&[stock_item("../x", "r", None)]).unwrap();
        assert!(parse_stock_json(&bad).is_err());
        let dup = serde_json::to_string(&[stock_item("a", "r", None), stock_item("a", "r", None)])
            .unwrap();
        assert!(parse_stock_json(&dup).is_err());
        assert!(parse_stock_json("not json").is_err());
    }
}
