# Phase 6: PLaMo 3 Translate UI・トレイ切替・結合シナリオ完走

## 1. 参照ドキュメント（実装前に必ず読み込むこと）

* `CORE.md`
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/002_plamo_translation.md`

## 2. 前フェーズからの引き継ぎ

* Phase 5 により、`ju-core`（`AppConfig` / `ModeBehavior` 拡張、`features::translation`、`prepare_japanese_text`）および `src-tauri/src/infra/`（`TranslationEngine` / `LlamaServerTranslationEngine` / `MockTranslationEngine`、`Orchestrator` 翻訳パイプライン統合）が揃っている状態から開始する。
* Presentation 層（`src-tauri/src/presentation/`）とフロントエンド（`ui/`）にはビジネスロジックや直接のファイル/プロセス/ネットワーク操作を書かず、入力検証・表示整形・`Orchestrator` 呼び出しのみに留めること。

## 3. 今回の実装タスク

1. **Presentation コマンド & 状態・診断更新（`src-tauri/src/presentation/commands.rs`, `src-tauri/src/lib.rs`）**:
   * `AppController` および Tauri invoke コマンド（`lib.rs` の `generate_handler!` にも登録）に以下を追加・更新する：
     * `reload_translation_model`: `AppConfig.translation_model_path` と `llama_server_path` を用いて `Orchestrator::load_translation_model` / `reload_translation_model` を実行し、結果を返す（戻り値パスも `mask_sensitive_text` でマスク）。Tauri コマンド側は `spawn_blocking` 等で非同期実行して UI スレッドをブロックせず、未設定時は分かりやすい `ValidationError` とエラー記録を行う。
     * `unload_translation_model`: `Orchestrator::unload_translation_model` を実行して稼働中の `llama-server` 子プロセスを即座に終了し、状態イベントを通知する。
     * `set_default_language_output`: `LanguageOutputMode` を受け取り、`AppConfig.default_language_output` を更新・保存して状態イベントおよびトレイチェック状態を同期する。
     * `save_config`: `translation_model_path` が非空から空文字へ変更された場合は `unload_translation_model()` を呼び出し、変更後の `default_language_output` をトレイチェック状態・状態イベントへ同期する。
     * `pick_translation_model_file`（`.gguf` フィルタ）および必要に応じて `pick_llama_server_file` を追加する。
   * `AppStatus` に `translation_model_loaded: bool` と `default_language_output: LanguageOutputMode` を追加する（トレイ切替時に UI の既定言語ドロップダウンを即時同期するため）。
   * `get_diagnostics` に `translation_model_loaded`、マスク済み `translation_model_path`・`llama_server_path`（`mask_sensitive_text` 適用）、`default_language_output`、`translation_target_lang` を含め、文字起こし原文・翻訳文を含めない。
   * Tauri アプリ起動時（`lib.rs`）の翻訳モデル初期ロードはバックグラウンドスレッドで非ブロッキング実行し、完了時に状態イベントを通知する。また `builder.build(...)?.run(|app_handle, event| ...)` で `RunEvent::Exit` 時に `unload_translation_model()` を明示呼び出しして `llama-server` 子プロセスを確実に終了する。

2. **タスクトレイメニュー拡張（`src-tauri/src/presentation/tray.rs`）**:
   * トレイメニューに出力言語のワンクリック切替項目（`CheckMenuItem`：「出力: 日本語のみ」「出力: 英語のみ」「出力: 日英同時」）および「翻訳モデル再読込」を追加し、`CheckMenuItem` ハンドルを管理状態に保持する。
   * 参考シグネチャ（Tauri v2 `tauri::menu::CheckMenuItem`）: `CheckMenuItem::with_id(app, id, text, enabled, checked, None::<&str>)` および `item.set_checked(bool) -> tauri::Result<()>`（`~/.cargo/registry` 等のワークスペース外ディレクトリは参照せず、型確認は `cargo check` で行うこと）。
   * 言語出力項目クリック時に `AppController::set_default_language_output` を呼び出して即座に設定保存し、`set_default_language_output` と `save_config` の双方からトレイのチェック表示および設定画面の状態イベントを双方向同期する。
   * `MENU_QUIT` ハンドラでは `app.exit(0)` の前に `unload_translation_model()` を明示呼び出しする。

3. **設定画面 UI 拡張（`ui/index.html`, `ui/app.js`, `ui/styles.css`）**:
   * **一般・モデル・辞書タブ**:
     * 「翻訳モデル (PLaMo 3 Translate GGUF)」カードを追加し、翻訳 GGUF パス入力、参照ボタン、翻訳モデル再読込ボタン、「停止（アンロード）」ボタン、読み込み状態表示、および任意設定の `llama-server` 実行ファイルパス入力欄を実装する。また同カード内に「翻訳モデルを読み込むと、裏側で PC 内部専用（`127.0.0.1`・空きポート自動選択）の `llama-server` が自動起動します。不要なときは『停止』ボタンで即座に終了でき、`ju` 終了時にも自動停止します。」という注意書きを表示する。
   * **録音・後処理・出力タブ**:
     * 「全体の既定出力言語」（`japanese_only`: 日本語のみ / `english_translation_only`: 英語のみ / `bilingual_ja_en`: 日英同時）および「翻訳ターゲット言語」（既定 `en`）の入力欄を追加する。
   * モード別ルール一覧にも必要に応じてモード単位の `translation_target_lang`（任意上書き）を編集・保持できるようにし、空欄時は `null`（`None`）を送信して `Some("")` によるバリデーションエラーを防ぐこと（既存モード設定を破壊しないこと）。
   * XSS 防止のため、すべての動的テキスト描画に `textContent` のみを使用し、`innerHTML` への生文字列展開を禁止する。

4. **結合シナリオテスト & 仕様チェックリスト更新（`src-tauri/tests/`, `docs/specs/002_plamo_translation.md`）**:
   * モック `WhisperEngine`・モック `TranslationEngine`・モック OS/HTTP アダプタ・偽時計を用い、Presentation（`AppController`）から `Orchestrator` を通じた以下の全結合シナリオを実時間待機なしで検証する：
     1. `JapaneseOnly`: 日本語文字起こしのみが実行され、`TranslationEngine` が呼ばれないこと
     2. `EnglishTranslationOnly`: 日本語文字起こし → フィラー除去・辞書置換後のテキストが `TranslationEngine` へ渡り、その英訳が出力・保存されるとともに、`EndpointPayload` に `source_text`（後処理済み日本語）・`translated_text`・`target_lang`・`text`・`audio` がすべて含まれること
     3. `BilingualJaEn`: 日本語後処理文と PLaMo 翻訳文がテンプレート展開され、`EndpointPayload` に `source_text`・`translated_text`・`target_lang`・`text`・`audio` がすべて含まれて送信されること
     4. フィラー除去後に空文字となった場合：`TranslationEngine` が呼ばれず安全にスキップされること
     5. 翻訳モデル未ロード／推論失敗時：`AppState::Error` へ遷移し、ペースト・HTTP POST・履歴保存が行われない（日本語が誤出力されない）こと
     6. `set_default_language_output` による切替永続化、`unload_translation_model` および `translation_model_path` 空保存時の自動アンロードで `translation_model_loaded == false` へ戻ること、および不正な `translation_target_lang`・`..` パストラバーサル指定時の保存拒否と既存設定保護、診断ログのパス・本文マスク確認
   * テストがすべて通ったら、`docs/specs/002_plamo_translation.md`（および `docs/design/01_project_overview.md` の該当チェック項目）の自動確認可能なチェック項目を更新する（実機手動確認項目は未チェックのまま残す）。

## 4. テスト要件（実時間を待たないこと）

* 結合シナリオテストではモックエンジンと偽時計を使用し、実時間待機や実 `llama-server` バイナリ起動に依存しないこと。
* 実装中は変更したテストのみを軽量実行（`-v` / `--nocapture` なし）で確認する。

## 5. 完了条件

* 仕上げの完了ゲートとして、**`reifu hook verify`** を **1 回だけ** 実行して全パスさせること（個別のフォーマッタ・Linter・全体テストを完了条件へ重複記載しない）。
* 全ビルド・全静的解析・全単体/結合/セキュリティテストがパスし、`BLOCKED_REPORT.md` が生成されていないこと。
* 修復時は 3 段階エスカレーション（各 Level 最大 3 回、計上限 9 回）を守り、テスト改ざんを禁止する。
* 一時ファイルや不要な成果物を残さず、UTF-8（BOM なし）・LF で保存すること。

## 6. 完了時の出力

1. **変更ファイル一覧**: 作成・更新したファイルパスと責務の要約
2. **テスト・検証結果**: 実行したテストと `reifu hook verify` の結果（事実のみ）
3. **完了報告**: `docs/specs/002_plamo_translation.md` の達成状況と、実 `plamo-3-translate-0.8b` GGUF + 実 `llama-server` を用いた手動確認手順の案内
