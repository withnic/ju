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
    Plamo,
}

pub(super) struct Artifact {
    pub(super) source: &'static str,
    pub(super) filename: &'static str,
    pub(super) bytes: u64,
    pub(super) sha256: &'static str,
}

impl ModelPreset {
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
            Self::Plamo => Artifact {
                source: "https://huggingface.co/pfnet/plamo-3-translate-0.8b-GGUF/resolve/437115d67f543bcf630eac1cdc0735f8cdee4b2e",
                filename: "plamo-3-translate-0.8b-Q4_K_M.gguf",
                bytes: 573_126_848,
                sha256: "70891ec70dc7ab4205745a38307867c2881b99239f20327927633abfe4bc9ec6",
            },
        }
    }
}

pub(super) static INSTALL_LOCK: Mutex<()> = Mutex::new(());
const BUFFER_SIZE: usize = 64 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);

pub fn installed_paths(directory: &Path) -> impl Iterator<Item = (&'static str, PathBuf)> + '_ {
    [
        ("whisper", ModelPreset::Whisper),
        ("kotoba_whisper", ModelPreset::KotobaWhisper),
        ("plamo", ModelPreset::Plamo),
    ]
    .into_iter()
    .filter_map(move |(key, preset)| {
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
    let _guard = INSTALL_LOCK
        .try_lock()
        .map_err(|_| "別のインストールを実行中です".to_string())?;
    let artifact = preset.artifact();
    fs::create_dir_all(directory).map_err(|err| format!("モデル保存先を作成できません: {err}"))?;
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
