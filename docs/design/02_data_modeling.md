# 02_data_modeling — ju

> 記入ガイド: 常に最新のデータ設計・ドメイン用語・永続化仕様を保つ正本。開発中に判明したドメインルールや制約もここへ追記して育てる。

## 1. ドメイン用語・ビジネスルール

| 用語 | 意味・制約 |
| :---- | :---- |
| **アクティブアプリ（`active_app`）** | 録音開始時または出力時にフォアグラウンドにあるウィンドウの実行ファイル名 / アプリ名（例: `WindowsTerminal.exe`, `Code.exe`, `Terminal`）。 |
| **アプリグループ / モード（`mode_name`）** | `voice-glossary.yaml` の `app_modes`（互換キー `hex_modes`）で定義される、プロセス名リストから解決される論理モード名（例: `"プログラミング"`）。複数一致時は定義順・最長一致など決定的な順序（ソート済みキー順）で解決する。 |
| **モード挙動（`ModeBehavior`）** | モード単位の動作上書き設定（`initial_prompt`, `language_output`, `bilingual_template`, `remove_fillers`, `strip_trailing_period`, `paste_shortcut_override`, `output_destination`, `endpoint_url`, `disabled`）。`disabled == true` のモードでは後処理・出力を行わないか、既定の無効扱いルールに従う（詳細は §4 参照）。 |
| **フィラー語除外** | `AppConfig.filler_words` に含まれる語（「あ」「あー」「え」「えー」「う」「うーん」「えーと」「あのー」等）について、単独発話、文頭、および句読点・空白で区切られた文中のフィラー語を除外する。 |
| **Toranomaki 辞書置換（`VoiceGlossary`）** | `voice-glossary.yaml` の `terms` に基づき、文字列中の `aliases` を `term` へ置換する。**適用条件**: `alias_modes` において現在の解決済みモードまたは `"global"` が指定された `aliases` のみ機械置換する。`context_only == true` かつ該当語の対象モードが未指定または `[]` の場合は機械置換を行わない（ヒント用途のみ）。長い alias を優先して置換し、部分一致による二重置換を防ぐ。 |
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

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum LanguageOutputMode {
    JapaneseOnly,
    EnglishTranslationOnly,
    BilingualJaEn,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum OutputDestination {
    ActiveWindowPaste,
    HttpEndpoint,
    Both,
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
    pub text: String,
    pub translated_text: Option<String>,
    pub audio: AudioMetadata,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ModeBehavior {
    pub mode_name: String,
    pub initial_prompt: Option<String>,
    pub language_output: LanguageOutputMode,
    pub bilingual_template: String, // 例: "{ja}\n{en}"
    pub remove_fillers: bool,
    pub strip_trailing_period: bool,
    pub paste_shortcut_override: Option<PasteShortcut>,
    pub output_destination: OutputDestination,
    pub endpoint_url: Option<String>,
    pub disabled: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct AppConfig {
    pub model_path: String,
    pub glossary_path: String,
    pub input_device_name: Option<String>,
    pub hotkey: String,
    pub trigger_mode: RecordingTriggerMode,
    pub min_duration_ms: u64,
    pub silence_rms_threshold: f32,
    pub filler_words: Vec<String>,
    pub default_endpoint_url: Option<String>,
    #[serde(default)]
    pub allow_external_endpoints: bool,
    pub restore_clipboard: bool,
    pub clipboard_restore_delay_ms: u64,
    pub wsl_terminal_processes: Vec<String>,
    pub mode_behaviors: Vec<ModeBehavior>,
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
```

### 2.2 ローカル永続化ファイル（すべて UTF-8 / LF）

データベースは使用せず、アプリデータディレクトリ配下に JSON ファイルを配置する。

1. **`config.json`**: `AppConfig` をシリアライズして保存（バージョンフィールドやスキーマ拡張用フィールドを追加する場合は `#[serde(default)]` で後方互換を維持）。
2. **`history.json`**: `Vec<TranscriptionRecord>` を新しい順で最大 **20 件** 保持（21 件目以降は末尾を切り詰め）。
3. **`voice-glossary.yaml`**: 外部指定された Toranomaki 辞書 YAML を読み取り専用でパースし、`notify` で変更監視してホットリロードする。
4. **アトミック保存手順**: `config.json` および `history.json` の書き込みは、同一ディレクトリ内に一時ファイル（例: `.config.json.tmp.<pid>`）を作成して書き込み、`file.sync_all()` 実行後に `std::fs::rename` で置換する。

## 3. バリデーション・セキュリティ制約

* **許可される入力形式**:
  * `model_path` / `glossary_path`: 相対パスの `..` 遡上を含まない正当なローカルファイルパス（拡張子 `.gguf` / `.yaml`・`.yml` 推奨）。設定・辞書・モデル読み書き時はベースディレクトリ配下または明示指定された実在パスの `canonicalize` 検証を行う。
  * `endpoint_url` / `default_endpoint_url`: `http://` または `https://` スキームの正当な URL。既定（`allow_external_endpoints == false`）ではホストがループバック（`127.0.0.1`, `localhost`, `[::1]`）のみ許可する。外部ホストへの送信は `allow_external_endpoints == true` の明示設定時のみ許可する。
  * 数値パラメータ: `min_duration_ms` は `50..=10_000`、`silence_rms_threshold` は `0.0..=1.0`（有限数 `is_finite()`）、`clipboard_restore_delay_ms` は `0..=5_000`。
* **拒否する入力（パストラバーサル / コマンド・URL インジェクション / 境界外値）**:
  * `..` コンポーネントを含むパス、ベースディレクトリ境界外を指すシンボリックリンク解決結果。
  * ループバック以外の URL（`allow_external_endpoints == false` 時）、`file://` や `javascript:` 等の非 HTTP スキーム。
  * `NaN` / `Infinity` を含む音響サンプルや閾値、空のホットキー文字列。
* **デフォルト値・NULL / 空値の扱い**:
  * 初回起動時（`config.json` 不在時）は安全な既定値（`min_duration_ms: 250`, `silence_rms_threshold: 0.01`, `restore_clipboard: true`, `clipboard_restore_delay_ms: 150`, `allow_external_endpoints: false`, 代表的フィラーリスト、WSL ターミナルプロセス一覧）で初期化する。
  * `voice-glossary.yaml` 未設定・空ファイル時は空の `VoiceGlossary` として扱い、文字起こしパイプライン自体は停止させない。
  * フィラー除外後にテキストが空文字（または空白のみ）になった場合は出力（ペースト/HTTP POST）をスキップし、履歴にも空出力を送らない。

## 4. 状態遷移・処理フロー

| 状態 | 条件・トリガー | 期待される挙動 |
| :---- | :---- | :---- |
| `Idle` | ホットキー押下（`Hold` 押下 / `Toggle` 1回目押下） | 録音開始、フォアグラウンド `active_app` を取得、`Recording` へ遷移（50ms 以内）。 |
| `Recording` | 経過秒数を定期更新 / ホットキー解放（`Hold`）または再押下（`Toggle`） | 録音停止し、PCM バッファと `AudioMetadata` を生成。 |
| `Recording` → `Idle` | `duration_ms < min_duration_ms` または `rms < silence_rms_threshold` | 無音・短時間誤爆として推論をスキップし、`Idle` へ戻る。 |
| `Transcribing` | 有効発話あり | GGUF モデルで文字起こし（必要時英語翻訳も）を実行し、Core 後処理パイプラインを適用。 |
| `Outputting` | 後処理後テキストが非空 & 対象モードが `disabled == false` | `ActiveWindowPaste` / `HttpEndpoint` / `Both` に応じてペースト（+遅延クリップボード復元）および非同期 HTTP POST を実行し、履歴（最大 20 件）を更新して `Idle` へ戻る。 |
| `Error` | モデル未ロード・録音失敗・権限不足・不正設定等 | 状態バッジにエラー種別を表示し、診断ログへ記録。設定修正や再読込操作で `Idle` へ復帰。 |

## 5. エラー方針・終了コード

| コード | 種別 | 発生条件 |
| :---- | :---- | :---- |
| `0` | 正常終了 | ユーザーがトレイメニューの「終了」または OS シグナルで正常終了した場合。 |
| `1` | 起動・設定・致命的エラー | パス検証失敗・Tauri ランタイム初期化失敗・復旧不可能なリソース確保失敗時。 |

* **ドメインエラー分類（`JuError` in `ju-core`）**: `ValidationError`（設定値・URL・パス不正）、`GlossaryParseError`（YAML 構文異常）、`AudioError`（無音・デバイス異常）、`InferenceError`（モデル未ロード・推論失敗）、`OutputError`（ペースト失敗・HTTP 送信失敗・アクセシビリティ権限不足）。
* **非ブロッキング方針**: HTTP エンドポイント送信が失敗・タイムアウトしても、アクティブウィンドウへのペーストや常駐動作自体は止めず、診断ログ・直近エラー表示へ記録する。
