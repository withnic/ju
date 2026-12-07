# Phase 4: Tauri v2 UI・トレイ常駐・結合シナリオ完走

## 1. 参照ドキュメント（実装前に必ず読み込むこと）

* `CORE.md`
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/001_initial_mvp.md`

## 2. 前フェーズからの引き継ぎ

* Phase 1〜3 により、`ju-core` と `src-tauri/src/infra/`（ストレージ、辞書ホットリロード、録音、Whisper 推論、OS アダプタ、HTTP クライアント、オーケストレータ）が揃っている状態から開始する。
* Presentation 層（`src-tauri/src/presentation/`）とフロントエンド（`ui/`）にはビジネスロジックや直接のファイル/ネットワーク I/O を書かず、入力検証・表示整形・`Orchestrator` 呼び出しのみに留めること。

## 3. 今回の実装タスク

1. **Tauri v2 導入・コマンド & 状態管理（`src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, `src-tauri/capabilities/`, `src-tauri/icons/`, `src-tauri/src/presentation/commands.rs`, `src-tauri/src/lib.rs`, `src-tauri/src/main.rs`）**:
   * `src-tauri/Cargo.toml` へ `tauri` v2 等を追加し、`tauri::generate_context!()` 用に `src-tauri/icons/` へ最小アイコンを配置する。
   * `src-tauri/tauri.conf.json` に厳格 CSP（`default-src 'self'`、外部スクリプト禁止）を設定し、`src-tauri/capabilities/` には必要な最小限の権限のみを付与する。
   * 以下の Tauri invoke コマンドを実装する：
     * 設定取得・保存（`get_config`, `save_config` — Core バリデーション & Infra アトミック保存、スタートアップ登録同期、ホットキー/辞書監視の再反映）
     * モデル再読込（`reload_model`）
     * 入力マイクデバイス一覧取得（`list_input_devices`）
     * 現在の辞書・モード一覧取得（`get_glossary_summary`）
     * 直近履歴 20 件取得（`get_history`）
     * 診断ログ文字列取得（`get_diagnostics` — OS、モデル状態、辞書状態、直近エラーのみを含め、ホームディレクトリパスはマスクし、認識本文や URL 資格情報は含めない）
     * 状態取得 / アクセシビリティ権限誘導確認（`get_status`）
   * ウィンドウを閉じる操作（`CloseRequested`）時にプロセスを終了せずウィンドウを非表示にし、タスクトレイ常駐を継続する。
2. **タスクトレイ常駐（`src-tauri/src/presentation/tray.rs`）**:
   * `tray-icon` / Tauri TrayBuilder を用いてタスクトレイアイコンとメニュー（`設定を開く` / `モデル再読込` / `履歴` / `終了`）を実装する。
   * `終了` 選択時のみ正常終了（終了コード `0`）する。
3. **非フォーカス最前面状態バッジ（`src-tauri/src/presentation/badge.rs`, `ui/badge.html`）**:
   * フォーカスを奪わない最前面（`always_on_top`, `focusable: false` 相当）小型ウィンドウを画面端へ配置し、オーケストレータの状態イベントに応じて「待機 / 録音中 / 認識中 / エラー」と録音中の経過秒数をリアルタイム表示する。
4. **設定・履歴・診断 UI（`ui/index.html`, `ui/app.js`, `ui/styles.css`）**:
   * Node.js ビルド依存なしの Vanilla HTML/CSS/JS で実装する（XSS 対策としてユーザー入力・履歴テキスト描画時は `textContent` を使用し、`innerHTML` への生文字列展開を禁止する）。
   * 以下の機能を網羅する：
     * マイクデバイス選択、GGUF モデルパス指定＋「モデル再読込」ボタン、Windows スタートアップ登録切替
     * ホットキー文字列、トリガー方式（`Hold` / `Toggle`）、無音閾値・最小発話時間、フィラー語リスト編集、クリップボード復元設定
     * 出力先・デフォルトエンドポイント URL・外部エンドポイント許可切替
     * モード別ルール一覧・編集（`initial_prompt`, `language_output`, `bilingual_template`, `remove_fillers`, `strip_trailing_period`, `paste_shortcut_override`, `output_destination`, `endpoint_url`, `disabled`）
     * 直近履歴 20 件表示（日時・適用モード・認識結果・翻訳結果・音量/感情メタデータ）と各行のワンクリックコピー
     * 診断情報ワンクリックコピーおよびエラー状態通知バナー（macOS アクセシビリティ権限不足時の誘導含む）

## 4. テスト要件（実時間を待たないこと）

* 状態バッジの経過秒数カウントや結合シナリオテストでは偽の時計・短い間隔を使用し、実時間待機を行わないこと。
* **結合シナリオテスト（`src-tauri/tests/`）**:
  * モック推論エンジン・モック音声キャプチャ・モック OS アダプタ・モック HTTP クライアント・偽時計を組み合わせ、Presentation 層のコマンド入力検証から `Orchestrator` を通じた以下の全結合シナリオを検証する：
    1. 日本語のみ文字起こし + フィラー除去 + `voice-glossary.yaml` モード別置換 + 通常アプリペースト
    2. 英語翻訳のみ出力 + WSL ターミナル（`WindowsTerminal.exe`）向け `Ctrl+Shift+V` 自動切替 + 非破壊クリップボード復元
    3. 日英同時出力（`BilingualJaEn` テンプレート展開）+ HTTP エンドポイント非同期 JSON POST（`AudioMetadata` 含む）
    4. 無音・最小発話時間未満での自動スキップ（推論・ペースト・履歴追加が行われないこと）
    5. 不正設定保存（パストラバーサル / 未許可外部 URL）時のエラー返却と既存設定保護
    6. 履歴 20 件上限ローテーションおよび診断ログ生成（ホームパスがマスクされ、認識本文や URL 資格情報等の個人情報が含まれないこと）
* すべてパスした上で、`docs/specs/001_initial_mvp.md` のチェックリスト項目と整合していることを確認し、満たした項目を更新する。

## 5. 完了条件

* 実装中は変更したモジュールのみの軽量テスト（`-v` / `--nocapture` なし）を実行して確認する。
* 仕上げの完了ゲートとして、**`reifu hook verify`**（または `.reifu.jsonc` の `hooks.verify_command`）を **1 回だけ** 実行して全パスさせること（個別のフォーマッタ・Linter・全体テストを完了条件へ重複記載しない）。
* 全ビルド・全静的解析・全単体/結合/セキュリティテストがパスし、`BLOCKED_REPORT.md` が生成されていないこと。
* 修復時は 3 段階エスカレーション（各 Level 最大 3 回、計上限 9 回）を守り、テスト改ざんを禁止する。
* 一時ファイルや不要な成果物を残さず、UTF-8（BOM なし）・LF で保存すること。

## 6. 完了時の出力

1. **変更ファイル一覧**: 作成・更新したファイルパスと責務の要約
2. **テスト・検証結果**: 実行したテストと `reifu hook verify` の結果（事実のみ）
3. **完了報告**: MVP 全機能（`docs/specs/001_initial_mvp.md`）の達成状況と手動確認が必要な実機項目（実マイク・実 GGUF モデル・実 OS ウィンドウペースト等）の案内
