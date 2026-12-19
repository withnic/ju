use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::model_download::{download, Artifact, INSTALL_LOCK};

const RELEASE: &str = "b13504";
const SOURCE: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b13504";

fn package() -> Result<(Artifact, PathBuf, PathBuf), String> {
    let (filename, bytes, sha256, executable) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => (
            "llama-b13504-bin-win-cpu-x64.zip",
            27_716_421,
            "f8647c89d4667cfcde779ac2b748cf200972604cb6e3ecda672c04af958f2226",
            PathBuf::from("llama-server.exe"),
        ),
        ("windows", "aarch64") => (
            "llama-b13504-bin-win-cpu-arm64.zip",
            15_550_139,
            "79a7145c4970e3d8e774d2eef8268b77f39c3e36b33fe08a956f2a8eb3e8070a",
            PathBuf::from("llama-server.exe"),
        ),
        ("macos", "aarch64") => (
            "llama-b13504-bin-macos-arm64.tar.gz",
            17_854_526,
            "70aa1778291e8538a2fbb70ab7a932dcee59a0c060bea39b1ffe02efb0b0bc8b",
            Path::new("llama-b13504").join("llama-server"),
        ),
        _ => return Err("この環境では llama-server の自動インストールに対応していません。実行ファイルのパスを指定してください".into()),
    };

    let tar = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or("Windows のシステムフォルダが見つかりません")?;
        root.join("System32").join("tar.exe")
    } else {
        PathBuf::from("/usr/bin/tar")
    };
    Ok((
        Artifact {
            source: SOURCE,
            filename,
            bytes,
            sha256,
        },
        executable,
        tar,
    ))
}

pub fn installed_path(directory: &Path) -> Option<PathBuf> {
    let (_, executable, _) = package().ok()?;
    let installed = directory.join(RELEASE);
    let path = installed.join(executable);
    (fs::symlink_metadata(installed).is_ok_and(|metadata| metadata.is_dir()) && is_file(&path))
        .then_some(path)
}

pub fn install(directory: &Path, progress: impl FnMut(u64)) -> Result<PathBuf, String> {
    let (artifact, executable, tar) = package()?;
    let _guard = INSTALL_LOCK
        .try_lock()
        .map_err(|_| "別のインストールを実行中です".to_string())?;
    let installed = directory.join(RELEASE);
    let destination = installed.join(&executable);
    match fs::symlink_metadata(&installed) {
        Ok(metadata) if metadata.is_dir() && is_file(&destination) => return Ok(destination),
        Ok(_) => {
            return Err(format!(
                "既存のインストールが不完全です。{} を移動してから再試行してください",
                installed.display()
            ))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("llama-server の保存先を確認できません: {err}")),
    }

    fs::create_dir_all(directory)
        .map_err(|err| format!("llama-server の保存先を作成できません: {err}"))?;
    let archive = download(directory, &artifact, progress)?;
    let staging =
        tempfile::tempdir_in(directory).map_err(|err| format!("展開先を作成できません: {err}"))?;

    // The archive is pinned and verified before extraction. Preserve its libraries and symlinks.
    let mut command = Command::new(tar);
    command
        .arg("-xf")
        .arg(archive.path())
        .arg("-C")
        .arg(staging.path());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    }
    let output = command
        .output()
        .map_err(|err| format!("llama-server のアーカイブを展開できません: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "llama-server の展開に失敗しました: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    if !is_file(&staging.path().join(executable)) {
        return Err("アーカイブ内に llama-server の実行ファイルがありません".into());
    }
    fs::rename(staging.path(), &installed)
        .map_err(|err| format!("llama-server の保存を確定できません: {err}"))?;
    Ok(destination)
}

fn is_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}
