# Phase 3: OS ネイティブ連携・HTTP 出力・パイプライン統合

## 1. 参照ドキュメント（実装前に必ず読み込むこと）

* `CORE.md`
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/001_initial_mvp.md`

## 2. 前フェーズからの引き継ぎ

* Phase 1〜2 により、`ju-core` の純粋ロジック一式と、`src-tauri/src/infra/` の `storage`, `glossary_watcher`, `audio_capture`, `whisper_engine` が完了している状態から開始する。

## 3. 今回の実装タスク

1. **OS ネイティブアダプタ（`src-tauri/src/infra/os_adapter.rs`）**:
   * `OsAdapter` トレイトを定義し、以下の操作を抽象化・実装する：
     * フォアグラウンドアプリ名（`active_app`）の取得：Windows では `windows` クレート（`GetForegroundWindow` + `GetWindowThreadProcessId` + `QueryFullProcessImageNameW`）、macOS では `objc2` / `NSWorkspace`。
     * アクセシビリティ権限判定：macOS では `AXIsProcessTrusted` でチェックし、不足時は明示エラーを返す。Windows では常に許可扱い。
     * クリップボード読み書き＆ペーストキー送出：`enigo` 等を用いてクリップボードへ最終テキストを設定し、`ju-core` が決定した `PasteShortcut`（`CtrlV` / `CtrlShiftV` / `CmdV`）を送出する。
     * 非破壊クリップボード遅延復元：`restore_clipboard == true` の場合、ペースト前のクリップボード内容を退避し、ペースト送出から `clipboard_restore_delay_ms`（既定 `150ms`）後に復元する。待機タイマー／スケジューラは差し替え可能にする。
     * スタートアップ登録（Windows `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` への登録・解除、他 OS はノーオペレーションまたは対応実装）。空白を含むパス対策として実行ファイルパスを二重引用符で囲んで（`"\"<exe_path>\""`）登録する。
   * `global-hotkey` を用いたホットキー登録および `Hold`（押下で開始・解放で終了）/ `Toggle`（押下で開始・再押下で終了）イベント変換アダプタを実装する。
2. **HTTP エンドポイント出力アダプタ（`src-tauri/src/infra/http_client.rs`）**:
   * `EndpointClient` トレイトを定義し、`reqwest`（`rustls-tls`）+ `tokio` で `EndpointPayload` を JSON POST する非同期クライアントを実装する。
   * リダイレクトによる SSRF 迂回を防止するため、`reqwest::redirect::Policy::none()` を設定する。
   * 送信直前にも `ju-core` の URL 検証を呼び出し、既定（`allow_external_endpoints == false`）ではループバック以外への送信を拒否する。
   * タイムアウト（例: 3 秒程度）を設定し、ペースト操作をブロックしない非同期バックグラウンド実行とする。
3. **パイプライン・オーケストレータ（`src-tauri/src/infra/orchestrator.rs`）**:
   * 状態マシン（`Idle` → `Recording` → `Transcribing` → `Outputting` → `Idle` / `Error`）と状態通知フック（UI バッジ更新用）を管理する。
   * ホットキー開始 → `active_app` 取得 & `AudioCapture` 録音開始 → 録音停止 → 解決済みモードが `disabled == true` の場合は推論・後処理・出力・履歴保存をすべてスキップして `Idle` へ戻す → `ju-core` 無音/短時間判定 & `AudioMetadata` 算出 → `WhisperEngine` 推論（モードの `initial_prompt` 適用、必要時翻訳パス）→ `ju-core` 後処理（フィラー除外・辞書置換・日英整形）→ `OutputDestination` に応じたペースト（+ 遅延クリップボード復元）および/または非同期 HTTP POST → `history.json` 最大 20 件保存の一連の流れを統合する。

## 4. テスト要件（実時間を待たないこと）

* クリップボード復元遅延・ホットキー経過時間計測・HTTP タイムアウトは偽時計・モックタイマー・ローカルテストサーバー（またはモック `EndpointClient`）を使い、実時間で長時間待機しないこと。
* **結合・セキュリティテスト（`src-tauri/tests/`）**:
  * **WSL 切替 & 遅延復元結合テスト**: モック `OsAdapter` を用い、`WindowsTerminal.exe` のときは `CtrlShiftV`、`msrdc.exe` のときは `CtrlV` が送出され、元のクリップボード内容が遅延復元されることを検証する。
  * **HTTP エンドポイントセキュリティ＆非同期テスト**: `allow_external_endpoints == false` で外部ホスト URL を設定した場合に拒否されること、許可設定または `127.0.0.1` 送信時に構造化 `EndpointPayload`（`text`, `translated_text`, `audio` メタデータ等）が送信されること、HTTP 送信失敗時もペーストとアプリ状態復帰を妨げないことを検証する。
  * **パイプライン統合シナリオテスト**: `Hold` / `Toggle` トリガー、無音/短時間録音でのスキップ、`BilingualJaEn` 出力、`disabled == true` モードでのスキップ、履歴 20 件保存をモック構成で検証する。

## 5. 完了条件

* 実装中は変更したモジュールのみの軽量テスト（`-v` / `--nocapture` なし）を実行して確認する。
* 仕上げの完了ゲートとして、**`reifu hook verify`**（または `.reifu.jsonc` の `hooks.verify_command`）を **1 回だけ** 実行して全パスさせること（個別のフォーマッタ・Linter・全体テストを完了条件へ重複記載しない）。
* `crates/ju-core/clippy.toml` を含む静的解析・ビルド・テストがすべてパスすること。
* 修復時は 3 段階エスカレーション（各 Level 最大 3 回、計上限 9 回）を守り、テスト改ざんを禁止する。未解決で上限に達した場合のみ `BLOCKED_REPORT.md` を出力して終了する。
* 一時ファイルや不要な成果物を残さず、UTF-8（BOM なし）・LF で保存すること。

## 6. 完了時の出力

1. **変更ファイル一覧**: 作成・更新したファイルパスと責務の要約
2. **テスト・検証結果**: 実行したテストと `reifu hook verify` の結果（事実のみ）
3. **次フェーズへの引き継ぎ事項**: `Orchestrator` の公開コマンド/イベント API、および Phase 4 の Tauri Presentation 層・UI から接続するメソッド一覧
