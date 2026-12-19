use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelPreset {
    Whisper,
    KotobaWhisper,
    Kanaria,
    Plamo,
}

#[derive(Clone, Copy)]
pub(super) struct Artifact {
    pub(super) source: &'static str,
    pub(super) filename: &'static str,
    pub(super) bytes: u64,
    pub(super) sha256: &'static str,
}

impl ModelPreset {
    pub fn available(self) -> bool {
        match self {
            Self::Whisper | Self::KotobaWhisper => cfg!(feature = "real-whisper"),
            Self::Kanaria => cfg!(feature = "onnx-asr"),
            Self::Plamo => true,
        }
    }

    fn artifact(self) -> Artifact {
        match self {
            Self::Whisper => Artifact {
                source: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1",
                filename: "ggml-large-v3-turbo-q5_0.bin",
                bytes: 574_041_195,
                sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
            },
            Self::KotobaWhisper => Artifact {
                source: "https://huggingface.co/kotoba-tech/kotoba-whisper-v2.0-ggml/resolve/e3a0cf6a62b95911703cfb97d819292e058f12c3",
                filename: "ggml-kotoba-whisper-v2.0.bin",
                bytes: 1_519_521_155,
                sha256: "eff70a8a236e731abba774ba71e1f6d0fce53302137208c32207e694e0bf4546",
            },
            Self::Kanaria => KANARIA_FILES[0],
            Self::Plamo => Artifact {
                source: "https://huggingface.co/pfnet/plamo-3-translate-0.8b-GGUF/resolve/437115d67f543bcf630eac1cdc0735f8cdee4b2e",
                filename: "plamo-3-translate-0.8b-Q4_K_M.gguf",
                bytes: 573_126_848,
                sha256: "70891ec70dc7ab4205745a38307867c2881b99239f20327927633abfe4bc9ec6",
            },
        }
    }
}

const KANARIA_SOURCE: &str =
    "https://huggingface.co/Parakeet-Inc/kanaria/resolve/fcacf1edea2ba8d3446a0bf5968a8c6e721dca7d/onnx/v1_0";
const KANARIA_DIRECTORY: &str = "kanaria-v1.0-int8";
pub(super) const KANARIA_FILES: [Artifact; 5] = [
    Artifact {
        source: KANARIA_SOURCE,
        filename: "model.json",
        bytes: 4_044,
        sha256: "5e3a9e0a4844cd766e5494948716eea51bfeaaf4aeeb7befc33bcc0bbad20fec",
    },
    Artifact {
        source: KANARIA_SOURCE,
        filename: "encoder.q8.onnx",
        bytes: 264_416_316,
        sha256: "462b7554baad4a64ec9272cfe5126904c296c5be7e6ca6ada9aa4709d33af115",
    },
    Artifact {
        source: KANARIA_SOURCE,
        filename: "decoder.onnx",
        bytes: 11_796_276,
        sha256: "c707b1ec5a984187731492ffe7fdcf71d07c3100d00994df95407dd0814b456b",
    },
    Artifact {
        source: KANARIA_SOURCE,
        filename: "joiner.onnx",
        bytes: 10_748_942,
        sha256: "d5adbd7cc44de800307c89b55dfc3f6aa7888b071c553e367618c563d5f9071e",
    },
    Artifact {
        source: KANARIA_SOURCE,
        filename: "tokens.txt",
        bytes: 45_861,
        sha256: "591d1ef10411dda0bda1d01c3d7f17d3e6b9bdf4127b617186fae724fd1ba254",
    },
];

const MODEL_PRESETS: [(&str, ModelPreset); 4] = [
    ("whisper", ModelPreset::Whisper),
    ("kotoba_whisper", ModelPreset::KotobaWhisper),
    ("kanaria", ModelPreset::Kanaria),
    ("plamo", ModelPreset::Plamo),
];

pub fn available_presets() -> impl Iterator<Item = &'static str> {
    MODEL_PRESETS
        .into_iter()
        .filter(|(_, preset)| preset.available())
        .map(|(key, _)| key)
}

pub(super) static INSTALL_LOCK: Mutex<()> = Mutex::new(());
const BUFFER_SIZE: usize = 64 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);

pub fn installed_paths(directory: &Path) -> impl Iterator<Item = (&'static str, PathBuf)> + '_ {
    MODEL_PRESETS
        .into_iter()
        .filter(|(_, preset)| preset.available())
        .filter_map(move |(key, preset)| {
            if matches!(preset, ModelPreset::Kanaria) {
                let directory = directory.join(KANARIA_DIRECTORY);
                return KANARIA_FILES
                    .iter()
                    .all(|file| {
                        fs::symlink_metadata(directory.join(file.filename)).is_ok_and(|metadata| {
                            metadata.is_file() && metadata.len() == file.bytes
                        })
                    })
                    .then(|| (key, directory.join("model.json")));
            }
            let artifact = preset.artifact();
            let path = directory.join(artifact.filename);
            let metadata = fs::symlink_metadata(&path).ok()?;
            (metadata.is_file() && metadata.len() == artifact.bytes).then_some((key, path))
        })
}

pub fn install(
    directory: &Path,
    preset: ModelPreset,
    progress: impl FnMut(u64),
) -> Result<PathBuf, String> {
    if !preset.available() {
        return Err("このビルドでは選択したモデルを使用できません".into());
    }
    let _guard = INSTALL_LOCK
        .try_lock()
        .map_err(|_| "別のインストールを実行中です".to_string())?;
    fs::create_dir_all(directory).map_err(|err| format!("モデル保存先を作成できません: {err}"))?;
    if matches!(preset, ModelPreset::Kanaria) {
        return install_kanaria(directory, progress);
    }
    let artifact = preset.artifact();
    let destination = directory.join(artifact.filename);
    match fs::symlink_metadata(&destination) {
        Ok(metadata) if metadata.is_file() => {
            let file = File::open(&destination)
                .map_err(|err| format!("インストール済みモデルを開けません: {err}"))?;
            verify_and_copy(file, io::sink(), &artifact, progress).map_err(|err| {
                format!(
                    "{err}。保存済みファイル {} を移動してから再試行してください",
                    destination.display()
                )
            })?;
            return Ok(destination);
        }
        Ok(_) => return Err("モデルの保存先に同名の項目があります".into()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("モデルの保存先を確認できません: {err}")),
    }

    let temporary = download(directory, &artifact, progress)?;
    temporary
        .persist_noclobber(&destination)
        .map_err(|err| format!("モデルの保存を確定できません: {}", err.error))?;
    Ok(destination)
}

fn install_kanaria(directory: &Path, mut progress: impl FnMut(u64)) -> Result<PathBuf, String> {
    let destination = directory.join(KANARIA_DIRECTORY);
    match fs::symlink_metadata(&destination) {
        Ok(metadata) if metadata.is_dir() => {
            for artifact in &KANARIA_FILES {
                verify_file(&destination.join(artifact.filename), artifact).map_err(|err| {
                    format!("{err}。保存済みの Kanaria フォルダーを移動してから再試行してください")
                })?;
            }
            return Ok(destination.join("model.json"));
        }
        Ok(_) => return Err("Kanaria の保存先に同名の項目があります".into()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("Kanaria の保存先を確認できません: {err}")),
    }

    let staging = tempfile::tempdir_in(directory)
        .map_err(|err| format!("Kanaria の一時フォルダーを作成できません: {err}"))?;
    let total: u64 = KANARIA_FILES.iter().map(|file| file.bytes).sum();
    let mut completed = 0;
    for artifact in &KANARIA_FILES {
        let temporary = download(staging.path(), artifact, |percent| {
            progress((completed * 100 + artifact.bytes * percent) / total);
        })?;
        temporary
            .persist_noclobber(staging.path().join(artifact.filename))
            .map_err(|err| format!("Kanaria のファイルを保存できません: {}", err.error))?;
        completed += artifact.bytes;
    }
    fs::rename(staging.path(), &destination)
        .map_err(|err| format!("Kanaria の保存を確定できません: {err}"))?;
    Ok(destination.join("model.json"))
}

pub(super) fn verify_file(path: &Path, artifact: &Artifact) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|err| format!("{} を確認できません: {err}", artifact.filename))?;
    if !metadata.is_file() || metadata.len() != artifact.bytes {
        return Err(format!(
            "{} の種類またはサイズが一致しません",
            artifact.filename
        ));
    }
    let file =
        File::open(path).map_err(|err| format!("{} を開けません: {err}", artifact.filename))?;
    verify_and_copy(file, io::sink(), artifact, |_| {})
        .map_err(|err| format!("{}: {err}", artifact.filename))
}

pub(super) fn download(
    directory: &Path,
    artifact: &Artifact,
    progress: impl FnMut(u64),
) -> Result<tempfile::NamedTempFile, String> {
    let response = reqwest::blocking::Client::builder()
        .https_only(true)
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .and_then(|client| {
            client
                .get(format!("{}/{}", artifact.source, artifact.filename))
                .send()
        })
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|err| format!("ダウンロードに失敗しました: {}", err.without_url()))?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)
        .map_err(|err| format!("一時ファイルを作成できません: {err}"))?;
    verify_and_copy(response, temporary.as_file_mut(), artifact, progress)?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|err| format!("ダウンロードしたファイルを保存できません: {err}"))?;
    Ok(temporary)
}

fn verify_and_copy(
    mut source: impl Read,
    mut destination: impl Write,
    artifact: &Artifact,
    mut progress: impl FnMut(u64),
) -> Result<(), String> {
    let mut buffer = vec![0; BUFFER_SIZE];
    let mut bytes = 0;
    let mut displayed = 0;
    let mut digest = Sha256::new();
    loop {
        let count = source
            .read(&mut buffer)
            .map_err(|err| format!("ファイルの読み取りに失敗しました: {err}"))?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        if bytes > artifact.bytes {
            return Err("ファイルサイズが配布元の情報と一致しません".into());
        }
        digest.update(&buffer[..count]);
        destination
            .write_all(&buffer[..count])
            .map_err(|err| format!("ファイルを書き込めません: {err}"))?;
        let percent = (bytes * 100 / artifact.bytes).min(99);
        if percent != displayed {
            progress(percent);
            displayed = percent;
        }
    }
    if bytes != artifact.bytes || hex::encode(digest.finalize()) != artifact.sha256 {
        return Err("ファイルの内容が配布元の情報と一致しません".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_checks_size_and_digest() {
        let artifact = Artifact {
            source: "",
            filename: "",
            bytes: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        let mut saved = Vec::new();
        verify_and_copy(&b"abc"[..], &mut saved, &artifact, |_| {}).unwrap();
        assert_eq!(saved, b"abc");

        for bad in [&b"ab"[..], &b"abcd"[..], &b"abd"[..]] {
            assert!(verify_and_copy(bad, io::sink(), &artifact, |_| {}).is_err());
        }
    }
}
