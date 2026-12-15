# Phase 8: 学習データ — Core（ログ・ストックのデータ構造、検証、WAV、書き出し内容の組み立て）

* **レビュー**: light
* **テスト**: small

## 1. 参照ドキュメント（関係する箇所だけ読む）

* `CORE.md`
* `docs/specs/004_training_data_stock.md`（§3.1〜§3.5、§5 の T1〜T7）
* `docs/design/02_data_modeling.md`（発話ログ・学習データのストックの行と `TrainingConfig`・`UtteranceLogEntry`・`StockedUtterance`）
* `docs/design/04_architecture_rules.md`（Core の禁止事項）
* 起点ファイル: `crates/ju-core/src/features/config/{model.rs, service.rs}`、`crates/ju-core/src/features/mod.rs`

## 2. 今回の実装タスク

`crates/ju-core` だけを変更する。Core には I/O・ファイルパス操作・時刻の取得を書かない（`clippy.toml` の禁止 API に従う）。時刻は引数で受け取る。

1. **設定の拡張（`features/config/`）**: `TrainingConfig { keep_log: bool }`（`#[serde(default)]`、既定 `false`）を足し、`AppConfig` に `#[serde(default)] pub training: TrainingConfig` を足す。`AppConfig` を構造体リテラルで組み立てている箇所が `src-tauri` にあればコンパイルが通るように `training: TrainingConfig::default()` を足す（それ以外の `src-tauri` の変更はしない）。

2. **学習データの feature を新設（`features/training/{mod.rs, model.rs, service.rs}`、`features/mod.rs` に登録）**:
   * `model.rs`: `UtteranceLogEntry { id, recorded_at, recorded_at_ms: u64, duration_ms: u64, raw_text, source_text, has_audio: bool }`、`StockedUtterance { id, recorded_at, stocked_at, transcription, raw_text, duration_ms: u64, exported_at: Option<String> }`、`DatasetSplit { Train, Validation }`（`as_str()`）、`TrainabilityIssue { TooShort, TooLong }`、`ExportRow { id, transcription, split, recorded_at, duration_ms, raw_text }`、`StockSummary { count, total_duration_ms, unexported_count }`。
   * `service.rs`（すべて純粋関数）:
     * 定数: `MIN_TRAINABLE_MS = 200`、`MAX_TRAINABLE_MS = 30_000`、`LOG_RETENTION_MS = 86_400_000`、`EXPORT_EVAL_RATIO = 0.1`、文言の最大 500 文字、`id` の最大 64 文字。
     * `check_trainable_duration(duration_ms) -> Result<(), TrainabilityIssue>`
     * `normalize_transcription(text) -> JuResult<String>`（CR・LF・タブを半角スペースへ、トリム、1〜500 文字、制御文字なし）
     * `validate_utterance_id(id) -> JuResult<()>`（`^[A-Za-z0-9_-]{1,64}$` を文字の検査で。正規表現クレートは足さない）
     * `f32_to_pcm16(samples) -> Vec<i16>`（`[-1.0, 1.0]` に丸める、NaN は 0）と `encode_wav_pcm16_mono(samples, sample_rate) -> Vec<u8>`（RIFF/WAVE、`fmt ` 16 バイト、PCM=1、1ch、16bit、リトルエンディアン）
     * `prune_expired_log(entries: &mut Vec<UtteranceLogEntry>, now_ms) -> Vec<String>`（`now_ms - recorded_at_ms > LOG_RETENTION_MS` を外し、外した `id` を返す。`recorded_at_ms > now_ms` は残す）と `log_audio_ids(entries) -> Vec<String>`（`has_audio` な `id`）
     * `push_log_entry(entries, entry)`（先頭に足す。同じ `id` があれば置き換える）
     * `parse_log_json` / `serialize_log_json`、`parse_stock_json` / `serialize_stock_json`（読み込みで `id` の形式と重複を検査して `ValidationError`）
     * `stock_from_log(entry, transcription, stocked_at) -> JuResult<StockedUtterance>`（`id`・長さ・文言を検証）
     * `upsert_stock`・`set_stock_transcription`（文言が変わったときだけ `exported_at = None`。該当なしは `false`）・`remove_stock`・`mark_exported`・`summarize_stock`
     * `fnv1a64(bytes) -> u64` と `assign_split(id) -> DatasetSplit`（`id` の UTF-8 バイト列のハッシュ `h` を `(h >> 11) as f64 / (1u64 << 53) as f64` で `[0, 1)` に写し、`EXPORT_EVAL_RATIO` 未満なら `Validation`。`DefaultHasher` は使わない）
     * `select_for_export(stock, only_unexported) -> Vec<ExportRow>`（`recorded_at` の古い順、同じなら `id` の順）
     * `utc_compact_timestamp(now_ms) -> String`（UTC の `YYYYMMDD-HHMMSS`。外部クレートを足さず日数から暦を計算。Phase 11 の辞書のバックアップ名でも使い、そのとき `shared/` へ移すので、学習データ固有の処理を混ぜない）と `export_dir_name(now_ms) -> String`（`ju-dataset-<utc_compact_timestamp>Z`）
     * 録音のサンプルレートは既存の `features::audio::service::TARGET_SAMPLE_RATE_HZ`（16 kHz）を使い、同じ値の定数を新しく作らない。
     * `build_metadata_csv(rows) -> String`（ヘッダー `file_name,transcription,split`、`audio/<id>.wav`、LF、RFC 4180 のクオート）と `build_manifest_jsonl(rows, ju_version) -> JuResult<String>`（`source: "ju"` を含む 1 行 1 JSON、行末 LF）

## 3. このフェーズで書くテスト（`service.rs` の `#[cfg(test)]`、`config/service.rs`）

* T1 `training_config_defaults_and_legacy_json`（`training` のない `config.json` が既定値で読める）
* T2 `trainable_duration_bounds`（199 / 200 / 30000 / 30001）、`normalize_transcription_*`（改行・タブ、前後の空白、空・空白のみ、500 / 501 文字、NUL）、`validate_utterance_id_*`（正常、空、65 文字、`..`、`/`、`\`、空白、日本語）
* T3 `pcm16_clamps`（`1.5`・`-1.5`・`1.0`・`-1.0`・`0.0`・NaN）、`wav_header_fields`（`RIFF`/`WAVE`/`fmt `/`data` の位置、サンプルレート、ブロックアライン、データ長、全体長）
* T4 `prune_expired_log_entries`（ちょうど 24 時間は残す、+1 ms で外す、未来の時刻は残す、外した `id` が返る）
* T5 `assign_split_is_stable` / `assign_split_ratio`（`rec-0`〜`rec-9999` で validation が 0.07〜0.13）
* T6 `metadata_csv_*`（ヘッダー、普通の文言、`,`・`"`・改行）、`manifest_jsonl_*`（各行が JSON として読め項目がそろう）、`export_dir_name_*`（`0` → `ju-dataset-19700101-000000Z`、2024-02-29 を含む時刻、ミリ秒の切り捨て、年末 23:59:59.999 → 翌年にならない）
* T7 `stock_*`（新規は先頭、既存は文言だけ更新、`exported_at` の戻し・維持、該当なし、削除、`mark_exported`、`select_for_export` の `only_unexported` と並び、`summarize_stock`）、`parse_log_json_*` / `parse_stock_json_*`（正常、`../x`、重複、壊れた JSON、往復）

## 4. テストの回し方

* 実装中は `cargo test -p ju-core`（`-v` / `--nocapture` なし）だけを回す。

## 5. 完了条件

* T1〜T7 が通ること。
* 仕上げに **`reifu hook verify`** を **1 回だけ** 実行して全パスさせること。
* Core の依存ルール（`clippy.toml` の禁止 API、Presentation・Infra を import しない）を守り、検査を緩めないこと。既存のテストを壊さないこと。
* `BLOCKED_REPORT.md` が生成されていないこと。修復時は 3 段階エスカレーションを守り、テスト改ざんを禁止する。
* UTF-8（BOM なし）・LF で保存し、一時ファイルを残さないこと。

## 6. 完了時の出力

1. 変更ファイル一覧と責務の要約
2. 実行したテストと `reifu hook verify` の結果（事実のみ）
3. `docs/specs/004_training_data_stock.md` の「Core」の受け入れ基準のうち満たしたもの
