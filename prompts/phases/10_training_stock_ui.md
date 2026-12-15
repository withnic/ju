# Phase 10: 学習データ — Tauri コマンドと学習データタブ

* **レビュー**: full
* **テスト**: small

## 1. 参照ドキュメント（関係する箇所だけ読む）

* `CORE.md`
* `docs/specs/004_training_data_stock.md`（§3.6・§3.7、§5 の T13・T14）
* 起点ファイル: Phase 9 の `src-tauri/src/infra/training_store.rs` と `Orchestrator` の学習データ用メソッド、`src-tauri/src/presentation/commands.rs`、`src-tauri/src/lib.rs`（`invoke_handler`）、`ui/index.html`・`ui/app.js`・`ui/styles.css`

## 2. 今回の実装タスク

Presentation は入力を検証して `Orchestrator` を呼び、結果を整形するだけにする。

1. **Tauri コマンド**（`AppController` に対応するメソッドを足し、既存のコマンドと同じ形で登録する）:
   * `get_training_log() -> Vec<LogItemView>`: 各要素は `{ id, recorded_at, duration_ms, source_text, stockable: bool, reason: Option<String>, stocked: bool }`。`reason` は「短すぎます」「30 秒を超えています」「音声がありません」のいずれか。
   * `clear_training_log()`、`stock_utterance(id, transcription)`、`list_training_stock()`、`update_training_stock(id, transcription)`、`delete_training_stock(id)`、`get_training_summary()`（ログの件数も含める）
   * `pick_export_dir()`（既存の `pick_*` と同じく `rfd`。キャンセルなら `None`）と `export_training_data(parent_dir, only_unexported) -> ExportResultView`
   * 受け取った `id` は `validate_utterance_id` で、`parent_dir` は空でないことと `validate_path_lexical` で検査してから渡す。
   * `get_diagnostics` に、ログの件数・ストックの件数・未書き出しの件数・合計時間と、`last_training_error()`（`mask_sensitive_text` でマスク）を足す。文言・音声・書き出し先のパスは含めない。読み込みに失敗したときは件数の代わりに「読み込めません」とだけ出す。

2. **UI**（`TAB_NAMES` に `training` を足し、タブ名は「学習データ」）:
   * spec 004 §3.6 のとおり、ログの設定（`keep_log` のチェック。オフにするときは確認）・「ログを今すぐ消去」（確認付き）・直近 24 時間の発話の一覧（文言の編集欄と「ストック」、無効のときは理由、ストック済みの表示）・ストックの一覧（件数・未書き出し・合計時間、文言の編集と保存、削除の確認、書き出し済みの印）・「書き出し…」（「まだ書き出していないものだけ」のチェック）と結果の表示。
   * `keep_log` は既存の設定の自動保存の流れに乗せる。
   * タブを開いたとき・「更新」ボタン・各操作の後に読み直す（新しいイベントは足さない）。トレイの `ju:open-tab` を含む既存のタブの切り替えをそのまま動かす。
   * 動的テキストは `textContent` だけで描画する。既存の入力要素の ID は変えない。エラーは既存の `setFeedback` で出す。

## 3. このフェーズで書くテスト（`src-tauri/tests/phase10_training_ui.rs`、`AppController` 経由、モックエンジン・偽の時計・一時ディレクトリ）

* T13 `training_commands_roundtrip`（ログ → ストック → 一覧 → 更新 → 削除 → 書き出しが一通り動く。`get_training_log` の `stockable`・`reason`・`stocked`。不正な `id`、空・`..` を含む `parent_dir` の拒否）、`diagnostics_exclude_text_and_paths`
* T14 は手動確認。完了報告に手順を書く。

## 4. テストの回し方

* 実装中は `cargo test -p ju --test phase10_training_ui` だけを回す。UI の動きは自動テストにしない。

## 5. 完了条件

* T13 が通ること。テストがすべて通ったら、`docs/specs/004_training_data_stock.md` の Core・Infra / 結合の受け入れ基準のチェックを更新する（手動確認の項目は未チェックのまま）。
* 既存のコマンド・UI の動き（履歴のコピー、他のタブ）を壊さないこと。
* 仕上げに **`reifu hook verify`** を **1 回だけ** 実行して全パスさせること。
* `BLOCKED_REPORT.md` が生成されていないこと。修復時は 3 段階エスカレーションを守り、テスト改ざんを禁止する。
* UTF-8（BOM なし）・LF で保存し、一時ファイルを残さないこと。

## 6. 完了時の出力

1. 変更ファイル一覧と責務の要約
2. 実行したテストと `reifu hook verify` の結果（事実のみ）
3. 手動確認の手順（T14）: `keep_log` をオンにして数回話す → 学習データタブで文言を直してストック → ストックの編集・削除 → 書き出し → 書き出したフォルダを seimon の「ju から取り込む」で取り込む（seimon の `002_ju_import` の完成後）
