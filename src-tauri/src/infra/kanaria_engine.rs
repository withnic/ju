use std::path::Path;

use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::shared::error::{JuError, JuResult};
use sherpa_onnx::{
    OfflineModelConfig, OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig,
};

use super::model_download::{verify_file, Artifact, KANARIA_FILES};
use super::storage::validate_existing_file_within_base;
use super::whisper_engine::normalize_native_path;

const ENCODER_THREADS: i32 = 4;
const MIN_SAMPLES: usize = 1_360;
const MAX_SAMPLES: usize = 60 * TARGET_SAMPLE_RATE_HZ as usize;

pub(super) struct KanariaEngine(OfflineRecognizer);

impl KanariaEngine {
    pub(super) fn load(manifest: &Path) -> JuResult<Self> {
        let directory = manifest.parent().ok_or_else(|| {
            JuError::ValidationError("Kanaria のモデルフォルダが見つかりません".into())
        })?;
        let [_, encoder, decoder, joiner, tokens] = &KANARIA_FILES;

        let config = OfflineRecognizerConfig {
            model_config: OfflineModelConfig {
                transducer: OfflineTransducerModelConfig {
                    encoder: Some(checked_asset(directory, encoder)?),
                    decoder: Some(checked_asset(directory, decoder)?),
                    joiner: Some(checked_asset(directory, joiner)?),
                },
                tokens: Some(checked_asset(directory, tokens)?),
                model_type: Some("transducer".into()),
                provider: Some("cpu".into()),
                num_threads: ENCODER_THREADS,
                ..OfflineModelConfig::default()
            },
            decoding_method: Some("greedy_search".into()),
            ..OfflineRecognizerConfig::default()
        };
        OfflineRecognizer::create(&config)
            .map(Self)
            .ok_or_else(|| JuError::InferenceError("Kanaria を初期化できませんでした".into()))
    }

    pub(super) fn transcribe(&self, samples: &[f32]) -> JuResult<String> {
        if !(MIN_SAMPLES..=MAX_SAMPLES).contains(&samples.len()) {
            return Err(JuError::AudioError(
                "Kanaria が認識できる録音時間は約 0.09〜60 秒です".into(),
            ));
        }

        let stream = self.0.create_stream();
        stream.accept_waveform(TARGET_SAMPLE_RATE_HZ as i32, samples);
        self.0.decode(&stream);
        stream
            .get_result()
            .map(|result| result.text.trim().to_owned())
            .ok_or_else(|| {
                JuError::InferenceError("Kanaria の認識結果を取得できませんでした".into())
            })
    }
}

fn checked_asset(directory: &Path, artifact: &Artifact) -> JuResult<String> {
    let path = directory.join(artifact.filename);
    verify_file(&path, artifact).map_err(JuError::ValidationError)?;
    let path =
        validate_existing_file_within_base(directory, &path.to_string_lossy(), artifact.filename)?;
    Ok(normalize_native_path(&path))
}
