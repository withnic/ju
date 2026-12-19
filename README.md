![ju — Local Voice Input & Audio Analysis Platform](docs/assets/banner.png)

# ju（術）

**ju（術）** は、ローカルのカスタム Whisper モデル（GGUF 形式）を読み込み、高精度な音声文字起こし・フィラー除去・日英翻訳/同時出力・音響メタデータ（RMS / dB / 推定感情ラベル）の解析を行い、アクティブウィンドウへの自動ペーストやローカル HTTP エンドポイントへ柔軟に出力できる、完全ローカル動作の常駐音声入力・音声解析プラットフォームです。

- 外部クラウド音声認識 API への音声送信なし（完全ローカル動作）
- UI・アイコン内蔵のシングルバイナリ常駐アプリ（タスクトレイ＋非フォーカス最前面の状態バッジ）
- Toranomaki 辞書（`voice-glossary.yaml`）の直読み＆ホットリロードに対応

---

## クイックスタート（Quick Start）

ビルド済みの Windows 版・macOS 版は [Releases](https://github.com/withnic/ju/releases) からダウンロードできます（CPU 推論版）。使う前に、下の「4. モデルの入手」を見てください。

自分でビルドする場合、Windows では用途に合わせて **2 種類のワンクリックビルド** を用意しています。どちらもリポジトリ直下の `.bat` ファイルを **ダブルクリック** するだけで実行できます。

### 1. インストール不要の単体バイナリ（全部入り）を作って使う

UI・アイコンをすべて内蔵した **インストール不要の単体 `.exe`** を作成します。USB メモリや任意のフォルダに置いてそのまま起動できます。

1. `build-windows-portable.bat` をダブルクリックします。
2. ビルド完了後、`dist\ju.exe` が生成されます。
3. `dist\ju.exe` をダブルクリックして起動します（タスクトレイに常駐し、画面端に状態バッジが表示されます）。

> PowerShell から直接ビルドする場合:
> ```powershell
> powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Target portable
> ```

### 2. Windows インストーラーを作ってインストールする

スタートメニュー登録やアンインストーラー付きの **Windows NSIS インストーラー（`.exe`）** を作成します。

1. `build-windows-installer.bat` をダブルクリックします。
   - 環境内の `cargo-tauri` または `npx @tauri-apps/cli@2.13.0` を自動検出して NSIS インストーラーを生成します。
2. ビルド完了後、`dist\ju_0.1.0_x64-setup.exe`（環境・バージョンに応じたセットアップ `.exe`）が生成されます。
3. 生成されたインストーラーをダブルクリックしてインストールします。

> PowerShell から直接ビルドする場合:
> ```powershell
> powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Target installer
> ```

### 3. 初回セットアップ（3 ステップ）

1. **モデルとマイクを指定**: トレイアイコン（右クリック →「設定を開く」、または左クリック）から設定画面を開き、「参照…」ボタンから Whisper のモデルファイル（例: `C:\Users\me\models\ggml-model.bin`）と入力マイクを選択して保存します。モデルの入手先は下の「4. モデルの入手」を見てください。
2. **辞書・出力先を設定（任意）**: `voice-glossary.yaml` も「参照…」ボタンから選択できます。必要に応じて除外したいフィラー語、出力先（アクティブウィンドウへ貼り付け / HTTP エンドポイント / 両方）を設定します。
3. **音声入力を開始**: 既定ホットキー **`Alt+Space`**（長押し `Hold` モード）を押しながら話し、キーを離すと認識結果がアクティブウィンドウへ自動入力されます。
   - WSL ターミナルを検出すると自動で `Ctrl+Shift+V` に切り替わり、貼り付け後は既定 `150ms` でクリップボードを自動復元します。

#### 先行録音を使う（任意）

話し始めの言葉が欠けるときは、設定の「オーディオ入力」→「先行録音」で「ホットキーを押す前の音声を含める」にチェックを入れます。直前の音声が、ホットキーを押してからの録音につながります。

- 保持時間は **1〜10秒**。まずは既定の **3秒**を試してください。語頭だけ拾いたい場合は1〜2秒、キーを押す数秒前から話し始める場合は5〜10秒が目安です。
- 先行録音は既定でオフです。有効にすると、ju の待機中もマイクを使います。ホットキーを押すまでは直近分をメモリに保持して古い音声から破棄し、ファイル保存や送信は行いません。

### 4. モデルの入手

設定画面の「モデル・翻訳」には、このビルドで使える音声認識モデルが表示されます。

| 配布版 | 音声認識モデル |
| :--- | :--- |
| Windows ONNX 版 | Kanaria v1.0 INT8（CPU） |
| Windows CUDA 版 | Whisper large-v3-turbo または Kotoba-Whisper v2.0（NVIDIA GPU 優先） |
| macOS 版 | Whisper large-v3-turbo または Kotoba-Whisper v2.0（Metal 優先） |

Windows の ONNX 版と CUDA 版は、リリースのファイル名に `-onnx-` または `-cuda-` が入ります。CUDA 版は NVIDIA ドライバーが必要です。CUDA ポータブル版は ZIP を展開し、同梱 DLL と同じフォルダーの `ju.exe` を起動してください。

各版とも、翻訳には PLaMo 3 Translate と `llama-server` を使います。翻訳モデルと `llama-server` のインストールは同じ画面から行えます（Windows x64/ARM64 と Apple Silicon Mac）。

手元のモデルは同じ画面でファイルパスを入力するか、「参照…」で指定できます。自分でダウンロードする場合は、次の配布元を参照してください。

Windows の試験ビルドは `-Features 'real-whisper,onnx-asr'` で Kanaria v1.0 INT8 を有効にできます。公式配布の `encoder.q8.onnx`、`decoder.onnx`、`joiner.onnx`、`tokens.txt`、`model.json` を同じフォルダーに置き、モデル欄で `model.json` を選びます。Kanaria は CPU で日本語を認識します。[公式 Kanaria v1.0](https://huggingface.co/Parakeet-Inc/kanaria/tree/v1.0/onnx/v1_0)

- **Whisper（文字起こし・必須）**: [ggerganov/whisper.cpp](https://huggingface.co/ggerganov/whisper.cpp)（MIT ライセンス）から whisper.cpp 用の標準の Whisper モデル（`ggml-*.bin`）をダウンロードします。迷ったら次のどれかを選んでください。

  | ファイル | 大きさ | 向いている環境 |
  | :--- | :--- | :--- |
  | `ggml-large-v3-turbo.bin` | 1.5 GiB | 精度重視。GPU（CUDA / Metal）がある PC |
  | `ggml-large-v3-turbo-q5_0.bin` | 547 MiB | 精度と速さのバランス。CPU 推論の配布版ならまずこれ |
  | `ggml-small.bin` | 466 MiB | 軽さ重視。性能の低い PC |

  名前が `.en` で終わるモデル（`ggml-small.en.bin` など）は英語専用なので、日本語には使えません。自分で作った whisper.cpp 形式のモデルも読み込めます。
- **PLaMo 翻訳（英語への翻訳・任意）**: 翻訳を使う場合だけ、次の 2 つが必要です。
  1. [pfnet/plamo-3-translate-0.8b-GGUF](https://huggingface.co/pfnet/plamo-3-translate-0.8b-GGUF) の `.gguf`（`plamo-3-translate-0.8b-Q4_K_M.gguf` がおすすめ）。PLaMo Community License のモデルで、個人・非商用での利用は無料です。商用で使う場合は登録などの条件があるので、リンク先のライセンスを確かめてください。
  2. 手動で用意する場合は [llama.cpp のリリース](https://github.com/ggml-org/llama.cpp/releases) にある `llama-server`。PLaMo 3 に対応した新しい版を使ってください。ju と同じフォルダに置くか PATH を通しておくと、ju が自動で見つけます。設定画面でパスを指定することもできます。

  設定画面で翻訳モデルを選ぶと、ju が裏で `llama-server`（`127.0.0.1` だけで待ち受け）を起動して翻訳します。

---

## 主な機能

- **ローカル GGUF Whisper 推論**: `whisper-rs` によりメモリ/VRAM にモデルを常駐。CUDA / Metal / CPU を自動切替し、手動再読込にも対応。
- **フィラー除去 & Toranomaki 辞書連携**: 編集可能なフィラー語除外、`voice-glossary.yaml`（`terms` / `alias_modes` / `app_modes`）の直読みと監視ホットリロード、設定画面からの語・別名の追加・削除およびモードへのアプリ割り当て（バックアップ・同時書き換え検出付き）、モード別 `initial_prompt` / 末尾句点除去。
- **日英翻訳 & 同時出力**: 日本語のみ / 英語翻訳のみ / 日英同時出力（`{ja}\n{en}` テンプレート可）をモード単位で切り替え。
- **音響メタデータ解析 & 無音ガード**: 最小発話時間（既定 `250ms`）・無音 RMS 閾値・記号のみ出力・典型的な Whisper 無音ハルシネーションのスキップによる無音幻覚防止、RMS / dB / 正規化音量（`0.0〜1.0`）・推定感情ラベルを算出。
- **学習データのログ・ストック・音声再生**: オプトインの直近 24 時間発話ログ、再生機器（出力デバイス）選択付きのネイティブ音声再生・停止、文言修正してストックし `seimon` 向け形式（`metadata.csv` + `audio/*.wav` + `ju_manifest.jsonl`）で書き出し。
- **柔軟な出力ルーティング**: Windows プロセス名取得＆ WSL ターミナル自動判定（`Ctrl+Shift+V`）、非破壊クリップボード遅延復元、ローカル HTTP エンドポイントへの非同期 JSON POST（既定ループバック制限・リダイレクト非追従）。
- **履歴 & 診断ログ**: 直近 20 件の実行履歴表示・ワンクリックコピー、エラー通知とマスク済み診断情報のコピー。

---

## Whisper 実推論 / CUDA 有効化ビルド

`build-windows-portable.bat` および `build-windows-installer.bat` は、既定で **Whisper 実推論を自動有効化** します。

- 環境内に CUDA Toolkit（`nvcc`）がある場合は **`cuda`**（NVIDIA GPU 推論＋利用不可時 CPU フォールバック）を自動選択
- CUDA Toolkit がない場合は **`real-whisper`**（CPU 実推論）を自動選択

明示的に別の構成を指定したい場合は、`.bat` 実行前に `JU_FEATURES` 環境変数を設定するか、`scripts\build-windows.ps1` に `-Features` を渡してください。

| Feature | 内容 |
| :--- | :--- |
| （自動既定） | `nvcc` 検出時は `cuda`、未検出時は `real-whisper` を自動選択 |
| `real-whisper` | `whisper-rs` による実 GGUF 推論（CPU のみ・CUDA ランタイム DLL 不要の単体配布向け） |
| `cuda` | `real-whisper` + NVIDIA CUDA GPU 推論（利用不可時は CPU フォールバック） |
| `metal` | macOS Metal GPU 推論を有効化 |
| `none` | ネイティブ C++/CUDA 依存なしの UI・設定・パイプライン動作確認用スタブビルド |

設定の「音声認識に使うデバイス」は既定で「自動」です。CUDA ビルドでは、モデルと推論用の空き VRAM がある NVIDIA GPU を優先します。「CPU」を選ぶと CPU で認識します。GitHub Releases の Windows 標準ビルドは CPU 推論に対応しています。CUDA を使う Windows PC では、以下の CUDA 対応ビルドを使用します。

```powershell
# 例: CPU のみの自己完結型単体バイナリをビルド（CUDA DLL なし）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Target portable -Features real-whisper

# 例: CUDA 有効のインストーラーをビルド
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Target installer -Features cuda

# 例: スタブビルド（ネイティブツールチェイン不要）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Target portable -Features none
```

---

## システム要件

- **実行環境**:
  - Windows 11（64-bit / WebView2 ランタイム標準搭載）または macOS
- **ソースからビルドする場合**:
  - Rust ツールチェイン（`rustc` 1.82+ / `cargo`）
  - インストーラー作成時: `cargo-tauri`（`cargo install tauri-cli --version =2.13.0 --locked`）または Node.js（`npx @tauri-apps/cli@2.13.0`）
  - `real-whisper` / `cuda` 有効時: CMake、LLVM/libclang（`LIBCLANG_PATH`）、Visual Studio Build Tools（`cl.exe`）、および（`cuda` の場合）NVIDIA CUDA Toolkit

---

## 開発・検証コマンド

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

---

## リリース

`main` で `release.ps1` を実行すると、バージョンを上げてコミットし、タグ `v<バージョン>` を打って push します。上げるバージョンは `Cargo.toml` の `[workspace.package]`、`src-tauri/tauri.conf.json`、`Cargo.lock` です。タグの push で GitHub Actions の Release ワークフロー（`.github/workflows/release.yml`）が動き、Windows と macOS のパッケージを GitHub Release の下書きに添付します。中身を確かめてから、GitHub 上で下書きを公開してください。

```powershell
pwsh ./release.ps1 patch        # 0.1.0 -> 0.1.1（minor / major も可）
pwsh ./release.ps1 bump patch   # ブランチ上でバージョンを上げるコミットだけ作る（PR 用）
pwsh ./release.ps1 tag          # PR をマージしたあと、main でタグだけ打って push
```

| 成果物 | 内容 |
| :--- | :--- |
| `ju_<ver>_x64-onnx-setup.exe` | Windows ONNX 版インストーラー |
| `ju_<ver>_x64-onnx-portable.exe` | Windows ONNX 版単体バイナリ |
| `ju_<ver>_x64-cuda-setup.exe` | Windows CUDA 版インストーラー |
| `ju_<ver>_x64-cuda-portable.zip` | Windows CUDA 版ポータブル一式 |
| `ju_<ver>_aarch64.dmg` | macOS（Apple Silicon、`metal`） |
| `SHA256SUMS.txt` | 配布パッケージの SHA-256（リリースノートの末尾にも載せる） |

- **試し実行**: GitHub の Actions → Release → Run workflow で、タグを空のまま実行すると、選んだブランチをビルドして成果物を Actions の Artifacts に 7 日間残します。タグとリリースは作りません。実行できるのは、このリポジトリに書き込み権限がある人だけです。
- **バージョン固定**: Actions はコミット SHA で、Rust は `1.100.1` で、Tauri CLI は `2.13.0`（`cargo install --locked`）で固定しています。上げるときは `.github/workflows/release.yml` の `RUST_TOOLCHAIN` / `TAURI_CLI_VERSION` と `uses:` の SHA を書き換えてください。
- CUDA 版の CI ビルドは、`scripts/setup-release-cuda.ps1` に固定した CUDA 12.8.1 のアーカイブを使います。
- どちらも署名していません。Windows では SmartScreen の警告が出ます。macOS では Gatekeeper にブロックされるので、右クリック→「開く」で起動するか、`xattr -dr com.apple.quarantine /Applications/ju.app` を実行してください。
