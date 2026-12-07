use crate::features::audio::model::{AudioAnalysisResult, AudioMetadata, AudioSkipReason};

/// Target Whisper input sample rate in Hz.
pub const TARGET_SAMPLE_RATE_HZ: u32 = 16_000;

/// Minimum clamped decibel floor for silent or zero-amplitude signals.
pub const MIN_RMS_DB: f32 = -96.0;

fn classify_emotion(normalized_volume: f32, zcr: f32, crest_factor: f32) -> &'static str {
    if normalized_volume < 0.25 && zcr < 0.08 {
        "sadness"
    } else if normalized_volume >= 0.78 && zcr >= 0.14 {
        "excitement"
    } else if normalized_volume >= 0.72 && crest_factor < 2.2 {
        "anger"
    } else if normalized_volume >= 0.50 && zcr >= 0.08 {
        "joy"
    } else {
        "neutral"
    }
}

/// Analyzes 16kHz mono `f32` PCM samples to compute [`AudioMetadata`] and skip decisions.
///
/// Guards against `NaN`/`Inf` samples or thresholds, zero sample rate, empty buffers,
/// utterances shorter than `min_duration_ms`, and RMS below `silence_rms_threshold`.
pub fn analyze_pcm(
    samples: &[f32],
    sample_rate_hz: u32,
    min_duration_ms: u64,
    silence_rms_threshold: f32,
) -> AudioAnalysisResult {
    let invalid_threshold = !silence_rms_threshold.is_finite() || silence_rms_threshold < 0.0;
    let has_non_finite_sample = samples.iter().any(|sample| !sample.is_finite());

    if sample_rate_hz == 0 || invalid_threshold || has_non_finite_sample {
        return AudioAnalysisResult {
            metadata: AudioMetadata {
                duration_ms: 0,
                rms_db: MIN_RMS_DB,
                normalized_volume: 0.0,
                estimated_emotion: "neutral".to_string(),
            },
            rms: 0.0,
            skip_reason: Some(AudioSkipReason::InvalidSamples),
        };
    }

    if samples.is_empty() {
        return AudioAnalysisResult {
            metadata: AudioMetadata {
                duration_ms: 0,
                rms_db: MIN_RMS_DB,
                normalized_volume: 0.0,
                estimated_emotion: "neutral".to_string(),
            },
            rms: 0.0,
            skip_reason: Some(AudioSkipReason::TooShort),
        };
    }

    let duration_ms = ((samples.len() as u128 * 1_000) / u128::from(sample_rate_hz)) as u64;

    let mut sum_sq = 0.0_f64;
    let mut peak = 0.0_f32;
    let mut zero_crossings = 0_usize;

    for (idx, &sample) in samples.iter().enumerate() {
        let s = f64::from(sample);
        sum_sq += s * s;
        peak = peak.max(sample.abs());
        if idx > 0 {
            let prev = samples[idx - 1];
            if (prev >= 0.0) != (sample >= 0.0) {
                zero_crossings += 1;
            }
        }
    }

    let rms = (sum_sq / (samples.len() as f64)).sqrt() as f32;
    let rms_db = if rms <= 0.0 {
        MIN_RMS_DB
    } else {
        (20.0 * rms.log10()).clamp(MIN_RMS_DB, 0.0)
    };
    let normalized_volume = ((rms_db + 60.0) / 60.0).clamp(0.0, 1.0);
    let zcr = if samples.len() > 1 {
        zero_crossings as f32 / (samples.len() - 1) as f32
    } else {
        0.0
    };
    let crest_factor = if rms > 0.0 { peak / rms } else { 1.0 };

    let estimated_emotion = classify_emotion(normalized_volume, zcr, crest_factor).to_string();

    let skip_reason = if duration_ms < min_duration_ms {
        Some(AudioSkipReason::TooShort)
    } else if rms < silence_rms_threshold {
        Some(AudioSkipReason::Silence)
    } else {
        None
    };

    AudioAnalysisResult {
        metadata: AudioMetadata {
            duration_ms,
            rms_db,
            normalized_volume,
            estimated_emotion,
        },
        rms,
        skip_reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alternating_wave(len: usize, amplitude: f32, half_period: usize) -> Vec<f32> {
        (0..len)
            .map(|i| {
                if (i / half_period).is_multiple_of(2) {
                    amplitude
                } else {
                    -amplitude
                }
            })
            .collect()
    }

    #[test]
    fn skips_short_silence_and_non_finite_pcm() {
        let short = vec![0.2_f32; 1_600]; // 100ms at 16kHz
        let res_short = analyze_pcm(&short, TARGET_SAMPLE_RATE_HZ, 250, 0.01);
        assert_eq!(res_short.skip_reason, Some(AudioSkipReason::TooShort));
        assert_eq!(res_short.metadata.duration_ms, 100);

        let silent = vec![0.001_f32; 8_000]; // 500ms below 0.01 threshold
        let res_silent = analyze_pcm(&silent, TARGET_SAMPLE_RATE_HZ, 250, 0.01);
        assert_eq!(res_silent.skip_reason, Some(AudioSkipReason::Silence));

        let with_nan = vec![0.1_f32, f32::NAN, 0.1_f32];
        let res_nan = analyze_pcm(&with_nan, TARGET_SAMPLE_RATE_HZ, 250, 0.01);
        assert_eq!(res_nan.skip_reason, Some(AudioSkipReason::InvalidSamples));

        let with_inf = vec![0.1_f32, f32::INFINITY];
        let res_inf = analyze_pcm(&with_inf, TARGET_SAMPLE_RATE_HZ, 250, 0.01);
        assert_eq!(res_inf.skip_reason, Some(AudioSkipReason::InvalidSamples));
    }

    #[test]
    fn computes_rms_normalized_volume_and_emotion_labels() {
        // Excitement: high amplitude + high zero-crossing rate
        let excited = alternating_wave(8_000, 0.5, 2);
        let res_excited = analyze_pcm(&excited, TARGET_SAMPLE_RATE_HZ, 250, 0.01);
        assert_eq!(res_excited.skip_reason, None);
        assert_eq!(res_excited.metadata.duration_ms, 500);
        assert!(res_excited.metadata.rms_db <= 0.0 && res_excited.metadata.rms_db >= MIN_RMS_DB);
        assert!(
            (0.0..=1.0).contains(&res_excited.metadata.normalized_volume),
            "normalized_volume must be in 0.0..=1.0"
        );
        assert_eq!(res_excited.metadata.estimated_emotion, "excitement");

        // Anger: high amplitude, low crest factor, lower zero-crossing rate
        let angry = alternating_wave(8_000, 0.4, 20);
        let res_angry = analyze_pcm(&angry, TARGET_SAMPLE_RATE_HZ, 250, 0.01);
        assert_eq!(res_angry.skip_reason, None);
        assert_eq!(res_angry.metadata.estimated_emotion, "anger");

        // Joy: moderate amplitude, moderate ZCR
        let joyful = alternating_wave(8_000, 0.08, 4);
        let res_joy = analyze_pcm(&joyful, TARGET_SAMPLE_RATE_HZ, 250, 0.01);
        assert_eq!(res_joy.skip_reason, None);
        assert_eq!(res_joy.metadata.estimated_emotion, "joy");

        // Sadness: low amplitude, low ZCR (just above silence threshold 0.002)
        let sad = alternating_wave(8_000, 0.003, 40);
        let res_sad = analyze_pcm(&sad, TARGET_SAMPLE_RATE_HZ, 250, 0.001);
        assert_eq!(res_sad.skip_reason, None);
        assert_eq!(res_sad.metadata.estimated_emotion, "sadness");

        // Neutral: moderate amplitude, low ZCR
        let neutral = alternating_wave(8_000, 0.08, 40);
        let res_neutral = analyze_pcm(&neutral, TARGET_SAMPLE_RATE_HZ, 250, 0.01);
        assert_eq!(res_neutral.skip_reason, None);
        assert_eq!(res_neutral.metadata.estimated_emotion, "neutral");
    }
}
