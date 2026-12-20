# 03_architecture — ju

> 記入ガイド: 常に最新のシステム構成・依存ルール・セキュリティ境界・設計判断（ADR メモ）を保つ正本。

## 1. 技術スタック・前提

* **プリセット**: `rust-cli`
* **言語 / ランタイム**: Rust 2021 Edition（rustc 1.82+）、Windows 11 / macOS 対応シングルバイナリ常駐
* **フレームワーク / UI**: Tauri v2 + Vanilla HTML/CSS/JS + `tray-icon`（Node.js ビルド依存なし）
* **推論エンジン（文字起こし）**: `whisper-rs`（whisper.cpp バインディング。Windows CUDA / macOS Metal / CPU 自動切替。任意 Cargo feature `real-whisper`〔既定オフ、サブ feature に `cuda` / `metal`〕とし、既定ビルド・テストは `cmake`/`libclang`/実モデルなしで完走する）
  * 任意 Cargo feature `onnx-asr` は、sherpa-onnx 経由の Kanaria v1.0 INT8 を追加する。設定のモデルパスが公式モデル一式の `model.json` を指す場合に CPU 認識を選び、結果は Whisper と同じ後処理に渡す。ネイティブライブラリに渡すモデルは、公式ファイルのサイズと SHA-256 を読み込み時に検証する。ONNX 専用ビルドは設定ファイルに `config-onnx.json` を使用して Whisper/CUDA ビルドの `config.json` と分離し、ローカルのポータブルビルドも `build-windows-portable-onnx.bat`（`dist/ju-onnx.exe`, `target/onnx`）と `build-windows-portable-cuda.bat`（`dist/ju-cuda.exe`, `target`）に分けている。
  * 文字起こしの推論には「30 秒 + 録音時間」の期限を設ける。期限を過ぎると whisper.cpp の中断コールバックで推論を止め、入力を再試行できるエラー状態に移る。
  * Whisper は選択中のモデルを常駐させ、推論中は作業領域も確保する。デバイス設定の既定は「自動」。Windows の CUDA ビルドは、Compute Capability 7.0 以上でモデルのファイルサイズと推論用の 1 GiB を収められる GPU のうち、空き VRAM が最多のデバイスを選ぶ。条件を満たす GPU がない場合や初期化に失敗した場合は CPU を使用する。「CPU」設定では、CPU でモデルを読み込む。
* **翻訳エンジン（テキスト翻訳）**: `pfnet/plamo-3-translate-0.8b`（GGUF 版 `pfnet/plamo-3-translate-0.8b-GGUF`）。`ju` が裏でローカル `llama-server` 子プロセスを自動起動・管理し、OpenAI 互換 Chat API（`chat_template_kwargs.target_lang`）経由で翻訳する。トレイト抽象化（`TranslationEngine` / `MockTranslationEngine`）により既定 `cargo test` は実バイナリ・実モデルなしで完走する。
* **音声キャプチャ・音響解析**: `cpal` + `rubato`（16kHz / モノラル / f32 PCM 変換、無音・短時間ガード、音量・感情特徴量抽出）
* **OS 連携（ホットキー / 入力）**: `global-hotkey` + `enigo` + OS ネイティブ API（Windows: `windows` crate、macOS: `objc2` / CoreGraphics）
* **外部出力・API 連携**: `reqwest`（`rustls-tls`）+ `tokio`（ローカル HTTP エンドポイントへの非同期 JSON POST）
* **設定 / 辞書パーサ・URL 検証**: `serde`, `serde_json`, `serde_yaml`, `url`（`ju-core` の純粋 URL 検証用）, `notify`
* **パッケージ管理・オフライン対応**: Cargo workspace（`Cargo.toml` / `Cargo.lock`）。事前 `cargo fetch` 後の `cargo check --offline` に対応
* **リンター / フォーマッター**: `cargo fmt --check`, `cargo clippy --all-targets`（`ju-core` 境界違反は `#![deny(...)]` で常にエラー化）
* **テストフレームワーク**: `cargo test`（`crates/ju-core` の高速単体テスト、および `src-tauri` のモック結合・セキュリティテスト）

## 2. コンポーネント分割と依存方向

共通アーキテクチャ規約（`docs/design/04_architecture_rules.md` §3 B & §5 B）に従い、Core 層を独立した Cargo workspace クレート `crates/ju-core` に分離し、本体 `src-tauri` に Presentation 層と Infra 層を配置する。依存方向は **Presentation → Core ← Infra**（および調停役としての **Infra → Core**）の一方向とする。

```text
crates/ju-core/                  # 【2層目 Core】純粋ロジック専用クレート（clippy.toml で I/O・OS・NW 禁止）
├── clippy.toml                  # 04 §5 B 準拠の禁止 API・マクロ検査
└── src/
    ├── lib.rs
    ├── shared/                  # Clock トレイト、共通エラー型 JuError
    └── features/
        ├── config/              # AppConfig / ModeBehavior モデル、バリデーション、URL/パス形式検証
        ├── glossary/            # voice-glossary.yaml パース、app_modes 解決、alias_modes 辞書置換
        ├── pipeline/            # フィラー語除外、末尾句点/トリム、日英同時出力テンプレート整形
        ├── translation/         # TranslationRequest、PLaMo 3 Translate Chat API リクエスト/レスポンス純粋処理
        ├── audio/               # AudioMetadata 算出（RMS/dB・正規化音量・感情ラベル推定・無音判定）
        ├── training/            # 学習データ: UtteranceLogEntry・StockedUtterance、24 時間の期限切れ判定、長さ・文言・id の検証、f32→16bit・WAV バイト列、split 割り当て、metadata.csv / manifest の組み立て
        └── routing/             # WSL ターミナル判定・ペーストショートカット解決・EndpointPayload 生成

src-tauri/src/                   # 【本体クレート】
├── main.rs                      # 薄いエントリーポイント（終了コード制御・Tauri 起動）
├── lib.rs                       # Tauri Builder・DI 組み立て（結合テストの境界）
├── presentation/                # 【1層目 Presentation】薄い入出力アダプタ
│   ├── mod.rs
│   ├── commands.rs              # Tauri invoke コマンド（入力検証 → Core/Orchestrator 呼び出し → DTO 返却）
│   ├── tray.rs                  # トレイアイコン・常駐メニュー（設定/単語を登録…/モデル再読込/翻訳モデル再読込/出力言語切替/履歴/終了）
│   └── badge.rs                 # 非フォーカス最前面状態バッジウィンドウ制御（6 箇所配置計算・ドラッグ位置の保存対応）
└── infra/                       # 【3層目 Infra】OS・I/O・外部接続・オーケストレーション
    ├── mod.rs
    ├── storage.rs               # canonicalize パス境界検証、config.json / history.json アトミック保存
    ├── training_store.rs        # utterance_log/ の保存・期限切れの削除・消去、training_stock/ の保存・削除、seimon が取り込める形式の書き出し
    ├── glossary_editor.rs       # 辞書の編集の保存（バックアップ・同時書き換えの検出・アトミックな置き換え）
    ├── glossary_watcher.rs      # notify による voice-glossary.yaml 監視ホットリロード
    ├── audio_capture.rs         # cpal + rubato 16kHz モノラル録音アダプタ（トレイト抽象化）
    ├── whisper_engine.rs        # whisper-rs 常駐推論ワーカー（CUDA/Metal/CPU、トレイト抽象化）
    ├── translation_engine.rs    # PLaMo 3 Translate（llama-server 子プロセス自動管理、トレイト抽象化）
    ├── os_adapter.rs            # Windows/macOS フォアグラウンド取得・WSL判定・クリップボード遅延復元・ホットキー
    ├── http_client.rs           # reqwest 非同期 JSON POST クライアント（トレイト抽象化）
    └── orchestrator.rs          # 録音 → 推論 → Core 後処理 → 翻訳 → 出力 → 履歴保存の調停（Clock/Timer DI 対応）

ui/                              # 【1層目 Presentation UI】Vanilla HTML/CSS/JS（ビルド不要）
├── index.html                   # 設定画面（マイク/GGUF/ホットキー/モード別設定/辞書の語の追加とモードのアプリ/履歴20件/学習データ/診断ログ）
├── badge.html                   # 非フォーカス状態バッジ画面
├── quick-glossary.html          # クイック単語登録ポップアップ（選択範囲/クリップボード取り込み・適用先選択）
├── app.js
└── styles.css
```

### 2.1 依存ルールと機械検査（`04_architecture_rules.md` §5 B）

* `crates/ju-core/Cargo.toml` には `serde`, `serde_json`, `serde_yaml`, `thiserror`, `url` 等のみを記述し、`tauri`, `whisper-rs`, `cpal`, `rubato`, `enigo`, `global-hotkey`, `reqwest`, `tokio`, `notify`, `windows`, `objc2` を一切追加しない。
* `crates/ju-core/clippy.toml` はワイルドカード（`*`）非対応のため、`disallowed-methods` / `disallowed-types` / `disallowed-macros` に完全修飾パス（`std::fs::read`, `std::fs::read_to_string`, `std::fs::write`, `std::fs::File`, `std::path::Path::exists`, `std::path::Path::canonicalize`, `std::path::Path::metadata`, `std::process::Command`, `std::net::TcpStream`, `std::io::stdout`, `std::io::stderr`, `std::time::SystemTime::now`, `std::time::Instant::now`, `std::thread::sleep`, `std::println`, `std::eprintln`, `std::print`, `std::eprint` 等）を列挙する。さらに `crates/ju-core/src/lib.rs` 先頭に `#![deny(clippy::disallowed_methods, clippy::disallowed_types, clippy::disallowed_macros)]` を指定し、`-D warnings` なしの `cargo clippy --all-targets` でも違反を確実にエラー化する。
* `src-tauri/src/presentation/` から `std::fs` や `reqwest` や `whisper-rs` を直接呼び出さず、`infra` 経由で実行する。

## 3. ディレクトリ構成

```text
ju/
├── Cargo.toml                   # Workspace 定義 (members = ["crates/ju-core", "src-tauri"])
├── Cargo.lock
├── CORE.md                      # 全エージェント共通の行動規範
├── CLAUDE.md
├── AGENTS.md
├── GEMINI.md
├── .reifu.jsonc
├── crates/
│   └── ju-core/
│       ├── Cargo.toml
│       ├── clippy.toml          # Core 層依存境界の機械検査
│       └── src/
├── src-tauri/
│   ├── Cargo.toml
│   ├── tauri.conf.json
│   ├── capabilities/
│   ├── icons/
│   ├── src/
│   └── tests/                   # 結合・セキュリティテスト（モック使用）
├── ui/                          # Vanilla HTML/CSS/JS
├── docs/
│   ├── agents/
│   ├── design/
│   ├── prompts/
│   └── specs/
└── prompts/
```

## 4. セキュリティ境界・環境差異

* 先行録音は既定でオフ。設定で有効化すると、待機中の入力を最大10秒のメモリバッファーに保持する。ホットキー押下時に同じ入力ストリームを収録に切り替え、確定した音声だけを通常の認識フローへ渡す。

* **ファイル操作境界**:
  * 設定・履歴ファイルはアプリデータディレクトリ配下に限定し、`config.json` / `history.json` の未作成時を含め親ディレクトリを `canonicalize` して境界外への書き込み・シンボリックリンク脱出を拒否する。保存対象ファイルが既存の場合は `symlink_metadata` でシンボリックリンク自体への上書きも拒否する。
  * ユーザーが指定するモデルファイル（Whisper モデル / PLaMo 翻訳 GGUF）、`llama-server` バイナリ、および辞書ファイル（`voice-glossary.yaml`）は、NUL バイト・`..` セグメントの拒否および `canonicalize`・`symlink_metadata`・`is_file()` 検証を行った上で扱う（辞書以外は読み取り専用。辞書は設定画面の編集でだけ書き、バックアップ・同時書き換えの検出・親フォルダを境界にしたアトミックな置き換えを行う。ADR-003）（翻訳モデルは先頭 4 バイト `b"GGUF"` も検証）。ただし `llama_server_path` 未指定時の実行ファイル同階層 / `PATH` 自動検出では macOS Homebrew 等のシンボリックリンク配置を許容しつつ `canonicalize`・`is_file()` を検証する。
  * `LlamaServerTranslationEngine` は Windows の `\\?\` / `\\?\UNC\` 接頭辞を正規化した上で `std::process::Command::args` で引数を直接渡して起動し（シェル非経由）、待受ホストを `--host 127.0.0.1` に固定する。さらに起動ごとに生成したワンタイム API キーを環境変数 `LLAMA_API_KEY`（CLI 引数非露出）で渡し、`Authorization: Bearer` 認証で同一 PC 内の他アプリからの無断アクセスも遮断する。`stdout` は `Stdio::null()` とし、`stderr` は軽量スレッドで有界バッファへ継続ドレインしてパイプ詰まりを防止する。また `Drop` / `unload_model` に加え、Tauri 常駐スレッドの `Arc<Orchestrator>` 保持による `Drop` 未発火を防ぐためトレイ「終了」および `RunEvent::Exit` で `unload_translation_model()` を明示呼び出しして子プロセスを確実に終了させる。
  * 学習データ（録音した音声と文言）は本人の声を含む個人情報として扱う。既定ではログを取らない（`training.keep_log == false`）。保存先はアプリデータディレクトリの `utterance_log/`・`training_stock/` と、ユーザーがダイアログで選んだ書き出し先だけにする。書き出し先は NUL・`..` を含まず、存在するディレクトリでシンボリックリンクでないことを確かめ、その中に `create_dir` で新しいフォルダを作り、そのフォルダを境界にした `atomic_write_bytes` で書く（既存のものは上書きしない）。ファイル名に使う `id` は `^[A-Za-z0-9_-]{1,64}$` に合うものだけ受け付け、Tauri コマンドの引数だけでなく `log.json`・`stock.json` から読んだ `id` も検査する。コピー元の WAV は `validate_existing_file_within_base` で読む。診断情報にはログ・ストックの件数・合計時間と、ホームのパスをマスクした最後のログ保存の失敗だけを含め、文言・音声・書き出し先のパスは含めない（この失敗は状態バッジの `last_error` には入れない）。
* **ネットワーク・UI セキュリティ境界**:
  * 外部クラウド音声認識 API への送信機能は持たない。
  * HTTP エンドポイント出力先は `url` クレートで検証し、userinfo なし・`http`/`https` のみ、かつ既定ではループバック（`localhost` / `IpAddr::is_loopback()`：`127.0.0.1` / `[::1]` 等）のみ許可する。外部ホストへの送信は `allow_external_endpoints == true` の明示設定時のみ許可する。HTTP クライアントは `reqwest::redirect::Policy::none()` でリダイレクトを無効化し SSRF 迂回を防止する。
  * Tauri v2 の `tauri.conf.json` では厳格 CSP（`default-src 'self'`、外部スクリプト禁止。`blob:` は学習データタブの音声の再生のため `media-src 'self' blob:` にだけ許す）と最小 `capabilities/` のみを許可し、UI 側では `textContent` のみを使用して XSS を防ぐ。診断ログ（`get_diagnostics`）ではホームディレクトリパスをマスクし、認識本文や URL 資格情報を含めない。
* **Windows / macOS / WSL 環境差異**:
  * **ホットキー処理**: Windows の修飾キー単体フックはイベントをキューに渡してすぐに戻る。通常のホットキーも同じワーカーで順番に処理する。設定画面の Whisper 状態取得は、モデルの読み込み・再読み込み時に更新した情報を参照し、推論の完了を待たない。
  * **起動時の入力準備**: Whisper の読み込みと、有効な場合の先行録音ストリームの開始をバックグラウンドで行う。両方が完了するまでは「準備中」と表示し、ホットキー録音を受け付けない。準備に失敗した場合は理由を表示する。
  * **Windows 配布ビルド**: Whisper の CPU 推論は AVX2 を使用する。`GGML_NATIVE=OFF` でビルドランナーの CPU 命令を自動検出する最適化を無効にする。v0.3.0 の配布版では AVX-512 命令が入り、AVX2 対応・AVX-512 非対応の PC で `0xc000001d` が発生した。
  * **Windows**: `GetForegroundWindow` + `GetWindowThreadProcessId` + `QueryFullProcessImageNameW` でプロセス名を取得。WSL ターミナル（`WindowsTerminal.exe`, `mintty.exe`, `wezterm-gui.exe`, `Alacritty.exe`, `conhost.exe`）は `Ctrl+Shift+V`、通常アプリおよび WSLg GUI（`msrdc.exe`）は `Ctrl+V` を送出する。スタートアップ登録は Windows レジストリ `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 等のユーザー領域のみを扱い（管理者権限不要）、空白を含むパス対策として実行ファイルパスを二重引用符で囲み、ログイン時の起動の印として `--autostart` を付けて（`"\"<exe_path>\" --autostart"`）登録する。`--autostart` 付きで起動したときは設定ウインドウを出さず、タスクトレイに常駐するだけにする（ショートカットなど引数なしの起動では設定ウインドウを出す）。起動のたびに `startup_enabled` を実行中の exe のパスでレジストリへ反映し直し、登録の消失や exe の移動によるずれを直す。GPU は CUDA を優先し失敗時は CPU へフォールバックする。
  * **macOS**: `NSWorkspace` でフォアグラウンドアプリを取得し、`Cmd+V` を送出する。`AXIsProcessTrusted` でアクセシビリティ権限を確認し、不足時はエラー状態と設定画面への誘導を表示する。GPU は Metal を優先し失敗時は CPU へフォールバックする。
  * **文字コード・改行**: 全ソースコード・設定・ドキュメントを UTF-8（BOM なし）・LF（`\n`）に統一する。
* **テスト・オフラインビルド制約**:
  * `whisper-rs` 等のネイティブ依存ビルドは重いため、Cargo feature（例: `real-whisper`, `real-audio` 等、またはトレイトによる注入）により、CI・自動検証ではモック実装でも全パイプライン・結合テストが高速実行できるようにする。実機モデル・デバイスを使ったテストは `#[ignore]` として分離する。

## 5. テスト戦略

テストは触れるもので Small・Medium・Large に分ける（定義と内蔵プリセットの分け方は `CORE.md` の Development commands の「テストの大きさ」）。

* **Small**（1 プロセスの中で、メモリか一時ディレクトリだけを使う）: `crates/ju-core` の単体テストと、モックのエンジン・偽の時計・一時ディレクトリで組む `src-tauri/tests/` の結合テスト。
* **Medium**（ローカルの別プロセス・ローカルのサーバーを使う）: `127.0.0.1` の動的ポートに HTTP サーバーを立てるテスト（`src-tauri/tests/infra_phase3.rs` の HTTP 送信）と、子プロセスを起動するテスト。新しく書くものは名前を `medium_` で始める（既存のものはまだ改名していない）。
* **Large**（実際のマイク・モデル・`llama-server`）: `#[ignore = "..."]` を付け、reifu は自動で回さない。リリース前に人が `reifu hook verify --size large` か手動確認で回す。

1. **単体テスト（`crates/ju-core`）**:
   * 辞書パース（`hex_modes` エイリアス含む）、モード解決、`global`/モード限定/`context_only` 除外置換、フィラー語除外（文頭・文中・単独）、日英同時出力テンプレート、音響メタデータ（RMS/dB・正規化音量・感情推定・無音スキップ）、WSL プロセス判定・ショートカット選択、URL/パス入力検証をすべて純粋関数として高速テストする。
2. **結合テスト（`src-tauri/tests/`）**:
   * 推論エンジン・音声キャプチャ・OS アダプタ・HTTP クライアント・時計/タイマーをトレイト経由でモック差し替えし、ホットキー押下→無音スキップ、Hold/Toggle 録音→推論→フィラー/辞書→WSL `Ctrl+Shift+V` + 遅延クリップボード復元→非同期 HTTP POST→履歴 20 件ローテーションの E2E シナリオを実時間待機なし（ミリ秒単位または偽時計）で検証する。
3. **セキュリティ・永続化テスト**:
   * `..` を含むパストラバーサル入力の拒否、`allow_external_endpoints == false` 時の外部 URL 拒否、`config.json` / `history.json` の一時ファイル＋`sync_all`＋`rename` アトミック保存、不正 YAML 時の安全なフォールバックを検証する。
4. **完了検証コマンド**:
   * `reifu hook verify`（`.reifu.jsonc` の `hooks.verify_command`）で一括検証する。`workflow.verify_steps` に続けて、`workflow.test_sizes` があればフェーズの大きさのテストのコマンドを回す。

## 6. 設計判断・ハマりどころメモ（ADR）

* `2026-12-07`: **Core 層の別クレート分離（`crates/ju-core`）** — `docs/design/04_architecture_rules.md` §5 B に従い、`clippy.toml` による `disallowed-*` 検査を厳格かつ確実に機能させるため、`ju-core` を独立クレートとして分離した。
* `2026-12-07`: **フロントエンドの Vanilla HTML/CSS/JS 採用** — Node.js / npm ビルドパイプラインへの依存を排除し、Cargo 単体での高速ビルド・オフラインビルドを容易にするため採用した。
* `2026-12-07`: **実機ネイティブ依存のトレイト抽象化と偽時計 DI** — `whisper-rs`・`cpal`・`enigo`・`reqwest`・クリップボード復元遅延・ホットリロードデバウンスをすべてトレイト／依存注入で差し替え可能とし、実時間 `sleep` や実ハードウェアなしで結合テストを数秒以内に完走させる設計とした。
* `2026-12-07`: **Toranomaki YAML 互換エイリアス（`hex_modes`）** — 既存の `voice-glossary.yaml` を変換なしでそのまま読み込めるよう、`VoiceGlossary.app_modes` に `#[serde(default, alias = "hex_modes")]` を付与する。
* `2026-12-07`: **`real-whisper` feature の既定オフ化と `tauri` 導入の Phase 4 遅延** — `whisper-rs`（`cmake`/`libclang`/CUDA SDK 必須）と `tauri`（数十クレートのコンパイル）を Phase 1〜3 の必須ビルド対象に含めるとステップ制限時間（30m）や非 GPU 環境での検証を阻害するため、`whisper-rs` は任意 feature `real-whisper`（既定オフ、サブ feature `cuda` / `metal`）として分離し、`src-tauri` への `tauri` v2 導入は Phase 4 まで遅延させる判断とした。
* `2026-12-07`: **Phase 2 Infra 設計判断（feature 構成・`cpal` スレッド分離・デバウンス DI）** — `src-tauri/Cargo.toml` に `real-whisper`（`dep:whisper-rs`）および `cuda` / `metal` サブ feature を定義し、既定 `cargo test` が外部モデルやネイティブ依存なしで完走するようにした。また `cpal::Stream` が Windows/macOS で `!Send` であるため `CpalAudioCapture` 内部で専用ワーカーを分離して `Send + Sync` を保ち、`GlossaryWatcher` は親ディレクトリ監視＋差し替え可能 `DebounceScheduler` でエディタのアトミック保存検知と実時間待機なしテストを両立した。
* `2026-12-07`: **Phase 3 Infra 設計判断（`DelayScheduler` DI・`Policy::none()`・非同期 HTTP ディスパッチ）** — クリップボード遅延復元を `DelayScheduler` トレイト（本番用 `ThreadDelayScheduler` / `TokioDelayScheduler`、テスト用 `ManualDelayScheduler`）で抽象化し、実時間待機なしのテストを可能にした。`ReqwestEndpointClient` は `reqwest::redirect::Policy::none()` と送信直前の `validate_endpoint_url` により SSRF リダイレクト迂回を防止し、`Orchestrator` は HTTP POST を `tokio` タスクへ非同期オフロードしてペーストや `Idle` 状態復帰をブロックしない構成とした。
* `2026-12-07`: **Phase 4 Presentation 設計判断（`AppController` 境界・メインスレッドホットキー登録・厳格 CSP）** — Tauri コマンドの実処理を `AppController`（`HotkeyReloader` / `GlossaryReloader` DI 対応）へ集約し、GUI イベントループなしでも Presentation 層から `Orchestrator`までの全結合シナリオをテスト可能にした。`GlobalHotkeyRegistrar` は `thread_local!` + `run_on_main_thread` でメインスレッド上に保持して Windows メッセージループ要件を満たし、UI は `withGlobalTauri: true` + `default-src 'self'` CSP + `textContent` のみで Node.js 依存と XSS リスクを排除した。
* `2026-12-08`: **PLaMo 3 Translate の子プロセス `llama-server` 自動管理方式と `target_lang` パラメータ化** — `whisper-rs` と `llama-cpp-2` を同一バイナリに静的リンクすると共通 `ggml` シンボル衝突が起きる問題、および `pfnet/plamo-3-translate-0.8b` が独自 `plamo3` アーキテクチャ＋埋め込み Jinja テンプレート（PFML3）を用いる要件を踏まえ、ユーザー UX は「GGUF パス指定のみ」を保ちつつ、裏側で `ju` が `llama-server` 子プロセス（`127.0.0.1` 限定）を自動起動・ヘルスチェック・`Drop` 終了管理する構成とした。また将来の韓国語・中国語等への拡張を見据え、`target_lang`（既定 `"en"`）をデータ構造・リクエスト生成の第一級パラメータとして設計した。
* `2026-12-08`: **Phase 5 Infra 設計判断（翻訳 HTTP 専用ワーカースレッド・起動/待機の DI）** — `ReqwestTranslationHttpClient` は自前の current-thread Tokio ランタイムと非同期 `reqwest::Client`（`Policy::none()`・`no_proxy()`・`127.0.0.1` 以外の URL を送信前に拒否）を持つ専用スレッドへジョブをチャネルで渡し、呼び出し側は結果を同期受信する。これにより Tauri/Tokio ランタイム内外どちらのスレッドから `translate` を呼んでも `block_on` 入れ子や `reqwest::blocking` ドロップのパニックが起きない。`LlamaServerTranslationEngine` は `ServerProcessLauncher`（本番 `StdServerProcessLauncher`）・`TranslationHttpClient`・`HealthPollConfig.sleeper`・実行ファイル探索環境を差し替え可能にし、実プロセス・実時間待機なしで起動/ヘルスチェック/クラッシュ/再読込/`Drop` の経路をテストする。`stderr` 要約はワンタイム API キーを `[redacted]` に置換してからエラーへ含める。`Orchestrator::reload_translation_model` は現在の `AppConfig` の `translation_model_path` / `llama_server_path` で読み直す（未設定時は `ValidationError` で `Error` 状態）。
* `2026-12-08`: **Phase 6 起動時の翻訳モデル初期ロード（非ブロッキング・録音を中断しない）** — 起動時は `AppController::load_translation_model_on_startup` をバックグラウンドスレッドで実行する。`Orchestrator::load_translation_model_quietly` は成功時に無関係なエラーを消さず（開始前のエラーを書き戻すこともしない）、失敗時は `Orchestrator::record_error_if_inactive` が `state` ロック内で `Idle` / `Error` のときだけ `Error` へ遷移する。読込中にユーザーが始めた録音・認識・出力は中断せず、`last_error` の記録だけに留める。
* `2026-12-08`: **Phase 7 翻訳停止時の自動日本語復帰とアプリ終了時の停止の分離・バッジ配置** — ユーザー操作の停止（`AppController::unload_translation_model`）は `default_language_output` を `JapaneseOnly` に戻して永続化し、更新後の `AppConfig` を返す（UI の即時同期用）。一方、アプリ終了時（トレイ「終了」・`RunEvent::Exit`）は `AppController::shutdown_translation_engine` で `llama-server` を止めるだけにし、設定を書き換えない（終了のたびに英語出力の設定が消えないようにするため）。`save_config` は `translation_model_path` が空なら非日本語の既定出力を `JapaneseOnly` に正規化する（`mode_behaviors` は変更しない）。バッジ座標は純粋関数 `compute_badge_position` で求め、作業領域の原点からのオフセットを 0 以上に丸める（バッジが作業領域より大きくても原点に寄せ、ラップアラウンドしない）。
* **状態バッジの大きさ**: `BadgeSize::for_state` で、待機（`AppState::Idle`）はアプリのアイコンだけの `BADGE_COMPACT_SIZE`（論理 36×36）、録音中は録音マークと経過秒数だけの `BADGE_RECORDING_SIZE`（論理 105×44）、それ以外は文字を出す `BADGE_FULL_SIZE`（論理 210×44）にする。状態が変わるたびに `sync_badge_size` が大きさの切り替わりだけを見てウインドウの大きさを変え、その大きさで置き直す（表示位置の選択なら右端・下端などの寄せを保ち、ドラッグした位置なら左上をそこに置いてその作業領域に収まるようにずらす）。`set_size` の直後は `outer_size` が古いことがあるため、配置には求めた論理サイズとスケールから出した大きさを使う。画面側（`badge.js`）は同じ条件（`kind` が `idle` / `recording`）で表示を切り替える。
* **状態バッジのドラッグ移動**: バッジは非フォーカスのまま、左ボタンの押下で OS のウインドウドラッグ（`startDragging`。権限は `capabilities/badge-window.json` でバッジにだけ与える）を始める。ドラッグの終わりは画面側で受け取れないため、Rust 側でバッジの `WindowEvent::Moved` を受け、`BadgeMoveTracker` が ju 自身の配置による移動を除いたうえで、最後の移動から `BADGE_MOVE_SAVE_DELAY`（500ms）動きがなければ `badge_drag_position` を保存し、`ju:badge-moved` で設定画面に知らせる。設定画面の保存は古い座標を送ることがあるため、`save_config` は `resolve_badge_drag_position` で、画面が `null` を送れば解除、座標を送れば保存済みの最新の座標を残す。
* `2026-12-08`: **修飾キー単体ホットキーの左右区別** — 設定画面の「キーを記録」で Ctrl / Alt / Shift を単体で押して離したときは、押した側に応じて `LeftCtrl` / `RightCtrl` / `LeftAlt` / `RightAlt` / `LeftShift` / `RightShift` として登録する（Windows の `WH_KEYBOARD_LL` フックが VK コードで左右を見分ける）。左右どちらでも反応させる従来の `Ctrl` / `Alt` / `Shift` は既存の設定値としてそのまま動く。`Alt+Space` のような組み合わせは `global-hotkey`（`RegisterHotKey`）が修飾キーの左右を区別できないため、従来どおり左右を区別しない。
* `2026-12-08`: **リリースの自動化（`release.ps1` + タグ駆動の Release ワークフロー）** — バージョンの正本は `Cargo.toml` の `[workspace.package].version` と `src-tauri/tauri.conf.json` の `version` の 2 か所とし、`release.ps1` で両方を揃えて上げる。タグ `v*.*.*` の push で `.github/workflows/release.yml` が下書きの GitHub Release を作る。Windows 版は `scripts/build-windows.ps1` を `real-whisper` で使い回してインストーラーと単体 exe を作り、macOS 版は `metal` で `.dmg` を作る。ワークフローは、タグとアプリのバージョンが食い違うと失敗する。CUDA 版はホストランナーに CUDA Toolkit がないため CI では作らない。コード署名はまだしていない。手で起動してタグを空にすると試し実行になり、リリースを作らずに Actions の Artifacts へ成果物を置く。ツールはすべて固定する。Actions はコミット SHA、Rust はツールチェーンのバージョン、Tauri CLI は crates.io の正確なバージョンを `--locked` で入れる。CLI のバイナリはキャッシュから戻さず、毎回検証済みのソースからビルドする（`cache-bin: false`）。ワークフローは PR では動かさず、`GITHUB_TOKEN` の書き込み権限は書き込むジョブにだけ与える。
* `2026-12-08`: **PR の CI（`.github/workflows/ci.yml`）** — PR と main への push で、Windows だけで `cargo clippy --all-targets -- -D warnings` と `cargo test` を既定の feature（Whisper のネイティブビルドなし）で回す。macOS の hosted ランナーは混んでいて始まらないことがあるため、Windows と macOS の両方をビルドするのはリリースのワークフロー（と、その試し実行）だけにする。macOS 向けのコードのコンパイルとテストは、PR では確かめない。トリガーは `pull_request`（`pull_request_target` は使わない）で、トークンは読み取りだけ。Rust はリリースと同じバージョンに固定する。キャッシュを保存するのは main の実行だけで、PR は読むだけにする（PR からキャッシュをすり替えられないように）。
* `2026-12-09`: **macOS の対応 OS の下限を 11.0 に** — whisper.cpp は `std::filesystem`（macOS 10.15 以降）を使うため、Tauri の既定（10.13）のままでは Metal 版のビルドが失敗した。Apple Silicon は macOS 11 以降しかないので、`bundle.macOS.minimumSystemVersion` とリリースのワークフローの `MACOSX_DEPLOYMENT_TARGET` を 11.0 にそろえた。
* `2026-12-09`: **学習データのストックと書き出し（spec 004）** — 書き出しは seimon の dataset 形式（`metadata.csv` の `file_name,transcription,split`）に合わせ、seimon 側の取り込みで重複を見分けられるように、`id` 入りの `ju_manifest.jsonl` を一緒に出す。`split` は `id` の FNV-1a ハッシュで決める（`DefaultHasher` は Rust の版で結果が変わりうるので使わない）。WAV の組み立ては Core の純粋関数、ファイルの読み書きは Infra に置く。ログを履歴と別に 24 時間持つ判断は ADR-002、共通辞書を直接書き換える判断は ADR-003。
