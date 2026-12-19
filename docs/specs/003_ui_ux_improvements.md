# 003_ui_ux_improvements — UI・UX 改善パック仕様書

参照正本:
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/001_initial_mvp.md`
* `docs/specs/002_plamo_translation.md`

## 1. 背景・目的

実運用からのフィードバックに基づき、日常利用時の操作性と誤エラー防止を向上させるため、以下の 3 つの UI/UX 課題を解消する：

1. **翻訳モデル停止後の出力言語取り残し問題**: 翻訳モデルを「停止（アンロード）」または翻訳パスを空にして保存しても `default_language_output` が `EnglishTranslationOnly` / `BilingualJaEn` のまま残るため、次の録音時に翻訳未ロードエラーが発生する。
2. **翻訳モデル設定と出力言語設定の分断**: 翻訳モデル（タブ 1）と既定出力言語（タブ 2）が別タブに離れており、設定の関連性が分かりづらい。また、入力/オーディオ設定とモデル設定が同じタブに混在している。
3. **状態バッジ位置の固定**: 画面端の状態バッジが右下固定であり、作業中アプリの UI やタスクバー位置に合わせて配置を変えられない。

## 2. スコープ

### In-Scope

1. **翻訳モデル停止時の自動 `JapaneseOnly` 復帰**:
   * `unload_translation_model` 実行時、および `save_config` で `translation_model_path` が空（または空白のみ）として保存されたときに、`default_language_output` が `JapaneseOnly` 以外であれば自動で `JapaneseOnly` へ戻し、`config.json` 永続化・トレイメニューのチェック状態・設定 UI 表示を同期する。
2. **設定画面のタブ再構成**:
   * タブ構成を以下の 6 タブに整理し、翻訳モデル設定と全体の既定出力言語・ターゲット言語を同じ「モデル・翻訳」タブ内のすぐ近くに配置する：
     * `入力・オーディオ`（`input-audio`）: 入力マイクデバイス、ホットキー・録音ガード、状態バッジ表示位置、Windows スタートアップ登録
     * `モデル・翻訳`（`models-translation`）: Whisper モデル、翻訳モデル（PLaMo 3 Translate GGUF + `llama-server` パス + 停止ボタン + 注意書き）、**全体の既定出力言語（日本語のみ / 英語のみ / 日英同時）＆翻訳ターゲット言語**。音声認識用の Whisper large-v3-turbo と Kotoba-Whisper v2.0、翻訳用の PLaMo 3 Translate をインストールできる。ダウンロード中は進捗を表示し、サイズと SHA-256 が一致したファイルをアプリデータの `models` に保存して読み込む。手元のモデルもパス入力またはファイル選択で指定できる。日本語のみの設定でも翻訳モデルを設定できる。Windows x64/ARM64 と Apple Silicon Mac では、PLaMo 3 対応の公式 llama.cpp バイナリを同じ画面からインストールできる。固定のリリースアーカイブを検証して付属ライブラリとともに展開し、実行ファイルパスを保存する。既存の翻訳モデルがあれば読み込む。
     * `辞書・後処理・出力`（`glossary-output`）: Toranomaki 辞書、フィラー語、クリップボード復元、出力先（アクティブウィンドウペースト / HTTP エンドポイント）
     * `モード別ルール`（`modes`）
     * `履歴 (20)`（`history`）
     * `診断`（`diagnostics`）
   * トレイメニューの「設定を開く」は先頭タブ `input-audio` を開くように整合する。
3. **状態バッジの表示位置選択（6 箇所）**:
   * `BadgePosition`（`bottom_right` / `bottom_center` / `bottom_left` / `top_right` / `top_center` / `top_left`、既定 `bottom_right`）を追加し、起動時および設定保存時に即座にバッジウィンドウを移動する。

### Out-of-Scope

* モデルおよび `llama-server` バイナリの自動ダウンロード／展開インストーラー（後続仕様で対応）。
* モード別ルール UI の虎の巻風刷新（後続仕様で対応）。
* マルチモニタ環境におけるモニタ番号指定（プライマリモニタの `work_area` を基準とする）。

## 3. 詳細仕様

### 3.1 Core データ変更（`crates/ju-core/src/features/config/model.rs`）

既存の `config.json` と完全な後方互換を保つため、`#[serde(default)]` を付与する。

1. **`BadgePosition` enum**:
   * `#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]`
   * `#[serde(rename_all = "snake_case")]`
   * バリアント: `BottomRight`（`#[default]`）、`BottomCenter`、`BottomLeft`、`TopRight`、`TopCenter`、`TopLeft`。
2. **`AppConfig` 追加フィールド**:
   * `#[serde(default)] pub badge_position: BadgePosition`（既定 `BadgePosition::BottomRight`）。

### 3.2 Presentation 動作変更（`src-tauri/src/presentation/`）

1. **バッジ位置計算と配置（`badge.rs`, `lib.rs`）**:
   * 純粋関数 `compute_badge_position(work_area_x: i32, work_area_y: i32, work_area_width: u32, work_area_height: u32, badge_width: u32, badge_height: u32, position: &BadgePosition, margin_px: i32) -> (i32, i32)` を実装する：
     * 横位置: 左 = `work_area_x + margin_px`、中央 = `work_area_x + (work_area_width - badge_width) / 2`、右 = `work_area_x + work_area_width - badge_width - margin_px`（`i32` 飽和演算でオーバーフロー/アンダーフローを防止）。
     * 縦位置: 上 = `work_area_y + margin_px`、下 = `work_area_y + work_area_height - badge_height - margin_px`。
   * `position_badge_window(app: &AppHandle, position: &BadgePosition)` にシグネチャを更新し、起動時（`lib.rs`）および `save_config` Tauri コマンド成功時に `config.badge_position` で即座に位置更新する。
2. **翻訳停止時の自動 `JapaneseOnly` 復帰（`commands.rs`）**:
   * `AppController::unload_translation_model`: アンロード実行後、現在の `config.default_language_output != LanguageOutputMode::JapaneseOnly` であれば `default_language_output = LanguageOutputMode::JapaneseOnly` に更新して `orchestrator.update_config` で `config.json` へ永続化する。すでに `JapaneseOnly` の場合は変更せず正常終了する。
   * Tauri コマンド `unload_translation_model`: `AppController::unload_translation_model` 完了後にトレイメニューの言語チェック状態（`tray::sync_tray_language_menu`）と状態イベント（`emit_status_events`）を同期する。
   * `AppController::save_config`: `new_config.translation_model_path.trim().is_empty()` の場合で、かつ `new_config.default_language_output != LanguageOutputMode::JapaneseOnly` のときは（翻訳モデルなしでの誤エラーを防ぐため）保存前に `default_language_output` を `LanguageOutputMode::JapaneseOnly` へ正規化して永続化し、`translation_model_path` が非空から空になった場合は `unload_translation_model()` も呼ぶ。
   * `get_diagnostics`: `badge_position` の現在値を含める。

### 3.3 UI 変更（`ui/index.html`, `ui/app.js`, `ui/styles.css`）

1. **タブ構成の再編**:
   * タブボタンとセクション ID を以下へ整理する：
     1. `input-audio`（表示名: `入力・オーディオ`）— 入力マイクデバイス、ホットキー・録音ガード、状態バッジ表示位置（`#badge-position-select`）、Windows スタートアップ登録
     2. `models-translation`（表示名: `モデル・翻訳`）— Whisper モデル、翻訳モデル（PLaMo 3 Translate GGUF + `llama-server` パス + 停止ボタン + 注意書き）、**全体の既定出力言語（`#default-language-output-select`）＆翻訳ターゲット言語（`#translation-target-lang`）**
     3. `glossary-output`（表示名: `辞書・後処理・出力`）— Toranomaki 辞書、フィラー語、クリップボード復元、出力先・HTTP エンドポイント
     4. `modes`（表示名: `モード別ルール`）
     5. `history`（表示名: `履歴 (20)`）
     6. `diagnostics`（表示名: `診断`）
   * 既存の入力要素 ID（`model-path`, `translation-model-path`, `default-language-output-select` 等）を極力維持し、`ju:open-tab` イベントおよび既存のフォーム入出力ロジックの互換性を保つ。
2. **UI 同期と XSS 防止**:
   * `unload-translation-model-btn` 押下後はステータス再取得だけでなく `loadConfig()` または返却値で画面上の `#default-language-output-select` も即座に `japanese_only` へ同期表示する。
   * すべての動的テキスト描画には `textContent` のみを使用し、`innerHTML` への生文字列展開を禁止する。

### 3.4 エッジケース・セキュリティ制約

* 既存の `config.json`（`badge_position` 未記載）を読み込んでもエラーにならず、`BadgePosition::BottomRight` で補完される。
* 不正な `badge_position` 値が指定された場合は `serde` デシリアライズで拒否され、既存設定が保護される。
* バッジサイズが一時的に `work_area` より大きい極端な環境でも、`compute_badge_position` がパニックや負のラップアラウンドを起こさず安全な座標を返す。
* モード別ルール側で個別に出力言語を `EnglishTranslationOnly` にしている場合は、モード別の意図的な上書きとして尊重し、`unload_translation_model` が勝手に各モード設定を書き換えない（グローバル `default_language_output` のみを `JapaneseOnly` へ戻す）。

## 4. 受け入れ基準チェックリスト

### Phase 7: UI/UX 改善実装・検証

- [x] `BadgePosition`（6 バリアント、既定 `BottomRight`）と `AppConfig.badge_position`（`#[serde(default)]`）が定義され、既存 `config.json` の後方互換デシリアライズおよび全 6 バリアントの往復シリアライズが単体テストで確認されていること
- [x] `compute_badge_position` が 6 箇所（右下 / 真ん中下 / 左下 / 右上 / 真ん中上 / 左上）すべての正しい座標を算出し、`badge_width > work_area_width` 等の境界ケースでも安全に計算できることが単体テストで確認されていること
- [x] `AppController::unload_translation_model` 実行時に `default_language_output` が `JapaneseOnly` へ自動復帰して永続化され、既に `JapaneseOnly` のときも正常終了し、各 `mode_behaviors` の個別設定は破壊しないことが結合テストで確認されていること
- [x] `AppController::save_config` で `translation_model_path` を空にして保存した際、翻訳エンジンがアンロードされ `default_language_output` が `JapaneseOnly` に正規化・永続化されること、および `badge_position` の変更が保存・`get_diagnostics` 反映されることが結合テストで確認されていること
- [x] 設定画面（`ui/index.html`, `ui/app.js`, `ui/styles.css`）のタブが「入力・オーディオ」「モデル・翻訳」「辞書・後処理・出力」「モード別ルール」「履歴 (20)」「診断」に整理され、翻訳モデルと出力言語が同一タブ近くに配置され、`#badge-position-select` から 6 箇所選択でき、`textContent` のみで XSS が防止されていること
- [x] トレイの「設定を開く」が `input-audio` タブを開き、言語切替・停止時にトレイチェック状態と UI が同期すること
- [x] `reifu hook verify` がエラー 0 で完了し、`BLOCKED_REPORT.md` が生成されていないこと

### 手動確認項目（実機環境）

- [ ] 設定画面で状態バッジ表示位置を 6 箇所それぞれに変更して保存したとき、画面上のバッジウィンドウが即座に指定位置へ移動すること
- [ ] 英語出力中に「停止（アンロード）」ボタンを押したとき、設定画面の既定出力言語とトレイメニューのチェックが即座に「日本語のみ」へ戻り、次の発話でエラーにならず日本語文字起こしが動作すること
