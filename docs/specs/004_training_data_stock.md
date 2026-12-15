# 004_training_data_stock — 直近 24 時間の発話ログと学習データの書き出し仕様書

参照正本:
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`（学習データの節）
* `docs/design/03_architecture.md`（ディレクトリ構成・セキュリティ境界）
* `docs/design/04_architecture_rules.md`
* `docs/adr/002_utterance_log_separate_from_history.md`
* seimon 側の取り込み: seimon リポジトリの `docs/specs/002_ju_import.md`

## 1. 背景・目的

ju で日々音声入力した発話は、その人の声・話し方・よく使う語を含むので、Whisper を本人向けに調整する学習データとして価値が高い。しかし今は、録音した音声を処理後に捨てており、履歴（最大 20 件）には文字と音響メタデータしか残らない。

本機能では、**直近 24 時間の発話の文言と音声をログとして残し**、ユーザーがその中から選んだ発話を（認識を間違えた箇所は文言を直してから）**学習データとしてストック** し、ストックを **seimon（Whisper の LoRA 学習アプリ）が取り込める形式で書き出す**。書き出しには発話ごとの ID を付け、seimon 側の取り込みで重複を見分けられるようにする。seimon 側の取り込み機能は seimon のリポジトリで別に作る（`docs/specs/002_ju_import.md`）。

## 2. スコープ

### In-Scope

1. **発話ログ（直近 24 時間）**: 設定 `training.keep_log`（既定 `false`）が `true` のとき、出力まで進んだ発話ごとに、文言（Whisper の出力と、翻訳前の後処理済み日本語）と録音（16kHz / モノラル / 16bit PCM の WAV）をアプリのデータフォルダの `utterance_log/` に保存する。記録から 24 時間を過ぎたものは自動で削除する。
2. **ログからのストック**: 設定画面の「学習データ」タブ（新規）に直近 24 時間のログを一覧し、各行で文言を直して「ストック」できる。ストックすると音声を `training_stock/` へコピーし、ログの削除の影響を受けずに残す。
3. **ストックの管理**: ストックの一覧（文言・長さ・録音日時・書き出し済みか）、文言の編集、削除、件数と合計時間の表示。
4. **書き出し**: 書き出し先の親フォルダをダイアログで選ぶと、その中に新しいフォルダ `ju-dataset-<YYYYMMDD>-<HHMMSS>Z/`（UTC）を作り、`metadata.csv`・`audio/<id>.wav`・`ju_manifest.jsonl` を書き出す。「まだ書き出していないものだけ」のオプションを付ける。
5. **ログの消去**: 学習データタブの「ログを今すぐ消去」と、`keep_log` をオフにしたときに、`utterance_log/` の中身をすべて消す（ストックは消さない）。

### Out-of-Scope

* 学習そのものと、seimon 側の取り込み・マージ（seimon のリポジトリの `002_ju_import`）。
* 履歴（20 件）の変更。履歴タブにストックのボタンは付けない（ストックは学習データタブのログから行う）。
* 保持時間（24 時間）の設定変更。
* 自動ストック（ログの全件を自動でストックする機能）。
* 翻訳後の文字（英語）の学習データ化。文言は日本語だけを扱う。
* 書き出した dataset の圧縮・アップロード・クラウド連携。録音中の音声のログ、ストック済みの音声の編集。

## 3. 詳細仕様

### 3.1 データ

* **`AppConfig.training: TrainingConfig`**（`#[serde(default)]`）: `keep_log: bool`（既定 `false`）。項目のない既存の `config.json` はそのまま読める。
* **`UtteranceLogEntry`**（`utterance_log/log.json` に配列で保存、新しい順）:
  * `id: String` — 履歴と同じ形式の ID（例: `rec-1765170000000-3`）。`^[A-Za-z0-9_-]{1,64}$` に合わないものは受け付けない（ファイル名に使うため）。
  * `recorded_at: String`（RFC 3339、UTC）と `recorded_at_ms: u64`（UNIX エポックからのミリ秒。保持期間の判定に使う）。
  * `duration_ms: u64`
  * `raw_text: String` — Whisper の出力（後処理前）。
  * `source_text: String` — フィラー除去・辞書置換を済ませた翻訳前の日本語。ストックの文言の初期値。
  * `has_audio: bool` — 音声を保存したか（長さが学習に使える範囲のときだけ保存する。§3.2）。
  * アクティブなアプリ名・モード名・翻訳後の文字は持たない。
  * 音声は `utterance_log/audio/<id>.wav`（`log.json` にはパスを持たない）。
* **`StockedUtterance`**（`training_stock/stock.json` に配列で保存、新しい順）:
  * `id`・`recorded_at`・`raw_text`・`duration_ms` はログの値をそのまま写す。
  * `stocked_at: String`（RFC 3339、UTC）、`transcription: String`（正解の文言）。
  * `exported_at: Option<String>` — 最後に書き出した日時。未書き出しは `None`。書き出したあとに文言を変えたら `None` に戻す（直した文言が「まだ書き出していないものだけ」の書き出しに入り、seimon 側で同じ `id` の更新として取り込めるようにする）。文言が変わらない更新では維持する。
  * 音声は `training_stock/audio/<id>.wav`。
* `log.json`・`stock.json` の読み込み（Core の純粋関数）では、`id` の形式に合わない要素や `id` の重複を `ValidationError` にする（手で書き換えられたファイルから境界外のファイル名を作らせないため）。読めない・壊れたファイルは上書きせず、その操作をエラーで止める。ただし壊れた `log.json` があっても、文字起こしと出力は止めない（§3.4）。

### 3.2 学習に使える発話の条件（Core の純粋関数で判定）

* 長さ: `200 ≤ duration_ms ≤ 30000`（seimon の 0.2〜30 秒）。範囲外の発話はログに文言だけを残し（`has_audio: false`）、学習データタブでは「ストック」を無効にして理由（「短すぎます」「30 秒を超えています」）を出す。
* 文言の正規化と検証: CR・LF・タブを半角スペースに置き換え、前後の空白を除く。そのうえで 1〜500 文字（Unicode のスカラー値で数える）で、NUL などの制御文字を含まないこと。満たさなければ `ValidationError`。
* 同じ `id` を二重にストックしない（2 回目は文言の更新として扱い、音声のコピーはしない。そのためログの音声がすでに消えていても更新できる）。

### 3.3 音声の保存形式

* 録音の f32 サンプル（16kHz / モノラル）を `[-1.0, 1.0]` に丸めて 16bit 符号付き整数へ変換し（NaN は 0）、RIFF/WAVE（PCM、`fmt ` チャンク 16 バイト、チャンネル数 1、16000Hz、16bit）で保存する。変換と WAV のバイト列の組み立ては Core の純粋関数、ファイルへの書き込みは Infra で行う。
* 書き込みは既存の `atomic_write_bytes`（境界の検査・シンボリックリンクの拒否・一時ファイル → `rename`）で行う。

### 3.4 ログのライフサイクル

1. **追加**: `keep_log == true` のとき、出力の後、履歴の記録（`TranscriptionRecord`）の `id` を決めたら履歴の保存より前にログへ足す（今の実装は履歴の保存に失敗すると `Err` で抜けるため、その前に置いて履歴の保存の成否によらずログに残す）。手順は、`log.json` を読んで検査する（壊れていればここで止め、何も書かない）→ `has_audio` なら `utterance_log/audio/<id>.wav` を書く → `log.json` の先頭に足して保存する。無音・短すぎでスキップした発話、`disabled` のモード、後処理後の文字が空の発話はログに入れない。
2. **失敗の扱い**: ログの保存に失敗しても、文字起こし・出力・履歴の保存は止めず、状態を `Error` にせず、状態バッジの `last_error` にも入れない。最後の失敗の要約は学習データ専用の欄に持ち、診断情報で見えるようにする。
3. **期限切れの削除**: `now_ms - recorded_at_ms > 24 時間（LOG_RETENTION_MS = 86_400_000）` の要素を外す。外す判定は Core の純粋関数で、時刻は `Clock::now_ms()` から渡す。`recorded_at_ms > now_ms`（時計が戻った場合）の要素は残す。削除は (a) ログへの追加のたび、(b) アプリの起動時、(c) 学習データタブでログを読むたびに行う。起動時に `keep_log == false` なら、期限切れの削除の代わりに §3.4.5 の消去を行う（`config.json` を手で書き換えた・前回の消去に失敗した場合にも、オフのときはログを残さないため。`utterance_log/` がなければ何もしない）。起動時の処理は `Orchestrator` のメソッドにまとめ、`lib.rs` のセットアップからはそれを呼ぶだけにする（結合テストで確かめるため）。
4. **掃除**: 期限切れの削除のあと、`utterance_log/audio/` の `*.wav` のうち、`log.json` の `has_audio` な `id` にないものを削除する。シンボリックリンクや `.wav` 以外のファイルには触れない。
5. **消去**: 「ログを今すぐ消去」と `keep_log` を `false` にする保存では、`log.json` を空の配列にしてから `utterance_log/audio/` の `*.wav` を削除する（UI は確認を出す）。ストック（`training_stock/`）は消さない。`log.json` が壊れていても、消去では読まずに空の配列で置き換える（消去はユーザーが明示的に捨てる操作のため）。`keep_log` を `false` にする保存では、設定の保存を先に済ませ、消去の失敗は設定の保存を失敗にせず `last_training_error` に残す。
6. **ストック**: ログの `id` を指定してストックすると、`utterance_log/audio/<id>.wav` を `validate_existing_file_within_base` で確かめて読み、`training_stock/audio/<id>.wav` へ `atomic_write_bytes` で書いてから `stock.json` を更新する。コピーに失敗したら `stock.json` を変えない。ストックの削除は、`stock.json` から外して保存してから WAV を削除する。
7. **並行性**: ログへの追加（パイプラインのスレッド）と設定画面の操作（Tauri コマンドのスレッド）は同時に起こりうる。`log.json`・`stock.json` の「読む → 変える → 保存」と書き出しは、`TrainingStore` 内の 1 つの `Mutex` で直列にする。

### 3.5 書き出し

* 入力: 書き出し先の親フォルダ（ダイアログで選択）、`only_unexported: bool`。
* 親フォルダは、NUL や `..` を含まず（`validate_path_lexical`）、存在するディレクトリであり、シンボリックリンクでないこと。その中に `ju-dataset-<YYYYMMDD>-<HHMMSS>Z`（UTC。`Clock::now_ms()` から Core の純粋関数で組み立てる）を `create_dir` で新規作成する（既にあればエラーにし、上書きしない）。新しいフォルダの中のファイルは、そのフォルダを境界にして `atomic_write_bytes` で書く。
* 対象: ストック全件、または `exported_at == None` のもの。並びは `recorded_at` の古い順（同じなら `id` の順）。対象が 0 件ならフォルダを作らずにエラー（「書き出すデータがありません」）。
* 出力（すべて UTF-8・BOM なし・改行は LF）:
  * `metadata.csv` — ヘッダー `file_name,transcription,split`。`file_name` は `audio/<id>.wav`。値に `,`・`"`・CR・LF を含む場合は `"` で囲み、`"` は `""` にする（RFC 4180）。
  * `audio/<id>.wav` — ストックの WAV をそのままコピー。
  * `ju_manifest.jsonl` — 1 行 1 発話の JSON。`{"id","file_name","transcription","split","recorded_at","duration_ms","raw_text","source":"ju","ju_version"}`。seimon 側の取り込みで `id` を重複の判定に使う。
* `split`: `id` の UTF-8 バイト列の FNV-1a 64bit ハッシュ `h` を `(h >> 11) as f64 / 2^53` で `[0, 1)` に写し、`EXPORT_EVAL_RATIO = 0.1` 未満なら `validation`、それ以外は `train`（Rust の `DefaultHasher` は版で変わりうるので使わない）。書き出したフォルダを seimon の `dataset/` としてそのまま使うときのための値で、seimon の取り込みは使わない。
* 書き出しが全件成功したら、対象の `exported_at` を更新して `stock.json` を保存する。途中で失敗したら、作りかけのフォルダはそのまま残してエラーを返し、`exported_at` は更新しない。
* 戻り値: 書き出したフォルダのパス（Windows の `canonicalize` が付ける `\\?\` は表示用に外す）、件数、`train` / `validation` の件数、合計時間。

### 3.6 UI（学習データタブ、`training`）

* **ログの設定**: 「直近 24 時間の発話を保存する」（`keep_log`）のチェック。オフにするときは「保存済みのログ（文言と音声）を消します。ストックは残ります」と確認する。「ログを今すぐ消去」ボタン（確認付き）。
* **直近 24 時間の発話**: 新しい順に、録音日時（ローカル時刻で表示）・長さ・文言の編集欄（初期値は `source_text`）・「ストック」ボタン。ストックできない行はボタンを無効にして理由（「短すぎます」「30 秒を超えています」「音声がありません」）を出す。ストック済みの行は「ストック済み」と出す。
* **ストック**: 件数・未書き出しの件数・合計時間、一覧（文言の編集・保存、削除の確認付きボタン、書き出し済みの印）、「書き出し…」ボタン（「まだ書き出していないものだけ」のチェック付き）と、書き出しの結果（フォルダ・件数）。
* タブを開いたとき・「更新」ボタン・ストック／編集／削除／消去／書き出しの後に読み直す（新しいイベントは足さない）。
* 動的なテキストは `textContent` だけで描画する（`innerHTML` に生の文字列を入れない）。

### 3.7 セキュリティ・プライバシー

* 音声と文言は本人の声・発話そのものであり、個人情報として扱う。既定ではログを取らない（`keep_log == false`。ju は公開配布しているため、利用者が選んだときだけ保存する）。保存先はアプリのデータフォルダ（`utterance_log/`・`training_stock/`）と、ユーザーが選んだ書き出し先だけにし、外部へは送らない。
* 診断情報（`get_diagnostics`）には、ログの件数・ストックの件数・未書き出しの件数・合計時間と、最後のログ保存の失敗の要約（ホームのパスを `mask_sensitive_text` でマスクしたもの）だけを含める。文言・音声・書き出し先のパスは含めない。
* 書き出しの `manifest` には、アクティブなアプリ名やモード名を含めない。
* `id` の形式の検査で、`..`・パス区切り・NUL を含むファイル名を作らせない。Tauri コマンドで受け取る `id` と、`log.json`・`stock.json` から読んだ `id` の両方を検査する。
* 書き出し先は新しいフォルダの中にだけ書き、既存のファイルを上書きしない。

## 4. 受け入れ基準

### Core（`crates/ju-core`）

- [x] `TrainingConfig { keep_log }`（既定 `false`）が `AppConfig` に足され、項目のない既存の `config.json` を読めること
- [x] 長さの判定（199 / 200 / 30000 / 30001 ms）、文言の正規化と検証、`id` の形式の検査が正しいこと
- [x] f32 → 16bit の変換と、WAV のバイト列（ヘッダーの各フィールド・データ長）が正しいこと
- [x] 期限切れの判定が 24 時間ちょうど・1 ms 超過・未来の時刻で正しいこと
- [x] `split` の割り当てが同じ `id` で常に同じで、多数の `id` で 0.1 に近い割合になること
- [x] `metadata.csv`（クオート）と `ju_manifest.jsonl` の各行が仕様どおりであること
- [x] 文言を変えた更新で `exported_at` が `None` に戻り、同じ文言では維持されること。`log.json`・`stock.json` の読み込みで不正な `id`・重複した `id` が拒否されること。フォルダ名が `now_ms` から UTC で組み立てられること

### Infra / 結合（`src-tauri`）

- [x] `keep_log == true` で処理した発話がログ（`log.json` と WAV）に入り、`false` では何も書かれないこと
- [x] 範囲外の長さの発話は文言だけが残り（`has_audio: false`）、WAV が書かれないこと
- [x] 偽の時計を 24 時間 + 1 ms 進めると、ログの要素と WAV が削除されること。ストック済みの WAV は残ること
- [x] 起動時の処理で、`keep_log == true` なら期限切れが削除され、`false` なら残っていたログが消去されること
- [x] ストック・文言の更新・削除が仕様どおりに動き、範囲外の長さ・音声のないログ・不正な `id`・空の文言が拒否されること
- [x] 書き出しで新しいフォルダに 3 種のファイルが仕様どおりにでき、`exported_at` が更新されること。`only_unexported` と対象 0 件の扱い、親フォルダの検査（存在しない・ファイル・シンボリックリンク・同名のフォルダあり）が正しいこと
- [x] 消去と `keep_log` のオフでログが空になり、ストックが残ること
- [x] 壊れた `log.json`・`stock.json` を（消去以外の操作で）上書きせず、壊れた `log.json` への追加では WAV も書かないこと。ログの保存に失敗しても文字起こし・出力・履歴の保存が止まらないこと。履歴の保存に失敗してもログには残ること
- [x] `get_diagnostics` に件数と合計時間が含まれ、文言とパスが含まれないこと

### UI・手動確認

- [ ] 学習データタブで、ログの文言を直してストックでき、ストックの編集・削除・書き出しができること（手動）
- [ ] 書き出したフォルダを seimon で取り込めること（seimon の `002_ju_import` の完成後、手動）

## 5. テスト設計

差し替えるもの: 時刻は `FixedClock`（または手で進められる偽の時計）、録音・推論はモックのエンジン、保存先は一時ディレクトリ。実時間は待たない。24 時間の経過は偽の時計の値を進めて確かめる。

| ID | 受け入れ基準 | 置き場所・テスト名案 | 種別 |
| :-- | :-- | :-- | :-- |
| T1 | `TrainingConfig` の既定と後方互換 | `ju-core` `config::service` `training_config_defaults_and_legacy_json` | Small |
| T2 | 長さ・文言・`id` の検証（境界値、改行・タブ・制御文字・501 文字、`..`・`/`・`\`・空・65 文字・日本語） | `ju-core` `training::service` `trainable_duration_bounds` / `normalize_transcription_*` / `validate_utterance_id_*` | Small |
| T3 | f32 → 16bit（`±1.5`・`±1.0`・0・NaN）と WAV ヘッダー | `training::service` `pcm16_clamps` / `wav_header_fields` | Small |
| T4 | 期限切れの判定（ちょうど 24 時間は残す、+1 ms で外す、未来は残す） | `training::service` `prune_expired_log_entries` | Small |
| T5 | `split` の安定性と割合（`rec-0`〜`rec-9999` で 0.07〜0.13） | `training::service` `assign_split_*` | Small |
| T6 | CSV のクオート・manifest の各行・フォルダ名（エポック、うるう日、ミリ秒の切り捨て） | `training::service` `metadata_csv_*` / `manifest_jsonl_*` / `export_dir_name_*` | Small |
| T7 | ストックの upsert・文言更新と `exported_at`・削除・`mark_exported`・`select_for_export`・`log.json`/`stock.json` の不正 `id`・重複・壊れた JSON | `training::service` `stock_*` / `parse_*_json_*` | Small |
| T8 | ログの追加（`keep_log` のオン・オフ、範囲外の長さは文言だけ） | `src-tauri/tests/phase9_training_log.rs` `log_appends_only_when_enabled` / `out_of_range_logs_text_only` | Small |
| T9 | 24 時間後の削除と WAV の掃除、ストックの WAV は残る。起動時の処理（オンは期限切れの削除、オフは消去） | `phase9_training_log.rs` `expired_entries_and_audio_are_pruned` / `startup_prunes_or_clears_log` | Small |
| T10 | ストック・更新・削除と拒否のケース（何も書かれない） | `phase9_training_log.rs` `stock_update_delete_and_rejections` | Small |
| T11 | 書き出し（中身・`exported_at`・`only_unexported`・0 件・親フォルダの検査・同名フォルダ） | `phase9_training_log.rs` `export_*` | Small |
| T12 | 消去と `keep_log` オフ（壊れた `log.json` も消去できる）、壊れたファイル（追加で WAV も書かれない）、ログの保存失敗でパイプラインが止まらない、履歴の保存失敗でもログに残る | `phase9_training_log.rs` `clear_log_keeps_stock` / `corrupt_files_are_not_overwritten` / `log_failure_does_not_stop_pipeline` / `history_failure_still_logs` | Small |
| T13 | Tauri コマンド経由の一通りの操作と `id`・`parent_dir` の検査、診断情報 | `src-tauri/tests/phase10_training_ui.rs` `training_commands_roundtrip` / `diagnostics_exclude_text_and_paths` | Small |
| T14 | 学習データタブの操作、seimon での取り込み | 手動（Phase 10 の完了報告に手順。seimon 側は `002_ju_import` の完成後に人が確かめる） | 手動 |

シンボリックリンクを作れない環境（Windows の権限なし）では、T11 のシンボリックリンクのケースは作れたときだけ確かめる。
