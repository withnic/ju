# Phase 8: 学習データのストック — Core（データ構造・検証・WAV・書き出し内容の組み立て）

## 1. 参照ドキュメント（実装前に必ず読み込むこと）

* `CORE.md`
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/004_training_data_stock.md`

## 2. 今回の実装タスク

このフェーズでは `crates/ju-core` だけを変更する（Infra・Presentation・UI は次のフェーズ）。Core には I/O・ファイルパス操作・時刻の取得を書かない（`clippy.toml` の禁止 API に従う）。

1. **履歴と設定の拡張（`crates/ju-core/src/features/config/model.rs`, `crates/ju-core/src/features/config/service.rs`）**:
   * `TranscriptionRecord` に `#[serde(default)] pub source_text: Option<String>` を足す。既存の `history.json`（項目なし）が `None` で読めることを単体テストで確かめる。既存のテスト・呼び出し元で `TranscriptionRecord` を組み立てている箇所はコンパイルが通るように `source_text: None` を足す（値の設定は Phase 9）。
   * `TrainingConfig { auto_stock: bool, eval_ratio: f32 }`（`#[serde(default)]`、既定 `auto_stock: false`・`eval_ratio: 0.1`）を足し、`AppConfig` に `#[serde(default)] pub training: TrainingConfig` を足す。
   * 設定の検証に `eval_ratio` を加える（有限数かつ `0.0 < eval_ratio < 0.5`。外れたら `JuError::ValidationError`）。項目のない既存の `config.json` が既定値で読めることと、`0.0`・`0.5`・`-0.1`・`NaN` が拒否されることを単体テストで確かめる。

2. **学習データの feature を新設（`crates/ju-core/src/features/training/{mod.rs, model.rs, service.rs}`、`features/mod.rs` に登録）**:
   * `model.rs`:
     * `StockedUtterance { id, recorded_at, stocked_at, transcription, raw_text, duration_ms: u64, exported_at: Option<String> }`（`Serialize` / `Deserialize`）
     * `DatasetSplit { Train, Validation }`（`as_str()` で `"train"` / `"validation"`）
     * `TrainabilityIssue { TooShort, TooLong }`
     * `ExportRow { id, transcription, split: DatasetSplit, recorded_at, duration_ms, raw_text }`
     * `StockSummary { count: usize, total_duration_ms: u64, unexported_count: usize }`
   * `service.rs`（すべて純粋関数）:
     * `MIN_TRAINABLE_MS = 200`, `MAX_TRAINABLE_MS = 30_000`, `TRAINING_SAMPLE_RATE = 16_000`
     * `check_trainable_duration(duration_ms: u64) -> Result<(), TrainabilityIssue>`
     * `normalize_transcription(text: &str) -> JuResult<String>`: CR・LF・タブを半角スペースへ、前後の空白を除く。1〜500 文字（`chars().count()`）で、制御文字を含まないこと。
     * `validate_utterance_id(id: &str) -> JuResult<()>`: `^[A-Za-z0-9_-]{1,64}$`（正規表現クレートは足さず、文字の検査で書く）。
     * `f32_to_pcm16(samples: &[f32]) -> Vec<i16>`: `[-1.0, 1.0]` に丸めてから `i16` へ。NaN は 0。
     * `encode_wav_pcm16_mono(samples: &[i16], sample_rate: u32) -> Vec<u8>`: RIFF/WAVE、`fmt ` チャンク 16 バイト（PCM=1、チャンネル 1、16bit）、`data` チャンク。リトルエンディアン。
     * `fnv1a64(bytes: &[u8]) -> u64` と `assign_split(id: &str, eval_ratio: f32) -> DatasetSplit`（ハッシュを `[0, 1)` に写して `eval_ratio` 未満なら `Validation`）。`std::collections::hash_map::DefaultHasher` は使わない。
     * `upsert_stock(stock: &mut Vec<StockedUtterance>, item: StockedUtterance)`: 同じ `id` があれば `transcription` を更新し（`stocked_at`・`exported_at` は維持）、なければ先頭に足す。
     * `remove_stock(stock: &mut Vec<StockedUtterance>, id: &str) -> bool`
     * `select_for_export(stock: &[StockedUtterance], only_unexported: bool, eval_ratio: f32) -> Vec<ExportRow>`（古い順に並べる）
     * `summarize_stock(stock: &[StockedUtterance]) -> StockSummary`
     * `build_metadata_csv(rows: &[ExportRow]) -> String`: ヘッダー `file_name,transcription,split`、`file_name` は `audio/<id>.wav`、改行は LF。`,`・`"`・CR・LF を含む値は `"` で囲み、`"` を `""` にする。
     * `build_manifest_jsonl(rows: &[ExportRow], ju_version: &str) -> JuResult<String>`: 1 行 1 発話の JSON（`id`・`file_name`・`transcription`・`split`・`recorded_at`・`duration_ms`・`raw_text`・`source: "ju"`・`ju_version`）。各行の末尾は LF。
   * 単体テスト（`service.rs` の `#[cfg(test)]`）:
     * 長さの境界（199 / 200 / 30000 / 30001 ms）
     * 文言（改行・タブの置換、前後の空白、空・空白のみ、500 / 501 文字、NUL などの制御文字）
     * `id`（正常、空、65 文字、`..`、`/`、`\`、空白、日本語）
     * `f32_to_pcm16`（`1.5`・`-1.5`・`0.0`・`NaN`・`1.0`・`-1.0`）
     * WAV（`RIFF` / `WAVE` / `fmt ` / `data` の位置と、サンプルレート・ブロックアライン・データ長・全体長）
     * `assign_split`（同じ `id` で同じ結果、`rec-0`〜`rec-9999` で `eval_ratio = 0.1` の割合が 0.07〜0.13 に収まる）
     * `upsert_stock`（新規は先頭、既存は文言だけ更新）、`remove_stock`、`select_for_export`（`only_unexported`、古い順）、`summarize_stock`
     * `build_metadata_csv`（ヘッダー、普通の文言、`,`・`"`・改行を含む文言）、`build_manifest_jsonl`（各行が JSON として読め、項目がそろっていること）

## 3. テスト要件（実時間を待たないこと）

* 実装中は `cargo test -p ju-core` など変更したクレートだけの軽量テスト（`-v` / `--nocapture` なし）で確認する。
* 時刻は引数で受け取り、テストでは固定の文字列を渡す。

## 4. 完了条件

* 仕上げの完了ゲートとして、**`reifu hook verify`** を **1 回だけ** 実行して全パスさせること（個別のフォーマッタ・Linter・全体テストを完了条件へ重複記載しない）。
* Core の依存ルール（`clippy.toml` の禁止 API、Presentation・Infra を import しない）を守り、検査を緩めないこと。
* `BLOCKED_REPORT.md` が生成されていないこと。修復時は 3 段階エスカレーション（各 Level 最大 3 回、計上限 9 回）を守り、テスト改ざんを禁止する。
* 一時ファイルや不要な成果物を残さず、UTF-8（BOM なし）・LF で保存すること。

## 5. 完了時の出力

1. **変更ファイル一覧**: 作成・更新したファイルパスと責務の要約
2. **テスト・検証結果**: 実行したテストと `reifu hook verify` の結果（事実のみ）
3. **完了報告**: `docs/specs/004_training_data_stock.md` の「Core」の受け入れ基準のうち、満たしたもの
