# Phase 2: Infra 永続化・辞書監視・音声録音・Whisper GGUF 推論

## 1. 参照ドキュメント（実装前に必ず読み込むこと）

* `CORE.md`
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`
* `docs/specs/001_initial_mvp.md`

## 2. 前フェーズからの引き継ぎ

* Phase 1 により `crates/ju-core`（全機能の純粋ロジック・モデル・バリデーション・`Clock` トレイト・`JuError`）および `src-tauri` の最小ビルド骨格・`clippy.toml` 依存境界検査が整っている状態から開始する。
* `ju-core` に OS API・ファイル I/O・外部ライブラリ依存を持ち込まないこと。

## 3. 今回の実装タスク

`src-tauri/src/infra/` に永続化・ファイル監視・音声キャプチャ・Whisper 推論の Infra 実装を追加する：

1. **パス検証 & アトミック保存（`src-tauri/src/infra/storage.rs`）**:
   * `config.json` 未存在時は安全な既定値（`AppConfig::default()`）で初期化する。
   * 設定・履歴ファイル（`config.json`, `history.json`）の保存前に親ディレクトリを `canonicalize` 検証してベースディレクトリ外への脱出を拒否し、保存対象パスが既存なら `symlink_metadata` でシンボリックリンクでないことを検証する。
   * ユーザーが指定する `.gguf` モデルおよび `voice-glossary.yaml` パスについて、`..` セグメント拒否と `canonicalize`・`symlink_metadata`・`is_file()` による実パス検証を実装する。
   * 同一ディレクトリ内の衝突しない一時ファイル（`.<name>.tmp.<pid>.<counter>`）作成 → 書き込み → `sync_all()` → `std::fs::rename` によるアトミック保存を実装する。
   * `history.json` は新しい順で最大 20 件を保持するリングバッファ更新ロジック（Infra I/O + Core の履歴管理）を実装する。
2. **辞書ファイル監視ホットリロード（`src-tauri/src/infra/glossary_watcher.rs`）**:
   * `notify` を用いて `voice-glossary.yaml` の更新を監視し、デバウンス後に再読み込みしてコールバック/チャネルへ通知する。
   * デバウンス時間・スケジューラは差し替え可能にし、テストで実時間を待たない構造にする。
   * 不正 YAML 時は直前の有効な辞書を保持し、エラーを通知する。
3. **音声録音アダプタ（`src-tauri/src/infra/audio_capture.rs`）**:
   * `AudioCapture` トレイトを定義し、`cpal` + `rubato` を用いた 16kHz / モノラル / f32 PCM へのリサンプリング録音実装と、入力デバイス列挙機能を提供する。
   * テスト用にモック `AudioCapture` を差し替え可能にする。
4. **Whisper GGUF 推論ワーカー（`src-tauri/src/infra/whisper_engine.rs`）**:
   * `WhisperEngine` トレイトを定義し、モデルロード・再読込・文字起こし（`translate: false`）および英語翻訳（`translate: true`）のインターフェースを提供する。
   * `whisper-rs` を用いた実推論ワーカーを実装する（Windows CUDA / macOS Metal を優先し、利用不可時は CPU へ自動フォールバック）。ネイティブ依存（`cmake` / `libclang` / CUDA SDK）がビルド環境にない環境や高速テスト向けに、既定オフの任意 Cargo feature `real-whisper`（サブ feature に `cuda` / `metal`）で実推論を切り替え可能とし、既定の `cargo test` が外部モデルや GPU なしで高速完走するように構成する（実装した構成を `docs/design/03_architecture.md` §6 ADR に簡潔に追記する）。

## 4. テスト要件（実時間を待たないこと）

* デバウンスやワーカー待機などの時間は外部注入可能にし、テストでは偽時計・短い値（数 ms）または直接イベント発火で検証する。
* **単体・セキュリティ・結合テスト（`src-tauri/tests/` またはモジュール内テスト）**:
  * **セキュリティテスト**: `..` を含むパストラバーサル、存在しないパス、保存先パス自体がシンボリックリンクである場合、ベースディレクトリ外を指すシンボリックリンク（OS 上作成可能な場合）を拒否すること。
  * **永続化テスト**: `config.json` 未存在時の既定初期化および `config.json` / `history.json` のアトミック保存（読み戻し整合性、21 件目追加時に 20 件に維持されること、既存ファイルのクリーン上書き）。
  * **辞書ホットリロードテスト**: 一時ディレクトリ上の `voice-glossary.yaml` 更新を検知して新しい辞書がロードされること、不正 YAML 時に既存辞書が壊れないこと。
  * **録音・推論トレイト結合テスト**: モック録音データとモック推論エンジンを使い、16kHz PCM 生成・文字起こし/英語翻訳パスの呼び出しが正しく機能すること（実マイク・実 GGUF を使うテストがあれば `#[ignore]` を付ける）。

## 5. 完了条件

* 実装中は変更したモジュールのみの軽量テスト（`-v` / `--nocapture` なし）を実行して確認する。
* 仕上げの完了ゲートとして、**`reifu hook verify`**（または `.reifu.jsonc` の `hooks.verify_command`）を **1 回だけ** 実行して全パスさせること（個別のフォーマッタ・Linter・全体テストを完了条件へ重複記載しない）。
* `crates/ju-core/clippy.toml` を含む静的解析・ビルド・既存テストがすべてパスすること。
* 修復時は 3 段階エスカレーション（各 Level 最大 3 回、計上限 9 回）を守り、テスト改ざんを禁止する。未解決で上限に達した場合のみ `BLOCKED_REPORT.md` を出力して終了する。
* 一時ファイルや不要な成果物を残さず、UTF-8（BOM なし）・LF で保存すること。

## 6. 完了時の出力

1. **変更ファイル一覧**: 作成・更新したファイルパスと責務の要約
2. **テスト・検証結果**: 実行したテストと `reifu hook verify` の結果（事実のみ）
3. **次フェーズへの引き継ぎ事項**: `storage`, `glossary_watcher`, `audio_capture`, `whisper_engine` の公開トレイト・シグネチャ、および Phase 3 のオーケストレータ接続時の注意点
