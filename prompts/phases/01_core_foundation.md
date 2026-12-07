# Phase 1: Core 基盤・縦割り純粋ロジック・依存境界検査

## 1. 参照ドキュメント（実装前に必ず読み込むこと）

* `CORE.md`
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/001_initial_mvp.md`

## 2. 前フェーズからの引き継ぎ

* Phase 0 で設計書一式（`docs/design/01〜03`）と初回 MVP 仕様書（`docs/specs/001_initial_mvp.md`）が完成した状態から開始する。コードファイルはまだ存在しない。

## 3. 今回の実装タスク

### 3.1 Cargo ワークスペース・最小ビルド対象・依存境界検査の構築

1. リポジトリ直下に `Cargo.toml`（workspace: `crates/ju-core`, `src-tauri`）を作成する。
2. `crates/ju-core/` を Core 層専用クレートとして作成する。依存には `serde`, `serde_json`, `serde_yaml`, `thiserror`, `url` 等のみを含め、OS API・GUI・推論・録音・HTTP クライアント・ファイル I/O クレートを一切追加しない。
3. **`docs/design/04_architecture_rules.md` §5 B 準拠の機械検査**: `crates/ju-core/clippy.toml` を作成する。`clippy.toml` はワイルドカード（`*`）非対応のため、`disallowed-methods` / `disallowed-types` / `disallowed-macros` に完全修飾パス（`std::fs::read`, `std::fs::read_to_string`, `std::fs::write`, `std::fs::File`, `std::path::Path::exists`, `std::path::Path::canonicalize`, `std::path::Path::metadata`, `std::process::Command`, `std::net::TcpStream`, `std::io::stdout`, `std::io::stderr`, `std::time::SystemTime::now`, `std::time::Instant::now`, `std::thread::sleep`, `std::println`, `std::eprintln`, `std::print`, `std::eprint` 等）を列挙する。`crates/ju-core/src/lib.rs` 先頭に `#![deny(clippy::disallowed_methods, clippy::disallowed_types, clippy::disallowed_macros)]` を設定し、`-D warnings` なしの `cargo clippy --all-targets` でも違反をエラー化する。
4. `src-tauri/` と `ui/` の最小骨格（`src-tauri/Cargo.toml`, `src-tauri/src/main.rs`, `src-tauri/src/lib.rs`, `src-tauri/src/presentation/mod.rs`, `src-tauri/src/infra/mod.rs`, `ui/index.html`, `ui/badge.html`）を配置し、ワークスペース全体がビルド・テスト可能な最小状態にする。なお、Phase 1〜3 のビルド時間を短縮して 30m 制限内で確実に検証できるよう、この時点の `src-tauri` は `ju-core` のみに依存する最小 Rust クレートとし、`tauri` クレート・`tauri.conf.json` の本格導入は Phase 4 で行う。

### 3.2 `crates/ju-core` 縦割り 3 層（Core 層）の実装

`crates/ju-core/src/` 配下に以下を実装する：

* `shared/`: `Clock` トレイト（`now_iso(&self) -> String` / `now_ms(&self) -> u64` 等、テストで偽時計へ差し替え可能）、共通エラー型 `JuError`（`ValidationError`, `GlossaryParseError`, `AudioError`, `InferenceError`, `OutputError`）。
* `features/config/`:
  * `model.rs`: `RecordingTriggerMode`, `PasteShortcut`, `LanguageOutputMode`, `OutputDestination`（`#[derive(Default)]` 既定 `ActiveWindowPaste`）, `ModeBehavior`, `AppConfig`（`#[serde(default)]`、`startup_enabled`, `default_output_destination` 含む）, `TranscriptionRecord` と安全な既定値（`Default`）。
  * `service.rs`: 設定バリデーション（`min_duration_ms`, `silence_rms_threshold`, `clipboard_restore_delay_ms` の境界チェック、空ホットキー拒否、`mode_behaviors` 内の空/重複 `mode_name` 拒否、NUL バイト・`..` パス遡上拒否、`url` クレートによる URL 検証［`http`/`https` のみ、userinfo 拒否、既定ループバック `localhost` / `IpAddr::is_loopback()` のみ許可、`allow_external_endpoints: true` 時のみ外部ホスト許可］）。
* `features/glossary/`:
  * `model.rs`: `GlossaryTerm`, `AliasModeTarget`, `VoiceGlossary`（`#[serde(default, alias = "hex_modes")]`）。
  * `service.rs`: YAML パース、アクティブアプリ名から `app_modes` の決定的モード解決（未一致時は `None` として既定挙動フォールバック）、辞書置換（`alias_modes` の `"global"` / 一致モード適用・`[]` 除外、`alias_modes` 未記載時は `context_only == true` を除外、単一パス最長一致で二重置換防止）。
* `features/pipeline/`:
  * `model.rs`: 後処理入力・出力構造体（文字起こし結果、翻訳結果、適用モード、整形後テキスト、スキップ理由）。
  * `service.rs`: モード未一致時の既定挙動解決、`disabled == true` スキップ判定、フィラー語除外（文頭・文中・単独発話、除外後空文字/空白のみのスキップ）、末尾句点 `。` 除去・前後空白トリム、言語出力モード（`JapaneseOnly`, `EnglishTranslationOnly`, `BilingualJaEn` テンプレート `{ja}` / `{en}` 展開）を含む一括後処理パイプライン。
* `features/audio/`:
  * `model.rs`: `AudioMetadata`。
  * `service.rs`: 16kHz / モノラル / f32 PCM からの `duration_ms`, `rms_db`, `normalized_volume` (`0.0..=1.0`), `estimated_emotion`（`neutral`, `joy`, `anger`, `sadness`, `excitement`）算出、最小発話時間・無音 RMS スキップ判定（`NaN`/`Inf` ガード含む）。
* `features/routing/`:
  * `model.rs`: `EndpointPayload`, `OutputPlan`（選択されたペーストショートカット、送信先 URL、ペイロード等）。
  * `service.rs`: `active_app` と `wsl_terminal_processes` / `msrdc.exe` / 実行 OS 種別 / `paste_shortcut_override` からのショートカット決定、`EndpointPayload` 生成（`Clock` トレイト経由でタイムスタンプ付与）。

## 4. テスト要件（実時間を待たないこと）

* すべての時計・時刻生成は `Clock` トレイトを注入し、テストでは固定時刻を返すモック時計を用いる。実時間スリープは一切書かない。
* **単体テスト（`crates/ju-core`）**:
  * 設定デフォルト値・`#[serde(default)]` 後方互換（新設フィールド欠落 JSON の読み込み）・境界外値・空ホットキー・空/重複 `mode_name`・不正 URL（`file://`、`user:pass@`、ホスト偽装 `http://127.0.0.1.evil.com`、`allow_external_endpoints: false` 時の外部ドメイン）・NUL/`..` を含むパスの拒否テスト。
  * `voice-glossary.yaml` パース（`app_modes` / `hex_modes` 両方、不正 YAML 時のエラー返却）、モード解決（未一致フォールバック含む）、辞書置換（`global` / モード限定 / `[]` 除外 / `context_only` 除外 / 単一パス最長一致）のテスト。
  * フィラー除外（文頭・文中・単独発話、除外後空文字スキップ）、末尾句点除去、`disabled: true` スキップ、`JapaneseOnly` / `EnglishTranslationOnly` / `BilingualJaEn` のテスト。
  * PCM 音響解析（無音スキップ、短時間スキップ、`NaN` ガード、`rms_db` / `normalized_volume` 範囲、感情ラベル分類）のテスト。
  * WSL ターミナル判定（`WindowsTerminal.exe` → `Ctrl+Shift+V`、`msrdc.exe` → `Ctrl+V`、macOS → `Cmd+V`、`paste_shortcut_override` 優先）および `EndpointPayload` 生成テスト。
* テストサンプルに実在の個人情報・パス・メールアドレスを含めないこと（例: `example_user`, `ハローワールド`）。

## 5. 完了条件

* 実装中は変更したモジュール・クレートの軽量テストのみを `-v` / `--nocapture` なしで実行して確認する（例: `cargo test -p ju-core --lib`）。
* 仕上げの完了ゲートとして、**`reifu hook verify`**（または `.reifu.jsonc` の `hooks.verify_command`）を **1 回だけ** 実行して全パスさせること（個別のフォーマッタ・Linter・全体テストを完了条件へ重複記載しない）。
* ワークスペース全体がビルドを通過し、`crates/ju-core/clippy.toml` による依存境界チェックを違反ゼロでパスすること。
* 修復時は 3 段階エスカレーション（各 Level 最大 3 回、計上限 9 回）を守り、テスト改ざん（削除・スキップ・アサーション緩和）を禁止する。未解決で上限に達した場合のみ `BLOCKED_REPORT.md` を出力して終了する。
* 一時ファイルや不要な成果物をリポジトリに残さず、すべて UTF-8（BOM なし）・LF で保存すること。

## 6. 完了時の出力

1. **変更ファイル一覧**: 作成・更新したファイルパスと責務の要約
2. **テスト・検証結果**: 実行したテストと `reifu hook verify` の結果（事実のみ）
3. **次フェーズへの引き継ぎ事項**: `ju-core` が公開する主要トレイト・関数・モデル型と Phase 2 で実装すべき Infra 境界の注意点
