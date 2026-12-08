# Phase 9: 学習データのストック — Infra（音声の保存・ストック・書き出し・パイプラインへの組み込み）

## 1. 参照ドキュメント（実装前に必ず読み込むこと）

* `CORE.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/004_training_data_stock.md`
* Phase 8 で作った `crates/ju-core/src/features/training/`

## 2. 今回の実装タスク

業務判断（長さ・文言・`id` の検証、split、CSV / manifest の中身）は Phase 8 の Core の関数を呼ぶだけにし、Infra には書かない。

1. **`TrainingStore`（`src-tauri/src/infra/training_store.rs`、`infra/mod.rs` に登録）**:
   * `TrainingStore::new(base_dir)`。保存先は `<base_dir>/history_audio/` と `<base_dir>/training_stock/`（`audio/` と `stock.json`）。ディレクトリは必要なときに作る。
   * 書き込みはすべて既存の `storage.rs` の境界検査（`resolve_managed_write_path` / `atomic_write_bytes`）を通す。読み込み（`stock.json`・コピー元の WAV）は `validate_existing_file_within_base` を通す（シンボリックリンクを拒否）。ファイル名に使う `id` は、使う前に必ず `validate_utterance_id` で検査する。
   * `stock.json` の読み書きは Core の `parse_stock_json` / `serialize_stock_json` を使う。読めない・壊れた `stock.json` は上書きせずにエラーを返す。
   * `TrainingStore` は内部に `Mutex<()>` を持ち、`stock`・`update_transcription`・`delete`・`export` の「`stock.json` を読む → 変える → 保存」を丸ごとそのロックの中で行う（自動ストックのパイプラインのスレッドと Tauri コマンドのスレッドが同時に呼んでも、更新が失われないようにする）。
   * メソッド:
     * `save_history_audio(&self, id: &str, samples: &[f32]) -> JuResult<()>`（`f32_to_pcm16` → `encode_wav_pcm16_mono` → アトミック保存）
     * `prune_history_audio(&self, keep_ids: &[String]) -> JuResult<()>`（`history_audio/` の `*.wav` のうち、`keep_ids` にないものを削除。シンボリックリンクや `.wav` 以外には触れない）
     * `has_history_audio(&self, id: &str) -> bool`
     * `load_stock(&self) -> JuResult<Vec<StockedUtterance>>`（ファイルがなければ空）
     * `stock(&self, record: &TranscriptionRecord, transcription: &str, stocked_at: &str) -> JuResult<StockedUtterance>`: `id`・長さ・文言を検査する。同じ `id` がストック済みなら文言の更新だけをして返す（音声のコピーはせず、履歴の音声がなくてもよい）。未ストックなら音声ファイルの有無を検査し、`history_audio/<id>.wav` を読んで `training_stock/audio/<id>.wav` へ `atomic_write_bytes` で書いてから `upsert_stock` → `stock.json` を保存。コピーに失敗したら `stock.json` を変えない。
     * `update_transcription(&self, id: &str, transcription: &str) -> JuResult<()>`（`normalize_transcription` → `set_stock_transcription`。該当がなければ `ValidationError`）
     * `delete(&self, id: &str) -> JuResult<bool>`（`stock.json` から外して保存してから WAV を削除）
     * `summary(&self) -> JuResult<StockSummary>`
     * `export(&self, parent_dir: &Path, only_unexported: bool, eval_ratio: f32, dir_name: &str, now_rfc3339: &str, ju_version: &str) -> JuResult<ExportResult>`:
       * `parent_dir` は `validate_path_lexical` を通り（NUL・`..` の拒否）、存在するディレクトリで、シンボリックリンクでないこと（`symlink_metadata` で確認し、`canonicalize`）。
       * 対象が 0 件ならフォルダを作らずに `ValidationError`（「書き出すデータがありません」）。
       * `dir_name`（Orchestrator が Core の `export_dir_name(clock.now_ms())` で作る。例: `ju-dataset-20261209-031500Z`）を `std::fs::create_dir` で作る（既にあればエラー）。その中に `audio/` を作り、ストックの WAV を読んで（`validate_existing_file_within_base`）コピーし、`metadata.csv` と `ju_manifest.jsonl` を書く（Core の `build_metadata_csv` / `build_manifest_jsonl`）。新しいフォルダの中への書き込みは、そのフォルダを境界にした `atomic_write_bytes` で行う。
       * 全件成功したら、対象の `exported_at` を `now_rfc3339` にして（Core の `mark_exported`）`stock.json` を保存する。途中で失敗したら `exported_at` は更新しない。
       * `ExportResult { dir: PathBuf, count, train_count, validation_count, total_duration_ms }` を返す。

2. **パイプラインへの組み込み（`src-tauri/src/infra/orchestrator.rs`）**:
   * 履歴に保存する `TranscriptionRecord` の `source_text` に、翻訳前の後処理済み日本語（`source_text` 変数）を入れる。
   * `append_history` の成功後に、`training_store.save_history_audio(record.id, &recorded.samples)` を呼び、続けて今の履歴の `id` 一覧（`append_history` の戻り値）で `prune_history_audio` を呼ぶ。失敗しても文字起こし・出力・履歴の保存は止めず、状態を `Error` にせず、既存の `last_error`（バッジに出るもの）にも入れない。最後の失敗内容は学習データ専用の欄（例: `last_training_error: Mutex<Option<String>>`）に保持し、診断情報（Phase 10）で見えるようにする。
   * `config.training.auto_stock == true` で、長さが学習に使える範囲なら、`source_text` を文言として自動でストックする（失敗の扱いは上と同じ）。
   * `Orchestrator` に、Phase 10 のコマンドから呼ぶメソッドを足す: `stock_history_record(id, transcription)`（履歴から `id` の記録を探す。なければ `ValidationError`）、`training_stock()`、`update_training_transcription(id, text)`、`delete_training_stock(id)`、`training_summary()`、`has_history_audio(id)`、`last_training_error()`、`export_training_data(parent_dir, only_unexported)`。時刻は既存の `Clock` から作り（`stocked_at`・`exported_at` は `now_iso()`、フォルダ名は `export_dir_name(now_ms())`）、実時間に依存しない。
   * 学習データの保存先は、既存の `AppStorage` と同じベースディレクトリにする。

3. **結合テスト（`src-tauri/tests/phase9_training_stock.rs`、一時ディレクトリ・モックエンジン・偽の時計を使う）**:
   1. 録音 → 処理で `history_audio/<id>.wav` ができ、WAV のヘッダーが 16kHz・モノラル・16bit であること、`source_text` が履歴に入ること
   2. 21 件目の処理で、押し出された履歴の WAV が削除されること
   3. ストックすると `training_stock/audio/<id>.wav` と `stock.json` ができ、その履歴が押し出されてもストックの WAV が残ること
   4. 長さが範囲外の発話、音声のない履歴、不正な `id`（`../x` など）、空の文言のストックが拒否され、何も書かれないこと
   5. `auto_stock == true` で、範囲内の発話だけが自動でストックされること
   6. 書き出し: 新しいフォルダに `metadata.csv`・`audio/*.wav`・`ju_manifest.jsonl` が仕様どおりにでき、`exported_at` が更新されること。もう一度 `only_unexported` で書き出すと対象 0 件でエラーになり、フォルダが作られないこと
   7. 書き出し先の親が存在しない・ファイル・（作れる環境なら）シンボリックリンクのとき、および同名のフォルダが既にあるときに拒否されること
   8. 音声の保存先に書けない状態（例: `history_audio` という名前のファイルを先に置く）でも、文字起こし・出力・履歴の保存が成功し、`last_training_error()` に失敗が残ること
   9. 書き出し後に文言を変えると、もう一度 `only_unexported` で書き出したときにその発話だけが入ること。同じ `id` を 2 回ストックすると、履歴の音声を消したあとでも文言の更新になること
   10. 壊れた `stock.json`（例: `not json`）を置いた状態でストックするとエラーになり、`stock.json` の中身が変わらないこと

## 3. テスト要件（実時間を待たないこと）

* 実装中は変更したテストファイルだけ（例: `cargo test -p ju --test phase9_training_stock`）を `-v` / `--nocapture` なしで回す。
* 時刻は偽の時計で進め、`sleep` しない。

## 4. 完了条件

* 仕上げの完了ゲートとして、**`reifu hook verify`** を **1 回だけ** 実行して全パスさせること（個別のフォーマッタ・Linter・全体テストを完了条件へ重複記載しない）。
* 既存の結合テスト（Phase 2〜7）を壊さないこと。依存の向き（Infra → Core）を守ること。
* `BLOCKED_REPORT.md` が生成されていないこと。修復時は 3 段階エスカレーション（各 Level 最大 3 回、計上限 9 回）を守り、テスト改ざんを禁止する。
* 一時ファイルや不要な成果物を残さず、UTF-8（BOM なし）・LF で保存すること。

## 5. 完了時の出力

1. **変更ファイル一覧**: 作成・更新したファイルパスと責務の要約
2. **テスト・検証結果**: 実行したテストと `reifu hook verify` の結果（事実のみ）
3. **完了報告**: `docs/specs/004_training_data_stock.md` の「Infra / 結合」の受け入れ基準のうち、満たしたもの
