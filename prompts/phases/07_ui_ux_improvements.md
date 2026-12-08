# Phase 7: UI・UX 改善パック（自動日本語復帰・タブ再構成・バッジ 6 箇所配置）

## 1. 参照ドキュメント（実装前に必ず読み込むこと）

* `CORE.md`
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/003_ui_ux_improvements.md`

## 2. 今回の実装タスク

1. **Core 設定拡張（`crates/ju-core/src/features/config/model.rs`, `crates/ju-core/src/features/config/service.rs`）**:
   * `BadgePosition` enum（`#[serde(rename_all = "snake_case")]`, `Default` = `BottomRight`：`BottomRight`, `BottomCenter`, `BottomLeft`, `TopRight`, `TopCenter`, `TopLeft`）を追加する。
   * `AppConfig` に `#[serde(default)] pub badge_position: BadgePosition`（既定 `BadgePosition::BottomRight`）を追加する。
   * 既存の `config.json`（`badge_position` 未記載）が `BottomRight` としてデシリアライズでき、全 6 バリアントが往復シリアライズできることを単体テストで検証する。

2. **バッジ 6 箇所配置計算と即時反映（`src-tauri/src/presentation/badge.rs`, `src-tauri/src/presentation/commands.rs`, `src-tauri/src/lib.rs`）**:
   * `badge.rs` に純粋関数 `compute_badge_position(work_area_x: i32, work_area_y: i32, work_area_width: u32, work_area_height: u32, badge_width: u32, badge_height: u32, position: &BadgePosition, margin_px: i32) -> (i32, i32)` を実装する（`i32` 飽和演算を使用し、`badge_width > work_area_width` 等の境界でもパニック・負のラップアラウンドを起こさないこと）。
   * `position_badge_window(app: &AppHandle, position: &BadgePosition)` に更新し、アプリ起動時（`lib.rs`）および `save_config` Tauri コマンド成功時に `config.badge_position` を使って即座にバッジウィンドウ位置を更新する。
   * `compute_badge_position` の 6 箇所＋境界ケースの単体テストを `badge.rs` に追加する。

3. **翻訳モデル停止時の自動 `JapaneseOnly` 復帰 & 診断情報更新（`src-tauri/src/presentation/commands.rs`, `src-tauri/src/presentation/tray.rs`）**:
   * `AppController::unload_translation_model` で翻訳モデルをアンロードした後、現在の `config.default_language_output != LanguageOutputMode::JapaneseOnly` であれば `JapaneseOnly` へ変更し、`orchestrator.update_config` で `config.json` に永続化する（既に `JapaneseOnly` の場合は変更せず正常終了、各 `mode_behaviors` の個別設定は書き換えない）。
   * Tauri コマンド版 `unload_translation_model` でも `tray::sync_tray_language_menu` と `emit_status_events` を呼び、トレイメニューのチェック状態と設定画面へ即座に同期する。
   * `AppController::save_config` で `new_config.translation_model_path.trim().is_empty()` かつ `new_config.default_language_output != LanguageOutputMode::JapaneseOnly` の場合は、保存前に `default_language_output` を `LanguageOutputMode::JapaneseOnly` へ正規化して永続化する（非空から空になった場合は `unload_translation_model()` も呼ぶ）。
   * `get_diagnostics` に `badge_position` を追加する。
   * トレイメニューの「設定を開く」（`MENU_OPEN_SETTINGS`）が先頭タブ `input-audio` を開くように更新する。

4. **設定画面タブ再構成 & バッジ位置選択 UI（`ui/index.html`, `ui/app.js`, `ui/styles.css`）**:
   * タブ構成を以下の 6 タブに整理する（`~/.cargo/registry` 等のワークスペース外ディレクトリは参照せず、型確認は `cargo check` で行うこと）：
     1. `input-audio`（`入力・オーディオ`）: 入力マイクデバイス、ホットキー・録音ガード、状態バッジ表示位置（`#badge-position-select`：`bottom_right` 右下 / `bottom_center` 真ん中下 / `bottom_left` 左下 / `top_right` 右上 / `top_center` 真ん中上 / `top_left` 左上）、Windows スタートアップ登録
     2. `models-translation`（`モデル・翻訳`）: Whisper モデル、翻訳モデル（PLaMo 3 Translate GGUF + `llama-server` パス + 停止ボタン + 注意書き）、**全体の既定出力言語（`#default-language-output-select`）＆翻訳ターゲット言語（`#translation-target-lang`）**
     3. `glossary-output`（`辞書・後処理・出力`）: Toranomaki 辞書、フィラー語、クリップボード復元、出力先・HTTP エンドポイント
     4. `modes`（`モード別ルール`）
     5. `history`（`履歴 (20)`）
     6. `diagnostics`（`診断`）
   * 既存の入力要素 ID（`model-path`, `translation-model-path`, `default-language-output-select` 等）を維持し、`unload-translation-model-btn` 押下後に `#default-language-output-select` の表示値も `japanese_only` へ即時同期すること。
   * XSS 防止のため、動的テキスト描画には `textContent` のみを使用し、`innerHTML` への生文字列展開を禁止する。

5. **結合テスト & チェックリスト更新（`src-tauri/tests/`, `docs/specs/003_ui_ux_improvements.md`）**:
   * `src-tauri/tests/` に以下の結合シナリオテスト（実時間待機なし、偽時計・モック使用）を追加・確認する：
     1. 英語出力中に `unload_translation_model` を呼ぶと `default_language_output` が `JapaneseOnly` に戻り永続化され、次の録音がエラーなく日本語文字起こしとして完了すること（かつ `mode_behaviors` の個別設定は維持されること）
     2. `save_config` で `translation_model_path` を空にして保存すると翻訳エンジンがアンロードされ `default_language_output` が `JapaneseOnly` に正規化されること
     3. `badge_position` の変更が `save_config` で保存され、`get_diagnostics` に反映されること
   * テストがすべて通ったら、`docs/specs/003_ui_ux_improvements.md`（および `docs/design/01_project_overview.md` の該当チェック項目）の自動確認可能なチェック項目を更新する（実機手動確認項目は未チェックのまま残す）。

## 3. テスト要件（実時間を待たないこと）

* 実装中は変更したモジュールのみの軽量テスト（`-v` / `--nocapture` なし）を実行して確認する。
* 結合テストではモックエンジンと偽時計を使用し、実時間待機を発生させないこと。

## 4. 完了条件

* 仕上げの完了ゲートとして、**`reifu hook verify`** を **1 回だけ** 実行して全パスさせること（個別のフォーマッタ・Linter・全体テストを完了条件へ重複記載しない）。
* 全ビルド・全静的解析・全単体/結合/セキュリティテストがパスし、`BLOCKED_REPORT.md` が生成されていないこと。
* 修復時は 3 段階エスカレーション（各 Level 最大 3 回、計上限 9 回）を守り、テスト改ざんを禁止する。
* 一時ファイルや不要な成果物を残さず、UTF-8（BOM なし）・LF で保存すること。

## 5. 完了時の出力

1. **変更ファイル一覧**: 作成・更新したファイルパスと責務の要約
2. **テスト・検証結果**: 実行したテストと `reifu hook verify` の結果（事実のみ）
3. **完了報告**: `docs/specs/003_ui_ux_improvements.md` の達成状況と、実機確認（バッジ 6 箇所移動・停止ボタン押下時の自動日本語復帰）の手順案内
