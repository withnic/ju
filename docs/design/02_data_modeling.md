# 02_data_modeling — ju

> 記入ガイド: 常に最新のデータ設計・ドメイン用語・永続化仕様を保つ正本。開発中に判明したドメインルールや制約もここへ追記して育てる。肥大化したら（目安 20 KB 超）領域別にファイル分割し、本ファイルを短い目次にしてオンデマンド参照を保つ。

## 1. ドメイン用語・ビジネスルール

| 用語 | 意味・制約 |
| :---- | :---- |
| **アクティブアプリ（`active_app`）** | 録音開始時または出力時にフォアグラウンドにあるウィンドウの実行ファイル名 / アプリ名（例: `WindowsTerminal.exe`, `Code.exe`, `Terminal`）。 |
| **アプリグループ / モード（`mode_name`）** | `voice-glossary.yaml` の `app_modes`（互換キー `hex_modes`）で定義される、プロセス名リストから解決される論理モード名（例: `"プログラミング"`）。複数一致時は定義順・最長一致など決定的な順序（ソート済みキー順）で解決する。比べる名前は `active_app` と同じ（Windows では実行ファイル名、例 `Code.exe`）。Hex 用に登録された表示名（例 `Visual Studio Code`）は一致しないので、設定画面では Windows で `.exe` で終わらない登録に印を付ける。 |
| **モード挙動（`ModeBehavior`）** | モード単位の動作上書き設定（`initial_prompt`, `language_output`, `translation_target_lang`, `bilingual_template`, `remove_fillers`, `strip_trailing_period`, `paste_shortcut_override`, `output_destination`, `endpoint_url`, `disabled`）。`disabled == true` のモードでは推論・後処理・出力・履歴保存をすべてスキップし、即座に `Idle` へ戻る。アクティブアプリが `app_modes` のいずれにも一致しない場合は既定挙動（`language_output: config.default_language_output`, `translation_target_lang: None`〔`config.translation_target_lang` を継承〕, `bilingual_template: "{ja}\n{en}"`, `remove_fillers: true`, `strip_trailing_period: false`, `paste_shortcut_override: None`, `output_destination: config.default_output_destination`, `endpoint_url: config.default_endpoint_url`, `disabled: false`）を使用する。 |
| **翻訳エンジン（PLaMo 3 Translate）** | `pfnet/plamo-3-translate-0.8b` GGUF を `ju` が裏で自動起動・管理するローカル `llama-server`（`127.0.0.1` 限定）で実行するテキスト翻訳エンジン。フィラー除去・辞書置換後の日本語テキストを入力とし、`target_lang`（既定 `"en"`、将来の多言語拡張対応）へ翻訳する。翻訳必須モードで未ロードまたは推論失敗時は `Error` 状態へ遷移し、出力（日本語誤爆）と履歴保存を停止する。 |
| **フィラー語除外** | `AppConfig.filler_words` に含まれる語（「あ」「あー」「え」「えー」「う」「うーん」「えーと」「あのー」等）について、単独発話、文頭、および句読点・空白で区切られた文中のフィラー語を除外する。 |
| **Toranomaki 辞書置換（`VoiceGlossary`）** | `voice-glossary.yaml` の `terms` に基づき、文字列中の `aliases` を `term` へ置換する。**適用条件**: (1) `alias` が `alias_modes` に記載されている場合、値が `"global"` なら全モードで適用し、`Modes(vec)` なら解決済み `matched_mode` が含まれる場合のみ適用する（`[]` は不適用）。(2) `alias` が `alias_modes` に未記載の場合、`context_only == false` なら全モードで適用し、`context_only == true` なら機械置換を行わない（ヒント用途のみ）。置換は「単一パス最長一致（長い alias を優先し、置換済み区間を再走査しない）」で行い、部分一致による二重置換を防ぐ。 |
| **発話ログ（`UtteranceLogEntry`）** | `training.keep_log == true` のとき、出力まで進んだ発話ごとに残す、学習データ選び用の記録（Whisper の出力・翻訳前の日本語・長さ・時刻。音声は学習に使える長さのときだけ）。記録から 24 時間（`LOG_RETENTION_MS`）を過ぎたものは、ログへの追加・起動・ログの表示のときに消す。アクティブなアプリ名・モード名・翻訳後の文字は持たない（ADR-002）。 |
| **学習データのストック（`StockedUtterance`）** | 発話ログから選んで保存した、学習用の発話（音声と正解の文言）。学習に使えるのは長さ `200..=30000` ms（seimon の 0.2〜30 秒）の発話だけ。文言は CR・LF・タブを空白にしてトリムし、1〜500 文字・制御文字なし。`id` は元のログ（＝履歴と同じ形式）の `id` で、`^[A-Za-z0-9_-]{1,64}$` に合うものだけ（ファイル名に使うため）。書き出し時の `split`（`train` / `validation`）は `id` の FNV-1a 64bit ハッシュと固定の `EXPORT_EVAL_RATIO`（0.1）で決め、何度書き出しても同じになる。同じ `id` の 2 回目のストックは文言の更新になり、書き出し後に文言を変えると `exported_at` を `None` に戻す（直した文言を再び書き出せるように）。 |
| **音響メタデータ（`AudioMetadata`）** | 録音波形（16kHz / モノラル / f32 PCM）から算出する発話メタデータ。`duration_ms`、平均/基準 `rms_db`、`normalized_volume`（`0.0〜1.0`）、推定感情ラベル `estimated_emotion`（`"neutral" \| "joy" \| "anger" \| "sadness" \| "excitement"`）を保持する。 |
| **WSL ターミナル判定** | `active_app`（大小文字非依存比較または正規化後比較）が `wsl_terminal_processes`（既定: `WindowsTerminal.exe`, `mintty.exe`, `wezterm-gui.exe`, `Alacritty.exe`, `conhost.exe`）に含まれる場合、Windows では `Ctrl+Shift+V` を選択する。WSLg GUI（`msrdc.exe`）および一般 Windows アプリは `Ctrl+V`、macOS は `Cmd+V` を選択する。モードの `paste_shortcut_override` が指定されている場合はそれを最優先する。 |
| **日英同時出力フォーマット** | `LanguageOutputMode::BilingualJaEn` 選択時、`bilingual_template`（例: `"{ja}\n{en}"`）の `{ja}` と `{en}` プレースホルダを日本語文字起こし結果と英語翻訳結果で置換する。 |

## 2. エンティティ・永続化設計（ファイル / データベース）

### 2.1 コアドメインデータ構造（`crates/ju-core`）

```rust
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RecordingTriggerMode {
    Hold,
    Toggle,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PasteShortcut {
    CtrlV,
    CtrlShiftV,
    CmdV,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyShortcut {
    CtrlC,
    CtrlShiftC,
    CmdC,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum LanguageOutputMode {
    JapaneseOnly,
    EnglishTranslationOnly,
    BilingualJaEn,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputDestination {
    #[default]
    ActiveWindowPaste,
    HttpEndpoint,
    Both,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum BadgePosition {
    #[default]
    BottomRight,
    BottomCenter,
    BottomLeft,
    TopRight,
    TopCenter,
    TopLeft,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct AudioMetadata {
    pub duration_ms: u64,
    pub rms_db: f32,
    pub normalized_volume: f32, // 0.0 - 1.0
    pub estimated_emotion: String, // "neutral" | "joy" | "anger" | "sadness" | "excitement"
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct EndpointPayload {
    pub timestamp: String,
    pub active_app: String,
    pub mode_name: Option<String>,
    #[serde(default)]
    pub source_text: String,
    pub text: String,
    pub translated_text: Option<String>,
    #[serde(default)]
    pub target_lang: Option<String>,
    pub audio: AudioMetadata,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct TranslationRequest {
    pub source_text: String,
    pub target_lang: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct ModeBehavior {
    pub mode_name: String,
    pub initial_prompt: Option<String>,
    pub language_output: LanguageOutputMode,
    pub translation_target_lang: Option<String>,
    pub bilingual_template: String, // 例: "{ja}\n{en}"
    pub remove_fillers: bool,
    pub strip_trailing_period: bool,
    pub paste_shortcut_override: Option<PasteShortcut>,
    pub output_destination: OutputDestination,
    pub endpoint_url: Option<String>,
    pub disabled: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub model_path: String,
    pub translation_model_path: String,
    pub llama_server_path: Option<String>,
    pub glossary_path: String,
    pub input_device_name: Option<String>,
    pub hotkey: String,
    pub quick_register_hotkey: String, // 既定 ""（未設定・無効。修飾キー単体は不可）
    pub trigger_mode: RecordingTriggerMode,
    pub startup_enabled: bool, // 既定 false（Windows スタートアップ登録同期用）
    pub badge_position: BadgePosition, // 既定 BottomRight（6 箇所配置対応）
    pub badge_drag_position: Option<ScreenPoint>, // 既定 None。ドラッグで置いたバッジ左上の物理ピクセル座標（{ x: i32, y: i32 }）。Some の間は badge_position より優先し、どのモニタの作業領域にも入らなければ badge_position に戻す。設定画面で表示位置を選び直すと None
    pub min_duration_ms: u64,
    pub silence_rms_threshold: f32,
    pub filler_words: Vec<String>,
    pub default_language_output: LanguageOutputMode, // 既定 JapaneseOnly。翻訳モデル停止時・translation_model_path が空での保存時は JapaneseOnly へ自動で戻す（mode_behaviors の個別設定は変えない）
    pub translation_target_lang: String,             // 既定 "en"
    pub default_output_destination: OutputDestination, // 既定 ActiveWindowPaste
    pub default_endpoint_url: Option<String>,
    pub allow_external_endpoints: bool,
    pub restore_clipboard: bool,
    pub clipboard_restore_delay_ms: u64,
    pub wsl_terminal_processes: Vec<String>,
    pub mode_behaviors: Vec<ModeBehavior>,
    pub training: TrainingConfig, // #[serde(default)]
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct TrainingConfig {
    pub keep_log: bool, // 既定 false（true なら直近 24 時間の発話の文言と音声をログに残す）
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct GlossaryTerm {
    pub term: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub context_only: bool,
    #[serde(default)]
    pub pin: bool,
    pub note: Option<String>,
    #[serde(default)]
    pub alias_modes: std::collections::HashMap<String, AliasModeTarget>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(untagged)]
pub enum AliasModeTarget {
    Global(String),     // "global"
    Modes(Vec<String>), // ["プログラミング"] or []
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "modes", rename_all = "snake_case")]
pub enum AliasScope {
    Global,
    Modes(Vec<String>),
    ContextOnly,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct VoiceGlossary {
    #[serde(default)]
    pub terms: Vec<GlossaryTerm>,
    #[serde(default, alias = "hex_modes")]
    pub app_modes: std::collections::HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct TranscriptionRecord {
    pub id: String,
    pub timestamp: String,
    pub active_app: String,
    pub matched_mode: Option<String>,
    pub raw_text: String,
    pub translated_text: Option<String>,
    pub final_text: String,
    pub audio: AudioMetadata,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct UtteranceLogEntry {
    pub id: String,          // 履歴と同じ形式の id（ファイル名 <id>.wav にも使う）
    pub recorded_at: String, // RFC 3339（UTC）
    pub recorded_at_ms: u64, // 保持期間の判定用
    pub duration_ms: u64,
    pub raw_text: String,    // Whisper の出力
    pub source_text: String, // 翻訳前の後処理済み日本語（ストックの文言の初期値）
    pub has_audio: bool,     // 学習に使える長さのときだけ音声を保存する
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct StockedUtterance {
    pub id: String,            // 元のログの id（ファイル名 <id>.wav にも使う）
    pub recorded_at: String,   // 元のログの recorded_at
    pub stocked_at: String,    // RFC 3339（UTC）
    pub transcription: String, // 正解の文言（正規化済み）
    pub raw_text: String,      // Whisper の出力（比較用）
    pub duration_ms: u64,
    pub exported_at: Option<String>, // 最後に書き出した日時。未書き出し・書き出し後に文言を変えたものは None
}
```

### 2.2 ローカル永続化ファイル（すべて UTF-8 / LF）

データベースは使用せず、アプリデータディレクトリ配下に JSON ファイルを配置する。

1. **`config.json` / `config-onnx.json`**: `AppConfig` をシリアライズして保存（バージョンフィールドやスキーマ拡張用フィールドを追加する場合は `#[serde(default)]` で後方互換を維持）。ONNX 専用ビルド（`onnx-asr` のみ）は `config-onnx.json` を使い、初回未作成時だけ既存の `config.json` から引き継ぐ（`.bin` の `model_path` はクリアし、`model.json` は保持。元の `config.json` は書き換えない）。履歴・モデル・学習データ等は共通のアプリデータディレクトリを共有する。
2. **`history.json`**: `Vec<TranscriptionRecord>` を新しい順で最大 **20 件** 保持（21 件目以降は末尾を切り詰め）。
3. **`utterance_log/log.json`** と **`utterance_log/audio/<id>.wav`**: 直近 24 時間の発話ログ（`Vec<UtteranceLogEntry>`、新しい順）と、学習に使える長さの発話の録音（16kHz / モノラル / 16bit PCM の WAV）。期限切れの要素を外したあと、`has_audio` な `id` にない `*.wav` を削除する。「ログを今すぐ消去」と `keep_log` のオフで中身を消す（ストックは消さない）。`log.json` も `id` の形式と重複を検査し、壊れていれば上書きしない（文字起こしと出力は止めない）。
4. **`training_stock/stock.json`** と **`training_stock/audio/<id>.wav`**: ストックした発話（`Vec<StockedUtterance>`、新しい順）とその音声。ストック時に `utterance_log/audio/` からコピーし、ストックの削除まで残す。`stock.json` の読み込みでは各要素の `id` の形式と重複を検査し、壊れた・不正な `stock.json` は上書きせずエラーにする。読み込み → 変更 → 保存は `TrainingStore` 内の `Mutex` で直列にする（パイプラインのログへの追加と設定画面の操作が同時に起こりうるため。`log.json` も同じロックで扱う）。
5. **書き出し（ユーザーが選んだ親フォルダの中）**: 新規の `ju-dataset-<YYYYMMDD>-<HHMMSS>Z/`（UTC。`now_ms` から Core の純粋関数で組み立てる）に、`recorded_at` の古い順で `metadata.csv`（ヘッダー `file_name,transcription,split`、RFC 4180 のクオート）、`audio/<id>.wav`、`ju_manifest.jsonl`（`id`・`file_name`・`transcription`・`split`・`recorded_at`・`duration_ms`・`raw_text`・`source: "ju"`・`ju_version`）を書く。既存のフォルダ・ファイルは上書きしない。
6. **`voice-glossary.yaml`**: 外部指定された Toranomaki 辞書 YAML をパースし、`notify` で変更監視してホットリロードする。設定画面からの編集（spec 005）では、`serde_yaml::Value` に対して Core の純粋関数で書き換え（知らないキーと並び・先頭のコメントを保持）、書き出しを読み直して検証し、書く直前に読み直して変わっていれば中止し、元の内容を `glossary_backups/voice-glossary-<YYYYMMDD>-<HHMMSS>Z.yaml`（同じ秒は `Z-1`・`Z-2`。新しさは名前の（時刻, 番号）で決め、新しい 3 個）に残してから、辞書の親フォルダを境界にアトミックに置き換える（ADR-003）。モードのキーは既存の `hex_modes` か `app_modes`（両方あればエラー、どちらもなければ `hex_modes` を作る）。同じ `term` の要素が複数ありうるので、別名の追加は最初の要素に、語・別名の削除は一致したすべての要素に行う。モード名 `global` は `alias_modes` の値と紛れるので作らない。
7. **アトミック保存手順**: `config.json`・`history.json`・`log.json`・`stock.json`・WAV・辞書の書き込み前に、親ディレクトリを `canonicalize` して境界外でないことを確認し、保存対象パスが既存なら `symlink_metadata` でシンボリックリンクでないことを検証する。その上で同一ディレクトリ内に衝突しない一時ファイル（例: `.config.json.tmp.<pid>.<counter>`）を作成して書き込み、`file.sync_all()` 実行後に `std::fs::rename` で置換する。

## 3. バリデーション・セキュリティ制約

* **許可される入力形式**:
  * `model_path` / `glossary_path` / `translation_model_path` / `llama_server_path`: `ju-core` では NUL バイトおよび `..` コンポーネントを含まないことを字句検証し、Infra 層では実在パスに対して `canonicalize`・`symlink_metadata`・`is_file()` 検証を行う（`translation_model_path` は GGUF マジックバイト `b"GGUF"` も確認。`llama_server_path` はユーザー明示指定時は `validate_existing_file_path` でシンボリックリンクを拒否し、未指定時の `PATH` 自動検出では Homebrew 等の配置を許容して `canonicalize`・`is_file()` で検証する）。
  * `translation_target_lang`: グローバルおよび `ModeBehavior.translation_target_lang`（`Some(...)` 指定時）ともに前後空白や空文字を含まない長さ `2..=16`、ASCII 英数字・`-`・`_` のみ許可する（`Some("")` や空白のみは拒否）。
  * `endpoint_url` / `default_endpoint_url`: `url` クレートでパースし、`http` または `https` スキームのみ許可、userinfo（`user:pass@`）を拒否する。既定（`allow_external_endpoints == false`）ではホストが `localhost` または `IpAddr::is_loopback()`（`127.0.0.1`, `[::1]` 等）のみ許可する。外部ホストへの送信は `allow_external_endpoints == true` の明示設定時のみ許可する。`default_endpoint_url` と各 `ModeBehavior.endpoint_url` の双方を検証し、HTTP クライアント側ではリダイレクト無効（`Policy::none()`）とする。
  * 数値パラメータ: `min_duration_ms` は `50..=10_000`、`silence_rms_threshold` は `0.0..=1.0`（有限数 `is_finite()`）、`clipboard_restore_delay_ms` は `0..=5_000`。
  * `mode_behaviors`: 各要素の `mode_name` は空白トリム後に非空であり、`mode_behaviors` 内で重複しないこと。
* **拒否する入力（パストラバーサル / コマンド・URL インジェクション / 境界外値）**:
  * NUL バイトや `..` コンポーネントを含むパス、ベースディレクトリ境界外を指すシンボリックリンク解決結果、保存対象パス自体がシンボリックリンクである場合。
  * ループバック以外の URL（`allow_external_endpoints == false` 時）、`http://127.0.0.1.evil.com` 等のホスト偽装、userinfo を含む URL、`file://` や `javascript:` 等の非 HTTP スキーム。
  * `NaN` / `Infinity` を含む音響サンプルや閾値、空のホットキー文字列、空または重複した `mode_name`。
* **デフォルト値・NULL / 空値の扱い**:
  * 初回起動時（`config.json` 不在時）は安全な既定値（`min_duration_ms: 250`, `silence_rms_threshold: 0.01`, `restore_clipboard: true`, `clipboard_restore_delay_ms: 150`, `allow_external_endpoints: false`, 代表的フィラーリスト、WSL ターミナルプロセス一覧）で初期化する。
  * `voice-glossary.yaml` 未設定・空ファイル時は空の `VoiceGlossary` として扱い、文字起こしパイプライン自体は停止させない。
  * フィラー除外後にテキストが空文字（または空白のみ）になった場合は出力（ペースト/HTTP POST）をスキップし、履歴にも空出力を送らない。

## 4. 状態遷移・処理フロー

| 状態 | 条件・トリガー | 期待される挙動 |
| :---- | :---- | :---- |
| `Idle` | ホットキー押下（`Hold` 押下 / `Toggle` 1回目押下） | 録音開始、フォアグラウンド `active_app` を取得、`Recording` へ遷移（50ms 以内）。 |
| `Recording` | 経過秒数を定期更新 / ホットキー解放（`Hold`）または再押下（`Toggle`） | 録音停止し、PCM バッファと `AudioMetadata` を生成。 |
| `Recording` → `Idle` | `duration_ms < min_duration_ms` または `rms < silence_rms_threshold`、あるいは解決済みモードが `disabled == true` の場合 | 無音・短時間誤爆・無効モードとして推論・後処理・出力・履歴保存をすべてスキップし、`Idle` へ戻る。 |
| `Transcribing` | 有効発話あり | Whisper モデルで日本語文字起こしを実行し、Core でフィラー除去・辞書置換・末尾句点除去を行う。英語翻訳または日英同時出力が有効な場合は PLaMo 3 Translate（`llama-server`）で翻訳を実行する（翻訳失敗・未ロード時は `Error` へ遷移し出力を停止）。 |
| `Outputting` | 後処理後テキストが非空 & 対象モードが `disabled == false` | `ActiveWindowPaste` / `HttpEndpoint` / `Both` に応じてペースト（+遅延クリップボード復元）および非同期 HTTP POST を実行し、履歴（最大 20 件）を更新して `Idle` へ戻る。 |
| `Error` | モデル未ロード・録音失敗・権限不足・不正設定等 | 状態バッジにエラー種別を表示し、診断ログへ記録。設定修正や再読込操作で `Idle` へ復帰。 |

## 5. エラー方針・終了コード

| コード | 種別 | 発生条件 |
| :---- | :---- | :---- |
| `0` | 正常終了 | ユーザーがトレイメニューの「終了」または OS シグナルで正常終了した場合。 |
| `1` | 起動・設定・致命的エラー | パス検証失敗・Tauri ランタイム初期化失敗・復旧不可能なリソース確保失敗時。 |

* **ドメインエラー分類（`JuError` in `ju-core`）**: `ValidationError`（設定値・URL・パス不正）、`GlossaryParseError`（YAML 構文異常）、`AudioError`（無音・デバイス異常）、`InferenceError`（モデル未ロード・推論失敗）、`OutputError`（ペースト失敗・HTTP 送信失敗・アクセシビリティ権限不足）。
* **非ブロッキング方針**: HTTP エンドポイント送信が失敗・タイムアウトしても、アクティブウィンドウへのペーストや常駐動作自体は止めず、診断ログ・直近エラー表示へ記録する。
