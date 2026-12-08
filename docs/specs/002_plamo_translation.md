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
     * `build_plamo_chat_request(&TranslationRequest) -> serde_json::Value`: OpenAI 互換 `/v1/chat/completions` ペイロードを生成する（`messages: [{ "role": "user", "content": source_text }]`, `chat_template_kwargs: { "target_lang": target_lang }`, `temperature: 0.0`）。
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
   5. `format_language_output` で最終テキストを生成し、`build_output_plan` / `build_endpoint_payload` へ `source_text`（後処理済み日本語）・`target_lang`（翻訳実行時 `Some(target_lang)`、未翻訳時 `None`）・`translated_text`・`audio` を渡す。アクティブウィンドウへのペーストおよび非同期 HTTP POST を実行し、履歴（最大 20 件）へ保存して `Idle` へ戻る。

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
   * `llama-server` 実行ファイルは、明示指定がある場合は `validate_existing_file_path` で検証し、未指定時は `ju` 実行ファイルと同階層 → `PATH` の順で探索する。
   * ループバック `127.0.0.1` の空き TCP ポートを確保し、`std::process::Command` で引数を直接指定して起動する（`-m <canonical_gguf> --host 127.0.0.1 --port <port> --jinja --no-prefill-assistant -c 4096`）。Windows では `CREATE_NO_WINDOW` を付与しコンソールウィンドウを表示しない。
   * `/health` エンドポイントをポーリングして起動完了を待機する（ポーリング間隔・試行回数・ヘルスチェック/HTTP クライアントはテストで差し替え可能にし、実時間待機を発生させない）。起動中にプロセスが終了した場合は標準エラー出力等を要約した `JuError::InferenceError` を返す。
   * 推論時は `reqwest::Client`（`Policy::none()`、ループバック固定、タイムアウト設定）で `http://127.0.0.1:<port>/v1/chat/completions` に JSON POST し、`extract_plamo_chat_response` で翻訳文を得る。
   * `reload_model` / `unload_model` / `Drop` の各経路で子プロセスを確実に `kill()` + `wait()` し、孤児プロセスを残さない。
3. **`MockTranslationEngine`**:
   * オフライン単体テスト・結合テスト用の決定論的モック。呼び出された `TranslationRequest` の記録と、未ロード/失敗エラー注入に対応する。

### 3.4 Presentation・UI・トレイ変更（`src-tauri/src/presentation/` & `ui/`）

1. **Tauri コマンド / `AppController`**:
   * `reload_translation_model`: 設定中の `translation_model_path`（および `llama_server_path`）を検証・読み込みし、結果を返す。未設定・ファイル不正・`llama-server` 起動失敗時はエラー記録と `AppState::Error` 遷移を行う。
   * `set_default_language_output`: トレイメニューまたは UI から全体の既定言語出力（`JapaneseOnly` / `EnglishTranslationOnly` / `BilingualJaEn`）を即時変更し、`config.json` へ保存して状態イベントを通知する。
   * `AppStatus`: `translation_model_loaded: bool` を含める。
   * `get_diagnostics`: 翻訳モデル読み込み状態を含め、翻訳モデルパスや `llama_server_path` に含まれるホームディレクトリパスはマスクし、認識本文・翻訳本文は含めない。
2. **タスクトレイメニュー（`tray.rs`）**:
   * 出力言語切替メニュー（「出力: 日本語のみ」「出力: 英語のみ」「出力: 日英同時」）と「翻訳モデル再読込」を追加し、選択時に即座に設定保存とトレイチェック状態・UI 同期を行う。
3. **設定画面（`ui/index.html`, `ui/app.js`, `ui/styles.css`）**:
   * 一般・モデル・辞書タブに「翻訳モデル (PLaMo 3 Translate GGUF)」カードを追加（GGUF パス入力、参照ダイアログ、再読込ボタン、読み込み状態表示、任意の `llama-server` 実行ファイルパス入力）。
   * 録音・後処理・出力タブに「全体の既定出力言語」（`japanese_only` / `english_translation_only` / `bilingual_ja_en`）および「翻訳ターゲット言語」（既定 `en`）設定を追加。
   * 既存どおり `textContent` のみを使用し `innerHTML` への生文字列展開は禁止する。

### 3.5 エッジケース

* フィラー除去後に日本語テキストが空文字（または空白のみ）になった場合は、翻訳エンジンを呼び出さずにスキップする。
* 出力モードが `JapaneseOnly` のときは、翻訳モデルが未設定・未ロードでも通常どおり文字起こしと出力が行われる。
* 出力モードが `EnglishTranslationOnly` または `BilingualJaEn` で翻訳モデルが未ロードまたは推論失敗した場合は、`AppState::Error` へ遷移し、ペースト・HTTP 送信・履歴保存を一切行わない。
* `llama-server` が起動後にクラッシュ・異常終了していた場合は推論失敗として `AppState::Error` へ遷移し、モデル再読込操作で復旧できる。
* 既存の `config.json`（新規フィールドを含まない JSON）を読み込んでもデシリアライズエラーにならず、安全な既定値で補完される。

### 3.6 セキュリティ制約

* `translation_model_path` および `llama_server_path` は Core 層で NUL バイト・`..` パストラバーサルを拒否し、Infra 層で `canonicalize`・`symlink_metadata`・`is_file()` 検証を行う。
* `translation_target_lang`（グローバルおよびモード上書き）は空白トリム後に非空（`None` を除く）、長さ `2..=16`、ASCII 英数字および `-` / `_` のみ許可し、改行・制御文字・プロンプト/タグ注入文字を拒否する。
* `llama-server` 子プロセス起動時は `std::process::Command::args` に配列で引数を直接渡し、`cmd /C` や `sh -c` 等のシェル解釈を一切経由しない。
* `llama-server` の待受ホストは `--host 127.0.0.1` に固定して外部公開を禁止し、HTTP 通信は `reqwest::redirect::Policy::none()` を適用する。
* 診断ログ（`get_diagnostics`）には翻訳モデルパス等のホームディレクトリマスクを適用し、文字起こし原文・翻訳結果・URL 資格情報を含めない。

## 4. 受け入れ基準チェックリスト

### Phase 5: Core・Infra 翻訳パイプライン基盤

- [ ] `AppConfig`（`translation_model_path`, `llama_server_path`, `default_language_output`, `translation_target_lang`）と `ModeBehavior`（`translation_target_lang`）が `#[serde(default)]` 付きで定義され、新規フィールド欠損の既存 `config.json` が後方互換でデシリアライズできること
- [ ] `validate_config` が `translation_model_path`・`llama_server_path` の NUL バイト / `..` を拒否し、`translation_target_lang` の不正形式（空文字・長すぎ・不正文字）を拒否すること
- [ ] `crates/ju-core/src/features/translation/` が `TranslationRequest`・`build_plamo_chat_request`・`extract_plamo_chat_response` を実装し、`crates/ju-core` の `clippy.toml` 境界検査（I/O・OS・NW 禁止）を通過すること
- [ ] `resolve_mode_behavior` が辞書未一致時に `config.default_language_output` を継承し、英語翻訳前に `prepare_japanese_text` でフィラー除去・辞書置換が行われること
- [ ] `LlamaServerTranslationEngine` が GGUF マジックバイト検証、パス境界検証、`Command::args` によるループバック限定起動、`Drop` / `unload_model` 時の子プロセス確実終了を備え、モック/差し替えポーリングにより実時間待機なしでライフサイクル・エラー経路が検証されていること
- [ ] `Orchestrator` が全モードで `WhisperEngine::transcribe` を実行し、日本語後処理が空文字なら翻訳を呼ばずスキップし、翻訳必須モードで `TranslationEngine::translate` を呼び、翻訳未ロード/失敗時は `AppState::Error` に遷移してペースト・HTTP POST・履歴保存をすべて停止することがモック結合テストで確認されていること
- [ ] `EndpointPayload` に `source_text`（後処理済み日本語）と `target_lang` が含まれ、`build_endpoint_payload` / `build_output_plan` の単体テストで `translated_text`・`audio` とともに正しく設定されることが確認されていること

### Phase 6: Presentation・UI・トレイ・結合シナリオ

- [ ] `AppController` と Tauri コマンドに `reload_translation_model` と `set_default_language_output` が追加され、`AppStatus` に `translation_model_loaded`、`get_diagnostics` にホームパスマスク済み翻訳状態が含まれること
- [ ] タスクトレイメニューから「日本語のみ / 英語のみ / 日英同時」の切替と「翻訳モデル再読込」が実行でき、設定ファイル永続化と UI 状態通知が同期すること
- [ ] 設定画面（`ui/index.html`, `ui/app.js`, `ui/styles.css`）から翻訳 GGUF モデルパス設定・参照・再読込、`llama-server` 任意パス設定、全体の既定出力言語および `translation_target_lang` 設定が行え、`textContent` のみで XSS が防止されていること
- [ ] モック `WhisperEngine`・モック `TranslationEngine`・偽時計を用いた結合シナリオテスト（日本語のみ翻訳スキップ、フィラー/辞書置換後の PLaMo 英訳と `EndpointPayload` の `source_text`/`translated_text`/`target_lang`/`audio` 出力、日英同時出力＋`EndpointPayload` 送信、翻訳失敗時のエラー停止と日本語誤出力防止、不正 `translation_target_lang` / パストラバーサル拒否）が実時間待機なしでパスすること
- [ ] `reifu hook verify` がエラー 0 で完了し、`BLOCKED_REPORT.md` が生成されていないこと

### 手動確認項目（実機環境）

- [ ] 実 `pfnet/plamo-3-translate-0.8b-GGUF` と実 `llama-server` バイナリを配置してパス指定し、日本語発話が英語文字起こし・日英同時出力としてアクティブウィンドウへペーストされること
- [ ] `ju` アプリ終了時およびモデル再読込時に、バックグラウンドの `llama-server` プロセスが残留しないこと
