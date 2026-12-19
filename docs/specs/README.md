# Feature Specs — ju

このディレクトリには、機能単位の仕様書兼チェックリストを連番で保管します（例: `001_initial_mvp.md`, `002_add_export.md`）。

* **現在の最新全体設計**: `docs/design/`（常に最新へ更新）
* **仕様追加・変更の履歴と進捗**: 本ディレクトリ `docs/specs/`（`prompts/add_feature.md` で追加）

## 仕様の一覧

| 番号 | 仕様 | 内容 |
| :-- | :-- | :-- |
| 001 | `001_initial_mvp.md` | 常駐・録音・Whisper 推論・辞書置換・出力ルーティング・履歴の MVP |
| 002 | `002_plamo_translation.md` | PLaMo 3 Translate（`llama-server`）による日英翻訳 |
| 003 | `003_ui_ux_improvements.md` | 設定画面・状態バッジの改善 |
| 004 | `004_training_data_stock.md` | 直近 24 時間の発話ログ、学習データのストックと書き出し（seimon 向け） |
| 005 | `005_glossary_and_app_modes_editing.md` | 設定画面からの辞書の語の追加とモードのアプリ割り当て |
| 006 | `006_training_audio_playback.md` | 学習データタブのログ・ストックの音声の再生 |
| 007 | `007_pre_recording.md` | ホットキー押下前の音声を取り込む先行録音 |
