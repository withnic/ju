# Phase 10: 学習データのストック — Tauri コマンドと UI

## 1. 参照ドキュメント（実装前に必ず読み込むこと）

* `CORE.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/004_training_data_stock.md`
* Phase 9 で作った `src-tauri/src/infra/training_store.rs` と `Orchestrator` の学習データ用メソッド

## 2. 今回の実装タスク

Presentation は入力を検証して `Orchestrator` を呼び、結果を整形するだけにする。

1. **Tauri コマンド（`src-tauri/src/presentation/commands.rs`、`src-tauri/src/lib.rs` の `invoke_handler` に登録）**:
   * `AppController` に対応するメソッドを足し、Tauri コマンドはそれを呼ぶ（既存のコマンドと同じ形）。
   * `get_history_stock_status() -> Vec<HistoryStockStatus>`: 履歴の各 `id` について `{ id, stockable: bool, reason: Option<String>, stocked: bool, default_transcription: String }` を返す。`reason` は「短すぎます」「30 秒を超えています」「音声が残っていません」のいずれか。`default_transcription` は `source_text`、なければ `final_text`。
   * `stock_history_item(id, transcription)`、`list_training_stock()`、`update_training_stock(id, transcription)`、`delete_training_stock(id)`、`get_training_summary()`。
   * `pick_export_dir()`: 既存の `pick_*` と同じく `rfd` でフォルダを選ぶ（キャンセルなら `None`）。
   * `export_training_data(parent_dir, only_unexported) -> ExportResultView`（`dir` は表示用の文字列、件数、train / validation の件数、合計時間）。
   * コマンドで受け取った `id` は、Orchestrator に渡す前に `validate_utterance_id` で検査する。`parent_dir` は空でないことと `validate_path_lexical`（NUL・`..`）を通してから渡す（存在・ディレクトリ・シンボリックリンクの検査は Phase 9 の Infra）。
   * `get_diagnostics` に、ストックの件数・未書き出しの件数・合計時間と、Phase 9 の `last_training_error()`（あれば、`mask_sensitive_text` でマスクして）を足す。文言・音声・書き出し先のパスは含めない。ストックの読み込みに失敗したときは、件数の代わりに「読み込めません」とだけ出す。

2. **UI（`ui/index.html`, `ui/app.js`, `ui/styles.css`）**:
   * **履歴タブ**: 各履歴に「ストック」ボタンを足す。`get_history_stock_status` を使い、ストックできない履歴はボタンを無効にして理由を表示し、ストック済みなら「ストック済み」と表示する（押すと学習データタブへ切り替え、該当の行までスクロールする）。押すとその行に文言の編集欄（初期値は `default_transcription`）と「ストック」「キャンセル」を出し、確定で `stock_history_item` を呼ぶ。エラーは既存の `setFeedback` で表示する。
   * **学習データタブ（新規、`training`）**: 件数・未書き出しの件数・合計時間、自動ストックのチェック（`config.training.auto_stock`）、`eval_ratio` の入力（`0.01`〜`0.49`）、ストックの一覧（文言の編集・保存、削除の確認付きボタン、書き出し済みの印）、「書き出し…」ボタン（「まだ書き出していないものだけ」のチェック付き）と、書き出し結果（フォルダ・件数）の表示。設定の変更は既存の自動保存の流れに乗せる。
   * 履歴の更新を知らせるイベントは今はない（履歴タブはタブを開いたときと「更新」ボタンで読み直す）。新しいイベントは足さず、同じ契機（タブを開いたとき・「更新」ボタン）と、ストック・編集・削除・書き出しの操作のあとに、履歴タブのストック状態と学習データタブの一覧・件数を読み直す。
   * `TAB_NAMES` に `training` を足し、既存のタブの切り替え（トレイの `ju:open-tab` を含む）がそのまま動くようにする。
   * 動的テキストは `textContent` だけで描画し、`innerHTML` に生の文字列を入れない。既存の入力要素の ID は変えない。

3. **結合テストとチェックリストの更新（`src-tauri/tests/phase10_training_ui.rs`, `docs/specs/004_training_data_stock.md`）**:
   * `AppController` 経由で、次を確かめる（モックエンジン・偽の時計・一時ディレクトリ、実時間待機なし）:
     1. `get_history_stock_status` が、範囲内・短すぎ・長すぎ・音声なし・ストック済みを正しく返すこと
     2. `stock_history_item` → `list_training_stock` → `update_training_stock` → `delete_training_stock` が一通り動くこと、不正な `id` が拒否されること
     3. `export_training_data` が `ExportResultView` を返し、フォルダの中身ができること。`parent_dir` が空・`..` を含むときに拒否されること
     4. `get_diagnostics` にストックの件数と合計時間が含まれ、文言とパスが含まれないこと
   * テストがすべて通ったら、`docs/specs/004_training_data_stock.md` の自動で確かめられる受け入れ基準（Core・Infra / 結合）のチェックを更新する。手動確認の項目は未チェックのまま残す。

## 3. テスト要件（実時間を待たないこと）

* 実装中は変更したテストファイルだけを `-v` / `--nocapture` なしで回す。
* UI の動きは自動テストにせず、完了報告で手動確認の手順を案内する。

## 4. 完了条件

* 仕上げの完了ゲートとして、**`reifu hook verify`** を **1 回だけ** 実行して全パスさせること（個別のフォーマッタ・Linter・全体テストを完了条件へ重複記載しない）。
* 既存のコマンド・UI の動き（履歴のコピー、他のタブ）を壊さないこと。
* `BLOCKED_REPORT.md` が生成されていないこと。修復時は 3 段階エスカレーション（各 Level 最大 3 回、計上限 9 回）を守り、テスト改ざんを禁止する。
* 一時ファイルや不要な成果物を残さず、UTF-8（BOM なし）・LF で保存すること。

## 5. 完了時の出力

1. **変更ファイル一覧**: 作成・更新したファイルパスと責務の要約
2. **テスト・検証結果**: 実行したテストと `reifu hook verify` の結果（事実のみ）
3. **完了報告**: `docs/specs/004_training_data_stock.md` の達成状況と、手動確認の手順（履歴からのストック、文言の編集、書き出したフォルダを seimon の `dataset/` として使う手順）
