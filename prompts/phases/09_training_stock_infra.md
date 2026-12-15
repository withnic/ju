# Phase 9: 学習データ — Infra（ログ・ストック・書き出しの保存とパイプラインへの組み込み）

* **レビュー**: full（固定）
* **テスト**: small

## 1. 参照ドキュメント（関係する箇所だけ読む）

* `CORE.md`
* `docs/specs/004_training_data_stock.md`（§3.1〜§3.5・§3.7、§5 の T8〜T12）
* `docs/adr/002_utterance_log_separate_from_history.md`
* `docs/design/03_architecture.md`（§4 セキュリティ境界）
* 起点ファイル: Phase 8 の `crates/ju-core/src/features/training/`、`src-tauri/src/infra/storage.rs`（`atomic_write_bytes`・`resolve_managed_write_path`・`validate_existing_file_within_base`）、`src-tauri/src/infra/orchestrator.rs`（`stop_recording_and_process` の履歴の保存のあたり）

## 2. 今回の実装タスク

業務判断（長さ・文言・`id` の検証、期限切れ、split、CSV / manifest の中身）は Phase 8 の Core の関数を呼ぶだけにし、Infra には書かない。

1. **`TrainingStore`（`src-tauri/src/infra/training_store.rs`、`infra/mod.rs` に登録）**:
   * `TrainingStore::new(base_dir)`。保存先は `<base_dir>/utterance_log/{log.json, audio/}` と `<base_dir>/training_stock/{stock.json, audio/}`。ディレクトリは必要なときに作る。
   * 書き込みはすべて `storage.rs` の境界検査（`resolve_managed_write_path` / `atomic_write_bytes`）を通す。読み込み（`log.json`・`stock.json`・コピー元の WAV）は `validate_existing_file_within_base` を通す。ファイル名に使う `id` は使う前に `validate_utterance_id` で検査する。
   * 内部に 1 つの `Mutex<()>` を持ち、`log.json`・`stock.json` の「読む → 変える → 保存」と書き出しを丸ごとそのロックの中で行う。
   * 読めない・壊れた `log.json`・`stock.json` は上書きせずにエラーを返す。
   * メソッド:
     * `append_log(&self, entry: UtteranceLogEntry, samples: Option<&[f32]>, now_ms) -> JuResult<()>`: 先に `log.json` を読んで `parse_log_json` で検査する（壊れていればここでエラーにし、WAV も書かない）。`has_audio` なら WAV（`f32_to_pcm16` → `encode_wav_pcm16_mono`）を書き、`push_log_entry` → `prune_expired_log` → 保存 → 掃除。
     * `prune_log(&self, now_ms) -> JuResult<()>`: 期限切れを外して保存し、`utterance_log/audio/` の `*.wav` のうち `log_audio_ids` にないものを削除する（シンボリックリンクや `.wav` 以外には触れない）。
     * `load_log(&self, now_ms) -> JuResult<Vec<UtteranceLogEntry>>`（`prune_log` してから返す。ファイルがなければ空）
     * `clear_log(&self) -> JuResult<()>`（`log.json` を読まずに空の配列で置き換えてから `*.wav` を削除。壊れた `log.json` も消せる。`utterance_log/` がなければ何もしない。ストックには触れない）
     * `stock(&self, id, transcription, stocked_at) -> JuResult<StockedUtterance>`: 同じ `id` がストック済みなら文言の更新だけ（音声のコピーなし、ログになくてもよい）。未ストックならログから `id` を探し（なければ `ValidationError`）、`stock_from_log` で検証し、`has_audio` と WAV の存在を確かめ、WAV を `training_stock/audio/<id>.wav` へコピーしてから `upsert_stock` → 保存。コピーに失敗したら `stock.json` を変えない。
     * `load_stock`、`update_transcription(id, text)`（該当なしは `ValidationError`）、`delete(id)`（`stock.json` を保存してから WAV を削除）、`summary()`
     * `export(&self, parent_dir: &Path, only_unexported, dir_name, now_rfc3339, ju_version) -> JuResult<ExportResult>`: `parent_dir` は `validate_path_lexical` を通り、存在するディレクトリで、シンボリックリンクでないこと（`symlink_metadata` で確認し `canonicalize`）。対象が 0 件ならフォルダを作らずに `ValidationError`（「書き出すデータがありません」）。`dir_name` を `std::fs::create_dir` で作り（既にあればエラー）、`audio/` に WAV をコピーし、`metadata.csv`・`ju_manifest.jsonl` を書く（新しいフォルダを境界にした `atomic_write_bytes`）。全件成功したら `mark_exported` して `stock.json` を保存。途中で失敗したら `exported_at` は更新しない。`ExportResult { dir, count, train_count, validation_count, total_duration_ms }` を返す（`dir` は Windows の `\\?\` 接頭辞を外した表示用のパス）。

2. **パイプラインと Orchestrator（`src-tauri/src/infra/orchestrator.rs`、`src-tauri/src/lib.rs`）**:
   * `Orchestrator::new` の引数は変えず、`TrainingStore` は `storage.base_dir()` から内部で作る（既存の結合テストの組み立てを変えないため）。
   * 出力の後、`TranscriptionRecord` を組み立てた直後で `append_history` より前に（今の実装は `append_history` の失敗で `Err` を返して抜けるため）、`config.training.keep_log == true` なら、`UtteranceLogEntry`（`id` は `record.id` と同じ値、`recorded_at` は `now_iso()`、`recorded_at_ms` は `now_ms()`、`source_text` は翻訳前の後処理済み日本語、`has_audio` は `check_trainable_duration` の結果）を作って `append_log` を呼ぶ。失敗しても文字起こし・出力・履歴の保存は止めず、状態を `Error` にせず、`last_error` にも入れない。最後の失敗は `last_training_error: Mutex<Option<String>>` に持つ。
   * 起動時の処理を `Orchestrator::run_training_startup_maintenance()` にまとめる: `keep_log == true` なら `prune_log(now_ms)`、`false` なら `clear_log()`。失敗は `last_training_error` に入れるだけ。`lib.rs` のセットアップからはこれを 1 回呼ぶだけにする。
   * `update_config` で `keep_log` が `true` → `false` に変わったら、設定の保存と反映を済ませたあとに `clear_log` を呼ぶ。`clear_log` の失敗は `update_config` を失敗にせず `last_training_error` に入れる。
   * Phase 10 のコマンドから呼ぶメソッドを足す: `training_log()`、`clear_training_log()`、`stock_utterance(id, transcription)`、`training_stock()`、`update_training_transcription(id, text)`、`delete_training_stock(id)`、`training_summary()`、`last_training_error()`、`export_training_data(parent_dir, only_unexported)`。時刻は既存の `Clock` から作る（`stocked_at`・`exported_at` は `now_iso()`、フォルダ名は `export_dir_name(now_ms())`）。保存先は既存の `AppStorage` と同じベースディレクトリ。

## 3. このフェーズで書くテスト（`src-tauri/tests/phase9_training_log.rs`、一時ディレクトリ・モックエンジン・偽の時計）

* T8 `log_appends_only_when_enabled`（WAV のヘッダーが 16kHz・モノラル・16bit、`source_text` が入る、オフでは何も書かれない）、`out_of_range_logs_text_only`
* T9 `expired_entries_and_audio_are_pruned`（時計を 24 時間 + 1 ms 進めてからの追加・`load_log` で消える。ストック済みの WAV は残る）、`startup_prunes_or_clears_log`（`run_training_startup_maintenance` が、オンなら期限切れだけを消し、オフなら残っていたログと WAV を消す。`utterance_log/` がなくてもエラーにならない）
* T10 `stock_update_delete_and_rejections`（範囲外の長さ、音声のないログ、ログにない `id`、`../x`、空の文言は拒否されて何も書かれない。2 回目のストックはログの音声を消したあとでも文言の更新になる）
* T11 `export_writes_dataset_and_marks_exported`、`export_only_unexported_and_empty`、`export_rejects_bad_parent`（存在しない・ファイル・作れる環境ならシンボリックリンク・同名のフォルダあり）、`export_after_edit_includes_only_changed`
* T12 `clear_log_keeps_stock`（`clear_log` と `keep_log` のオフ。壊れた `log.json` も消去できる）、`corrupt_files_are_not_overwritten`（`log.json`・`stock.json` に `not json`。追加・ストック・更新・削除・書き出しで上書きされず、壊れた `log.json` への追加で WAV も書かれない）、`log_failure_does_not_stop_pipeline`（`utterance_log` という名前のファイルを先に置く。文字起こし・出力・履歴の保存は成功し、状態は `Error` にならず `last_error()` は空のまま、`last_training_error()` に残る）、`history_failure_still_logs`（`history.json` という名前のディレクトリを先に置くなどで履歴の保存を失敗させても、その発話がログに入っている）

## 4. テストの回し方

* 実装中は `cargo test -p ju --test phase9_training_log`（`-v` / `--nocapture` なし）だけを回す。時刻は偽の時計で進め、`sleep` しない。

## 5. 完了条件

* T8〜T12 が通ること。既存の結合テスト（Phase 2〜7）を壊さないこと。依存の向き（Infra → Core）を守ること。
* 仕上げに **`reifu hook verify`** を **1 回だけ** 実行して全パスさせること。
* `BLOCKED_REPORT.md` が生成されていないこと。修復時は 3 段階エスカレーションを守り、テスト改ざんを禁止する。
* UTF-8（BOM なし）・LF で保存し、一時ファイルを残さないこと。

## 6. 完了時の出力

1. 変更ファイル一覧と責務の要約
2. 実行したテストと `reifu hook verify` の結果（事実のみ）
3. `docs/specs/004_training_data_stock.md` の「Infra / 結合」の受け入れ基準のうち満たしたもの
