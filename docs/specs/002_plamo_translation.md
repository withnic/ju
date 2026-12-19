# 002_plamo_translation — PLaMo 3 Translate 翻訳機能仕様書

参照正本:
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/001_initial_mvp.md`

## 1. 背景・目的

現行の `ju` は `LanguageOutputMode`（`JapaneseOnly` / `EnglishTranslationOnly` / `BilingualJaEn`）の枠組みを備えているが、翻訳実体は Whisper 内蔵の `translate = true`（音声から英語への直接推論）に依存している。このため、`seimon` で育成した日本語特化カスタム Whisper モデルでは英訳品質や表記揺れ制御に限界がある。また、アプリ全体の既定言語出力を `AppConfig` で設定したり、タスクトレイから即時に切り替えたりする手段がない。

本機能では、翻訳特化ローカル LLM **`pfnet/plamo-3-translate-0.8b`**（GGUF 版 `pfnet/plamo-3-translate-0.8b-GGUF`）を用いたテキスト翻訳パイプラインを導入し、**日本語文字起こし → フィラー除去・辞書置換 → PLaMo 翻訳** の順序で高品質な英語翻訳および日英同時出力を実現する。

さらに、PLaMo 3 Translate が 53 言語に対応している特性を活かし、将来的に韓国語（`ko`）や中国語（`zh-Hans`）など英語以外のターゲット言語へも最小限の拡張で対応できるよう、Core の翻訳リクエスト・Infra の `TranslationEngine` トレイト・設定スキーマに `target_lang` パラメータ（今回既定 `"en"`）を組み込む。

## 2. スコープ

### In-Scope

* `pfnet/plamo-3-translate-0.8b` GGUF ファイルのパス指定による読み込み・常駐（裏側で `ju` が `llama-server` 子プロセスを自動起動・ヘルスチェック・終了管理し、ユーザーの手動サーバー起動を不要にする）。
* 翻訳パイプラインの統一（日本語文字起こし → フィラー除去・辞書置換・末尾句点除去 → PLaMo 翻訳。既存の Whisper `translate = true` 経路は廃止）。
* 全体の既定言語出力（`default_language_output`: `JapaneseOnly` / `EnglishTranslationOnly` / `BilingualJaEn`）および翻訳先言語（`translation_target_lang`: 既定 `"en"`）の設定追加（`ModeBehavior` でモード別上書き可能）。
* タスクトレイメニューおよび設定画面からの言語出力ワンクリック切替、翻訳 GGUF モデルパス指定・参照ダイアログ・再読込。
* 翻訳モデル未ロード・推論失敗・`llama-server` 異常時は `AppState::Error` へ遷移し、ペースト / HTTP 出力・履歴保存を停止して日本語の誤出力を防ぐ。

### Out-of-Scope

* GGUF モデルファイルや `llama-server` バイナリの自動ダウンロード機能。
* UI 上での多言語選択ドロップダウン（韓国語・中国語等の UI 選択は将来フェーズで追加する。今回はデータ構造とリクエスト生成を `target_lang` 対応とし既定値 `"en"` で運用する）。
* 翻訳専用の別グローバルホットキー追加。
* 外部で手動起動したリモート LLM サーバーへの接続設定。

## 3. 詳細仕様

### 3.1 データ変更（`crates/ju-core`）

既存の `config.json` をエラーなく読み込めるよう、追加フィールドはすべて `#[serde(default)]` で後方互換を維持する。

1. **`AppConfig` 追加フィールド**:
   * `translation_model_path: String`（既定: `""`）
   * `llama_server_path: Option<String>`（既定: `None` — 未指定時は実行ファイル同階層または `PATH` から `llama-server` / `llama-server.exe` を自動検出）
   * `default_language_output: LanguageOutputMode`（既定: `JapaneseOnly`）
   * `translation_target_lang: String`（既定: `"en"`）
2. **`ModeBehavior` 追加フィールド**:
   * `translation_target_lang: Option<String>`（既定: `None` — `None` の場合は `AppConfig.translation_target_lang` を継承）
3. **`resolve_mode_behavior` の変更**:
   * 辞書モードに一致しない場合のフォールバック既定挙動における `language_output` は、固定値 `JapaneseOnly` ではなく `config.default_language_output` を使用する。
   * 一致した `ModeBehavior` に `translation_target_lang` が未設定（`None`）の場合の有効言語解決ヘルパーを提供する。
4. **新規 Core モジュール `crates/ju-core/src/features/translation/`**:
   * `model.rs`: `TranslationRequest { source_text: String, target_lang: String }`
   * `service.rs`:
     * `build_plamo_chat_request(&TranslationRequest) -> serde_json::Value`: OpenAI 互換 `/v1/chat/completions` ペイロードを生成する（`messages: [{ "role": "user", "content": source_text }]`, `chat_template_kwargs: { "target_lang": target_lang }`, `temperature: 0.0`, `stream: false`）。
     * `extract_plamo_chat_response(&str) -> JuResult<String>`: `choices[0].message.content` を抽出し前後空白をトリムして返す。JSON 不正・`choices` 空・空文字列は `JuError::InferenceError` を返す。
5. **`EndpointPayload` 追加フィールド（`crates/ju-core/src/features/routing/model.rs`）**:
   * `#[serde(default)] pub source_text: String`（フィラー除去・辞書置換・末尾句点除去後の日本語テキスト）
   * `#[serde(default)] pub target_lang: Option<String>`（翻訳実行時は `Some(target_lang)`、未翻訳時は `None`）
   * 既存フィールド（`text`, `translated_text`, `audio` 等）はそのまま維持し、`EnglishTranslationOnly` 時も受け手側が「元の日本語」「翻訳文」「ターゲット言語」「最終整形文」「感情・声量（`audio`）」を複数同時に利用、または必要な 1 項目のみ選択して取得できるようにする。

### 3.2 パイプライン順序（`ju-core` & `Orchestrator`）

1. `crates/ju-core/src/features/pipeline/` に日本語テキスト前処理（フィラー除去 → `voice-glossary.yaml` 辞書置換 → 末尾句点除去・トリム）を行う純粋関数 `prepare_japanese_text` を切り出す。
2. `Orchestrator::stop_recording_and_process` は以下の順序で処理する：
   1. 録音停止後、無効モード判定（`behavior.disabled`）と音響無音/短時間スキップ判定（`analyze_pcm`）を実行する。
   2. 全 `LanguageOutputMode` 共通で `WhisperEngine::transcribe` を実行する（`WhisperEngine::translate_to_english` の呼び出しは廃止）。
   3. `prepare_japanese_text` で日本語後処理を行う。結果が空文字の場合は翻訳エンジンを呼ばず、`OrchestratorSkipReason::Pipeline(SkipReason::EmptyAfterProcessing)` として `Idle` へ戻る。
   4. `behavior.language_output` が `EnglishTranslationOnly` または `BilingualJaEn` の場合、`TranslationEngine::translate(&TranslationRequest { source_text, target_lang })` を実行する。翻訳が失敗または未ロードの場合は `fail_with_error` で `AppState::Error` へ遷移し、ペースト・HTTP POST・履歴保存を行わずエラーを返す。
   5. `format_language_output` で最終テキストを生成し、空文字または空白のみとなった場合は `OrchestratorSkipReason::Pipeline(SkipReason::EmptyAfterProcessing)` として `Idle` へ戻る。それ以外の場合は `build_output_plan` / `build_endpoint_payload` へ `source_text`（後処理済み日本語）・`target_lang`（翻訳実行時 `Some(target_lang)`、未翻訳時 `None`）・`translated_text`・`audio` を渡す。アクティブウィンドウへのペーストおよび非同期 HTTP POST を実行し、履歴（最大 20 件、`TranscriptionRecord.raw_text` は既存 `history.json` 互換のため Whisper 生出力を保持）へ保存して `Idle` へ戻る。
   6. `Orchestrator` に `unload_translation_model(&self)` を設け、後述の Tauri 終了経路およびモデルパス空変更時に呼び出せるようにする。

### 3.3 Infra 翻訳エンジン（`src-tauri/src/infra/translation_engine.rs`）

1. **`TranslationEngine` トレイト（`Send + Sync`）**:
   * `load_model(&mut self, model_path: &str, llama_server_path: Option<&str>) -> JuResult<()>`
   * `reload_model(&mut self) -> JuResult<()>`
   * `unload_model(&mut self)`
   * `loaded_model_path(&self) -> Option<&Path>`
   * `is_ready(&self) -> bool`
   * `translate(&self, request: &TranslationRequest) -> JuResult<String>`
2. **`LlamaServerTranslationEngine`**:
   * `model_path` を `validate_existing_file_path` で検証した上で先頭 4 バイトを読み取り、`b"GGUF"` であることを検証する（Whisper `.bin` 誤指定等を明快に拒否する）。
   * `llama-server` 実行ファイルは、ユーザー明示指定（`Some(非空)`）時は `validate_existing_file_path` でシンボリックリンクを含め検証する。未指定（`None` または空白のみ）時は `ju` 実行ファイルと同階層 → `PATH` の順で探索し、macOS Homebrew 等のシンボリックリンク配置を許容しつつ `canonicalize` と `is_file()` で検証する。
   * Windows では `canonicalize` が返す `\\?\C:\...` 形式（および `\\?\UNC\...`）を `whisper_engine.rs` の `normalize_native_path` と同様に正規化してから、実行ファイルパスおよび `-m <normalized_gguf>` 引数へ渡す。
   * ループバック `127.0.0.1` の空き TCP ポートを確保し、`std::process::Command` で引数を直接指定して起動する（`-m <normalized_gguf> --host 127.0.0.1 --port <port> --jinja --no-prefill-assistant -c 4096`）。Windows では `CREATE_NO_WINDOW` を付与しコンソールウィンドウを表示しない。
   * 起動ごとに CSPRNG（`getrandom` 等）でワンタイム API キー（例: 32 バイト hex）を生成し、コマンドライン引数での露出を避けるため環境変数 `LLAMA_API_KEY` で `llama-server` 子プロセスへ渡す。`/v1/chat/completions` リクエスト時は `Authorization: Bearer <token>` ヘッダを付与し、トークン値はログ・エラー・診断情報へ一切出力しない。
   * `stdout` は `Stdio::null()` とし、`stderr` は軽量スレッドで有界バッファ（例: 末尾 4〜8 KiB）へ継続ドレインしてパイプ詰まりによるデッドロックを防ぎつつ、起動失敗・推論失敗時のエラー要約に利用する。
   * `src-tauri/Cargo.toml` では `reqwest/blocking` を有効化せず、Tokio ランタイム上での `blocking` クライアントドロップによるパニックも防ぐため、HTTP 通信をモジュール内トレイト（例: `TranslationHttpClient`）で抽象化する。本番実装は非同期 `reqwest::Client`（`Policy::none()`、ループバック固定、タイムアウト設定）を既存ランタイム外または専用スレッド経由で安全に実行し、`/health` ポーリングおよび `/v1/chat/completions` POST（`extract_plamo_chat_response` で翻訳文取得）を行う（テスト時はモック実装/短い設定で実時間待機を発生させない）。起動中にプロセスが終了した場合は `stderr` 要約を含む `JuError::InferenceError` を返す。
   * `reload_model` / `unload_model` / `Drop` の各経路で子プロセスを確実に `kill()` + `wait()` し、孤児プロセスを残さない。さらに Tauri 常駐スレッド（`spawn_hotkey_event_listener` / `spawn_recording_elapsed_ticker`）が `Arc<Orchestrator>` を保持して `app.exit(0)` 時に `Drop` が走らないため、トレイ「終了」および Tauri `RunEvent::Exit` で明示的に `Orchestrator::unload_translation_model()` を呼ぶ。
3. **`MockTranslationEngine`**:
   * オフライン単体テスト・結合テスト用の決定論的モック。呼び出された `TranslationRequest` の記録と、未ロード/失敗エラー注入に対応する。

### 3.4 Presentation・UI・トレイ変更（`src-tauri/src/presentation/` & `ui/`）

1. **Tauri コマンド / `AppController`**:
   * `reload_translation_model`: 設定中の `translation_model_path`（および `llama_server_path`）を検証・読み込みし、結果を返す（戻り値のパスにも `mask_sensitive_text` を適用する）。Tauri コマンド版は `spawn_blocking` 等で非同期実行して UI スレッドをブロックせず、未設定・ファイル不正・`llama-server` 起動失敗時はエラー記録と `AppState::Error` 遷移を行う。
   * `unload_translation_model`: 稼働中の `llama-server` 子プロセスを即座に終了してメモリ/VRAM を解放し、状態イベントを通知する。
   * `set_default_language_output`: トレイメニューまたは UI から全体の既定言語出力（`JapaneseOnly` / `EnglishTranslationOnly` / `BilingualJaEn`）を即時変更し、`config.json` へ保存して状態イベントおよびトレイチェック状態を同期する。
   * `save_config`: `translation_model_path` が非空から空文字へ変更された場合は `unload_translation_model()` を呼び出し、変更後の `default_language_output` をトレイチェック状態と状態イベントへ双方向同期する。
   * `pick_translation_model_file`（`.gguf` フィルタ）および必要に応じて `pick_llama_server_file` コマンドを追加する。
   * `AppStatus`: `translation_model_loaded: bool` および `default_language_output: LanguageOutputMode` を含め、トレイ切替時に設定画面の既定出力言語ドロップダウンを即時同期できるようにする。
   * `get_diagnostics`: `translation_model_loaded`、マスク済み `translation_model_path`、マスク済み `llama_server_path`、`default_language_output`、`translation_target_lang` を含め、認識本文・翻訳本文は含めない。
   * `lib.rs` の起動時翻訳モデル初期ロードはバックグラウンドスレッドで非ブロッキング実行し、完了時に状態イベントを通知する。既定出力が「日本語のみ」の場合は起動時に翻訳モデルを読み込まない。翻訳が必要な発話でモデルが未ロードならその場で読み込み、既定出力が「日本語のみ」でモード別設定による翻訳の場合は処理後にアンロードする。また `RunEvent::Exit` 時に `unload_translation_model()` を明示呼び出しする。
2. **タスクトレイメニュー（`tray.rs`）**:
   * 出力言語切替メニュー（「出力: 日本語のみ」「出力: 英語のみ」「出力: 日英同時」の `CheckMenuItem`）と「翻訳モデル再読込」を追加し、`CheckMenuItem` ハンドルを管理状態に保持して `set_default_language_output` / `save_config` の双方からチェック状態と UI 状態を双方向同期する。
   * 「終了」（`MENU_QUIT`）ハンドラでは `app.exit(0)` の前に `unload_translation_model()` を明示呼び出しする。
3. **設定画面（`ui/index.html`, `ui/app.js`, `ui/styles.css`）**:
   * 一般・モデル・辞書タブに「翻訳モデル (PLaMo 3 Translate GGUF)」カードを追加（GGUF パス入力、参照ダイアログ、再読込ボタン、「停止（アンロード）」ボタン、読み込み状態表示、任意の `llama-server` 実行ファイルパス入力）。同カード内に「翻訳モデルを読み込むと、裏側で PC 内部専用（`127.0.0.1`・空きポート自動選択）の `llama-server` が自動起動します。不要なときは『停止』ボタンで即座に終了でき、`ju` 終了時にも自動停止します。」という注意書きを表示する。
   * 録音・後処理・出力タブに「全体の既定出力言語」（`japanese_only` / `english_translation_only` / `bilingual_ja_en`）および「翻訳ターゲット言語」（既定 `en`）設定を追加。
   * 既存どおり `textContent` のみを使用し `innerHTML` への生文字列展開は禁止する。

### 3.5 エッジケース

* フィラー除去後に日本語テキストが空文字（または空白のみ）になった場合は、翻訳エンジンを呼び出さずにスキップする。
* 出力モードが `JapaneseOnly` のときは、翻訳モデルが未設定・未ロードでも通常どおり文字起こしと出力が行われる。
* 出力モードが `EnglishTranslationOnly` または `BilingualJaEn` で翻訳モデルが未ロードまたは推論失敗した場合は、`AppState::Error` へ遷移し、ペースト・HTTP 送信・履歴保存を一切行わない。
* `llama-server` が起動後にクラッシュ・異常終了していた場合は推論失敗として `AppState::Error` へ遷移し、モデル再読込操作で復旧できる。
* 既存の `config.json`（新規フィールドを含まない JSON）を読み込んでもデシリアライズエラーにならず、安全な既定値で補完される。

### 3.6 セキュリティ制約

* `translation_model_path` および `llama_server_path` は Core 層で NUL バイト・`..` パストラバーサルを拒否し、Infra 層ではユーザー明示指定時に `validate_existing_file_path`（`canonicalize`・`symlink_metadata`・`is_file()`）、`llama_server_path` 未指定時の自動検出時に `canonicalize`・`is_file()` 検証を行う。
* `translation_target_lang`（グローバルおよび `ModeBehavior.translation_target_lang` が `Some(v)` の場合）は前後空白や空文字を許可せず、長さ `2..=16`、ASCII 英数字および `-` / `_` のみ許可して、改行・制御文字・プロンプト/タグ注入文字・`Some("")` / 空白のみを拒否する（UI で空欄の場合は `null` を送る）。
* `llama-server` 子プロセス起動時は `std::process::Command::args` に配列で引数を直接渡し、`cmd /C` や `sh -c` 等のシェル解釈を一切経由しない。
* `llama-server` の待受ホストは `--host 127.0.0.1` に固定して外部公開を禁止し、起動ごとのワンタイム API キー（環境変数 `LLAMA_API_KEY` 渡し）と `Authorization: Bearer` 認証により同一 PC 内の他アプリからの無断アクセスも防止する。HTTP 通信は `reqwest::redirect::Policy::none()` を適用する。
* 診断ログ（`get_diagnostics`）には翻訳モデルパス等のホームディレクトリマスクを適用し、文字起こし原文・翻訳結果・URL 資格情報を含めない。

## 4. 受け入れ基準チェックリスト

### Phase 5: Core・Infra 翻訳パイプライン基盤

- [x] `AppConfig`（`translation_model_path`, `llama_server_path`, `default_language_output`, `translation_target_lang`）と `ModeBehavior`（`translation_target_lang`）が `#[serde(default)]` 付きで定義され、新規フィールド欠損の既存 `config.json` が後方互換でデシリアライズできること
- [x] `validate_config` が `translation_model_path`・`llama_server_path` の NUL バイト / `..` を拒否し、グローバルおよび `ModeBehavior`（`Some(...)`）の `translation_target_lang` について不正形式（空文字・前後空白・長すぎ・不正文字）を拒否すること
- [x] `crates/ju-core/src/features/translation/` が `TranslationRequest`・`build_plamo_chat_request`（`"stream": false` 含む）・`extract_plamo_chat_response` を実装し、`crates/ju-core` の `clippy.toml` 境界検査（I/O・OS・NW 禁止）を通過すること
- [x] `resolve_mode_behavior` が辞書未一致時に `config.default_language_output` を継承し、英語翻訳前に `prepare_japanese_text` でフィラー除去・辞書置換が行われること
- [x] `LlamaServerTranslationEngine` が GGUF マジックバイト検証、明示パスのシンボリックリンク拒否と `PATH` 自動検出時の `canonicalize` + `is_file()` 検証、Windows `\\?\` パス正規化、`Command::args` によるループバック限定起動、起動ごとのワンタイム `LLAMA_API_KEY` 環境変数設定と `Authorization: Bearer` ヘッダ付与（エラー/ログへの非露出）、`stdout` null / `stderr` 有界ドレイン、`TranslationHttpClient` 抽象化による安全な非同期 HTTP 通信、`Drop` / `unload_model` / `Orchestrator::unload_translation_model` 時の子プロセス確実終了を備え、モック/差し替えポーリングにより実時間待機なしでライフサイクル・エラー経路が検証されていること
- [x] `Orchestrator` が全モードで `WhisperEngine::transcribe` を実行し、日本語後処理が空文字なら翻訳を呼ばずスキップし、翻訳必須モードで `TranslationEngine::translate` を呼び、翻訳未ロード/失敗時は `AppState::Error` に遷移してペースト・HTTP POST・履歴保存をすべて停止することがモック結合テストで確認されていること
- [x] `EndpointPayload` に `source_text`（後処理済み日本語）と `target_lang` が含まれ、`build_endpoint_payload` / `build_output_plan` の単体テストで `translated_text`・`audio` とともに正しく設定されることが確認されていること

### Phase 6: Presentation・UI・トレイ・結合シナリオ

- [x] `AppController` と Tauri コマンドに非同期 `reload_translation_model`・`unload_translation_model`・`set_default_language_output`・`pick_translation_model_file` が追加され、`AppStatus` に `translation_model_loaded` と `default_language_output`、`get_diagnostics` にホームパスマスク済み翻訳状態・パスが含まれること
- [x] タスクトレイメニューから「日本語のみ / 英語のみ / 日英同時」の切替と「翻訳モデル再読込」が実行でき、`set_default_language_output` / `save_config` の双方で設定ファイル永続化・トレイチェック状態・UI 状態通知が双方向同期し、`MENU_QUIT` / `RunEvent::Exit` で `unload_translation_model` が明示実行されること
- [x] 設定画面（`ui/index.html`, `ui/app.js`, `ui/styles.css`）から翻訳 GGUF モデルパス設定・参照・再読込・停止（アンロード）、`llama-server` 任意パス設定、全体の既定出力言語および `translation_target_lang` 設定が行え、裏で `llama-server`（`127.0.0.1`・空きポート自動選択）が起動・停止する旨の注意書きが表示され、`textContent` のみで XSS が防止されていること
- [x] モック `WhisperEngine`・モック `TranslationEngine`・偽時計を用いた結合シナリオテスト（日本語のみ翻訳スキップ、フィラー/辞書置換後の PLaMo 英訳と `EndpointPayload` の `source_text`/`translated_text`/`target_lang`/`audio` 出力、日英同時出力＋`EndpointPayload` 送信、翻訳失敗時のエラー停止と日本語誤出力防止、`unload_translation_model` / 翻訳パス空保存時のアンロードで `translation_model_loaded == false` へ戻ること、不正 `translation_target_lang` / パストラバーサル拒否）が実時間待機なしでパスすること
- [x] `reifu hook verify` がエラー 0 で完了し、`BLOCKED_REPORT.md` が生成されていないこと

### 手動確認項目（実機環境）

- [ ] 実 `pfnet/plamo-3-translate-0.8b-GGUF` と実 `llama-server` バイナリを配置してパス指定し、日本語発話が英語文字起こし・日英同時出力としてアクティブウィンドウへペーストされること
- [ ] `ju` アプリ終了時およびモデル再読込時に、バックグラウンドの `llama-server` プロセスが残留しないこと
