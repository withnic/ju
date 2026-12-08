# Phase 5: PLaMo 3 Translate Core・Infra 翻訳パイプライン基盤

## 1. 参照ドキュメント（実装前に必ず読み込むこと）

* `CORE.md`
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/002_plamo_translation.md`

## 2. 今回の実装タスク

1. **Core 設定拡張とバリデーション（`crates/ju-core/src/features/config/`）**:
   * `AppConfig` に `translation_model_path: String`（既定 `""`）、`llama_server_path: Option<String>`（既定 `None`）、`default_language_output: LanguageOutputMode`（既定 `JapaneseOnly`）、`translation_target_lang: String`（既定 `"en"`）をすべて `#[serde(default)]` で追加する。
   * `ModeBehavior` に `translation_target_lang: Option<String>`（既定 `None`）を `#[serde(default)]` で追加する。
   * `resolve_mode_behavior` で、辞書モードに一致しない場合のフォールバック `language_output` に `config.default_language_output` を使用するように変更する。また有効な `target_lang` を解決するヘルパー（モード上書きがあればそれ、なければ `config.translation_target_lang`）を用意する。
   * `validate_config` で `translation_model_path`・`llama_server_path` に `validate_path_lexical`（NUL バイト・`..` 拒否）を適用し、グローバルおよび `ModeBehavior.translation_target_lang`（`Some(...)` 指定時）が前後空白や空文字を含まない長さ `2..=16`・ASCII 英数字および `-` / `_` のみであることを検証する（`Some("")` や空白のみは拒否）。
   * 新規フィールドが欠損している既存 `config.json` の後方互換デシリアライズを単体テストで検証する。

2. **Core 翻訳モジュール・パイプライン・ルーティング拡張（`crates/ju-core/src/features/translation/`, `crates/ju-core/src/features/pipeline/`, `crates/ju-core/src/features/routing/`）**:
   * `crates/ju-core/src/features/translation/`（`mod.rs`, `model.rs`, `service.rs`）を新設し、`TranslationRequest { source_text, target_lang }`、`build_plamo_chat_request`（`/v1/chat/completions` 用 JSON：`messages`, `chat_template_kwargs: { target_lang }`, `temperature: 0.0`, `stream: false`）、および `extract_plamo_chat_response` を純粋関数として実装する。
   * `crates/ju-core/clippy.toml` 違反（`std::fs` / `std::process` / `std::net` / `std::time` 等の直接利用）を起こさないこと。
   * `crates/ju-core/src/features/pipeline/` に日本語テキスト前処理（フィラー除去 → `voice-glossary.yaml` 辞書置換 → 末尾句点除去・トリム）を行う `prepare_japanese_text` を切り出し、`run_pipeline` ともロジックを共有する。
   * `crates/ju-core/src/features/routing/` の `EndpointPayload` に `#[serde(default)] pub source_text: String`（後処理済み日本語テキスト）と `#[serde(default)] pub target_lang: Option<String>` を追加し、`build_endpoint_payload` / `build_output_plan` を更新して単体テストで検証する。

3. **Infra 翻訳エンジン（`src-tauri/src/infra/translation_engine.rs`, `src-tauri/src/infra/mod.rs`）**:
   * `TranslationEngine` トレイト（`Send + Sync`：`load_model`, `reload_model`, `unload_model`, `loaded_model_path`, `is_ready`, `translate`）を定義する。
   * `LlamaServerTranslationEngine` を実装する：
     * モデルパスの `validate_existing_file_path` 検証と先頭 4 バイト `b"GGUF"` ヘッダ検証。
     * `llama-server` 実行ファイルの解決：ユーザー明示指定（`Some(非空)`）時は `validate_existing_file_path` でシンボリックリンクを含め検証し、未指定（`None` または空白のみ）時は `current_exe` 同階層 → `PATH` の順で探索して Homebrew 等のシンボリックリンク配置を許容しつつ `canonicalize` + `is_file()` で検証する。
     * Windows では `canonicalize` が返す `\\?\C:\...` / `\\?\UNC\...` 接頭辞を `normalize_native_path` 相当で正規化してから、実行ファイルパスおよび `-m <normalized_gguf>` 引数へ渡す。
     * ループバック `127.0.0.1` の空きポート確保、`std::process::Command::args` による直接起動（シェル非経由、`--host 127.0.0.1 --port <port> --jinja --no-prefill-assistant -c 4096`、Windows は `CREATE_NO_WINDOW` 付与）。
     * 起動ごとに CSPRNG（`getrandom` 等、`Cargo.lock` 内の既存乱数クレートを適宜利用）でワンタイム API キー（例: 32 バイト hex）を生成し、`Command::env("LLAMA_API_KEY", ...)` で子プロセスへ渡す（コマンドライン引数には出さず、エラー・ログ・診断にも出力しない）。
     * `stdout` は `Stdio::null()` とし、`stderr` は軽量スレッドで有界バッファ（例: 末尾 4〜8 KiB）へ継続ドレインしてパイプ詰まりによるデッドロックを防ぎつつエラー要約へ利用する。
     * HTTP 通信はモジュール内トレイト（例: `TranslationHttpClient`）で抽象化し、`reqwest::blocking`（`Cargo.toml` 未有効かつ Tokio 上でのドロップ時パニックの原因）は使わず、本番実装は非同期 `reqwest::Client`（`Policy::none()`、ループバック固定、タイムアウト付き）を既存ランタイム外または専用スレッド経由で安全に実行して `/health` ポーリングおよび `/v1/chat/completions` POST（`Authorization: Bearer <token>` ヘッダ付与）を行う（テスト時はモックで `Authorization: Bearer` ヘッダ付与とトークン非露出を含め実時間待機なしで検証）。
     * `unload_model` / `reload_model` / `Drop` での確実な子プロセス終了（`kill()` + `wait()`）。
   * `MockTranslationEngine`（リクエスト記録・未ロード/エラー注入対応）を実装する。

4. **Orchestrator パイプライン統合（`src-tauri/src/infra/orchestrator.rs`, `src-tauri/src/infra/whisper_engine.rs`, `src-tauri/src/lib.rs`）**:
   * `Orchestrator` に `Arc<Mutex<dyn TranslationEngine>>` を注入し、`load_translation_model` / `reload_translation_model` / `unload_translation_model` / `is_translation_model_loaded` / `loaded_translation_model_path` を追加する。
   * `stop_recording_and_process` の推論・後処理フローを「全モードで `WhisperEngine::transcribe` → `prepare_japanese_text` → 空文字なら翻訳せずスキップ → `EnglishTranslationOnly` / `BilingualJaEn` の場合のみ `TranslationEngine::translate` → `format_language_output`（結果が空文字なら `EmptyAfterProcessing` でスキップ） → `build_output_plan` へ `source_text`（後処理済み日本語）と `target_lang`（翻訳時 `Some(target_lang)`、未翻訳時 `None`）を引き渡し → 出力・履歴保存（`raw_text` は Whisper 生出力を維持）」へ更新する。
   * 翻訳未ロード・失敗時は `fail_with_error` で `AppState::Error` へ遷移し、ペースト・HTTP POST・履歴保存を行わずエラーを返すこと。
   * 不要になった `WhisperEngine::translate_to_english` の呼び出しを廃止する。
   * `Orchestrator::new` の引数変更に伴い、既存の `src-tauri/tests/` だけでなく `src-tauri/src/lib.rs` の呼び出し箇所も `LlamaServerTranslationEngine::new()` を渡すよう最小更新し、Phase 5 単体でコンパイル・テストが通る状態を保つ。

## 3. テスト要件（実時間を待たないこと）

* 変更した `ju-core` と `src-tauri` の該当モジュール単体テストを軽量実行して確認する（`-v` / `--nocapture` なし）。
* ヘルスチェックポーリングやタイムアウト・ライフサイクルテストは差し替え可能な設定・短い値・モックを使い、実時間待機を一切発生させないこと。
* 既存の `src-tauri/tests/` および `src-tauri/src/lib.rs` が `Orchestrator::new` の引数変更でコンパイルエラーになる場合は、最小限のモック/エンジン引数追加で整合を保つこと。

## 4. 完了条件

* 仕上げの完了ゲートとして、**`reifu hook verify`** を **1 回だけ** 実行して全パスさせること（個別のフォーマッタ・Linter・全体テストを完了条件へ重複記載しない）。
* 全ビルド・全静的解析・全単体/結合テストがパスし、`BLOCKED_REPORT.md` が生成されていないこと。
* 修復時は 3 段階エスカレーション（各 Level 最大 3 回、計上限 9 回）を守り、テスト改ざんを禁止する。
* 全ファイルを UTF-8（BOM なし）・LF で保存すること。

## 5. 完了時の出力

1. **変更ファイル一覧**: 作成・更新したファイルパスと責務の要約
2. **テスト・検証結果**: 実行したテストと `reifu hook verify` の結果（事実のみ）
3. **次フェーズへの引き継ぎ事項**: Phase 6（Presentation・UI・トレイ・結合シナリオ）が参照する公開 API / シグネチャ
