# Phase 13: 学習データタブの音声の再生

* **レビュー**: full
* **テスト**: small

## 1. 参照ドキュメント（関係する箇所だけ読む）

* `CORE.md`
* `docs/specs/006_training_audio_playback.md`（全体、§5 の T1〜T5）
* 起点ファイル: `src-tauri/src/infra/training_store.rs`（`read_wav`）、`src-tauri/src/infra/orchestrator.rs`（学習データ用メソッド）、`src-tauri/src/presentation/commands.rs`（`get_training_log`・`LogItemView`）、`src-tauri/src/lib.rs`（`invoke_handler`）、`src-tauri/tauri.conf.json`（CSP）、`ui/app.js`（`renderTrainingLog`・`renderTrainingStock`・`switchTab`）、`ui/styles.css`、`docs/design/03_architecture.md` §4（CSP の 1 行だけ）

## 2. 今回の実装タスク

1. **Infra**: spec §3.1 のとおり `AudioSource` と `TrainingStore::read_audio` を足す（上限の 2 MiB は名前の付いた定数にし、読み込む前にメタデータの長さで確かめる。`read_wav` を使うエクスポートの動きは変えない）。`Orchestrator` に `training_audio(source, id)` を足す。
2. **Presentation**: `AppController::get_training_audio(source: &str, id: &str) -> JuResult<Vec<u8>>`（`source` と `id` の検査）と、それを呼んで `Result<tauri::ipc::Response, String>` で返す Tauri コマンドを足して登録する。`LogItemView` に `has_audio` を足す（既存の結合テストの `LogItemView` の構造体リテラルがあればコンパイルが通るよう直してよい）。
3. **CSP**: `media-src 'self' blob:` を足す。ほかの指定は変えない。`docs/design/03_architecture.md` §4 の CSP の記述に同じことを足す。
4. **UI**: spec §3.3 のとおり、ログとストックの各行に「再生」「停止」を足す。`Audio` は 1 つだけ持ち、URL は必ず解放する。古い応答は捨て、タブ切り替えと一覧の描き直しで止める。既存の入力要素の ID は変えない。

## 3. このフェーズで書くテスト（`src-tauri/tests/phase13_training_audio.rs`、一時ディレクトリ・モックエンジン・偽の時計。子プロセス・ネットワーク・実時間は使わない）

* T1 `read_audio_log_and_stock` / `read_audio_rejections`
* T2 `get_training_audio_command`
* T3 `training_log_reports_has_audio`
* T4 `csp_allows_blob_media_only`
* T5 は手動確認。完了報告に手順を書く。

## 4. テストの回し方

* 実装中は `cargo test -p ju --test phase13_training_audio`（`-v` / `--nocapture` なし）だけを回す。UI の動きは自動テストにしない。

## 5. 完了条件

* T1〜T4 が通ること。テストがすべて通ったら、`docs/specs/006_training_audio_playback.md` の自動で確かめられる受け入れ基準のチェックを更新する（手動確認の項目は未チェックのまま）。
* 既存のコマンド・UI の動き（学習データタブの既存の操作、エクスポート、ほかのタブ）を壊さないこと。
* これはフェーズ計画の最後のフェーズなので、仕上げに **`reifu hook verify`** を **1 回だけ** 実行して全体を全パスさせること。
* `BLOCKED_REPORT.md` が生成されていないこと。修復時は 3 段階エスカレーションを守り、テスト改ざんを禁止する。
* UTF-8（BOM なし）・LF で保存し、一時ファイルを残さないこと。

## 6. 完了時の出力

1. 変更ファイル一覧と責務の要約
2. 実行したテストと `reifu hook verify` の結果（事実のみ）
3. 手動確認の手順（T5）: 学習データタブを開く → ログの行の「再生」で音声が鳴る → 「停止」で止まる → 再生中に別の行の「再生」を押すと前の再生が止まる → 再生中に別のタブへ切り替える・一覧を読み直すと止まる → ストックの行でも同じ → 音声のない行の「再生」が無効になっている
