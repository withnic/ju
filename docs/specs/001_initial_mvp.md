# 001_initial_mvp — ju 初回 MVP 受け入れチェックリスト

参照正本:
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`

## Phase 1: Core 基盤・縦割り純粋ロジック・依存境界検査

- [x] Cargo workspace（`Cargo.toml`：`crates/ju-core`, `src-tauri`）と `ui/` の最小骨格が構築され、`cargo check --workspace` が通ること（`src-tauri` の `tauri` 依存は Phase 4 で追加）
- [x] `crates/ju-core/clippy.toml` に完全修飾パスで禁止対象を定義し、`lib.rs` の `#![deny(clippy::disallowed_methods, clippy::disallowed_types, clippy::disallowed_macros)]` により `std::fs`, `std::process::Command`, `std::net`, `std::io::stdout`, `std::time::SystemTime::now`, `std::thread::sleep`, `println!` 等の利用が `cargo clippy --all-targets` でエラー化されること
- [x] `AppConfig`（`#[serde(default)]`、`startup_enabled` / `default_output_destination` 含む）、`ModeBehavior`, `VoiceGlossary`（`alias = "hex_modes"` 互換）, `GlossaryTerm`, `AliasModeTarget`, `AudioMetadata`, `EndpointPayload`, `TranscriptionRecord` が定義されていること
- [x] `voice-glossary.yaml` のパース、アクティブアプリ名から `app_modes` の決定的モード解決、未一致時の既定挙動フォールバック、および不正 YAML 時のエラー返却が動作すること
- [x] 辞書置換で単一パス最長一致により二重置換を防ぎつつ、`alias_modes` の `global` / 一致モード適用・`[]` 除外・`context_only: true` かつ対象モード未記載時の非置換が動作すること
- [x] フィラー語除外フィルタで文頭・文中・単独発話のフィラーが除外され、除外後空文字（または空白のみ）の場合に出力スキップ判定できること
- [x] モード別の出力形式（`JapaneseOnly`, `EnglishTranslationOnly`, `BilingualJaEn` テンプレート展開、末尾句点 `。` 除去、前後空白トリム）および `disabled: true` モードのスキップ判定が正しく動作すること
- [x] 16kHz モノラル PCM から `duration_ms`, `rms_db`, `normalized_volume` (`0.0..=1.0`), `estimated_emotion` の算出および無音・最小発話時間未満スキップ・`NaN`/`Inf` ガードが動作すること
- [x] `wsl_terminal_processes` と `msrdc.exe` / macOS / `paste_shortcut_override` に応じたペーストショートカット解決および `EndpointPayload` 生成が動作すること
- [x] URL（`url` クレートによる偽装ホスト `http://127.0.0.1.evil.com` や userinfo 付き URL、`file://` 等の拒否）・数値境界・空ホットキー・空/重複 `mode_name`・パス（NUL バイト・`..` 遡上拒否）のバリデーションが単体テストで検証されていること

## Phase 2: Infra 永続化・音声録音・Whisper GGUF 推論

- [x] 設定・履歴の読み書き（`config.json` 未存在時の既定値初期化含む）およびモデル/辞書パス指定時に親ディレクトリ/実パスの `canonicalize`・`symlink_metadata` 検証が行われ、パストラバーサル（`..`・シンボリックリンク境界外・保存先シンボリックリンク）が拒否されること
- [x] `config.json` および `history.json`（最大 20 件リング保持・21 件目以降切り詰め）の保存が同一ディレクトリ内一時ファイル（`.tmp.<pid>.<counter>`）書き込み → `sync_all()` → `rename` のアトミック処理で行われること
- [x] `notify` による `voice-glossary.yaml` の更新検知・ホットリロードが動作し、不正 YAML 時は直前の有効な辞書を保持してエラー通知すること（テスト時は短い/モックのデバウンスで検証）
- [x] `cpal` + `rubato` を用いた 16kHz / モノラル / f32 PCM 録音アダプタがトレイト経由で実装され、デバイス一覧取得・録音開始/停止ができること
- [x] `whisper-rs` による GGUF モデルロード・メモリ/VRAM 常駐・再読込・文字起こし/英語翻訳パス（CUDA / Metal / CPU 自動切替フォールバック）がトレイト経由かつ任意 feature `real-whisper`（既定オフ）で実装され、既定 `cargo test` が外部モデルやネイティブビルド依存なしで完走すること

## Phase 3: OS ネイティブ連携・HTTP エンドポイント・パイプライン統合

- [x] Windows（`GetForegroundWindow` 等によるプロセス名取得、WSL ターミナル判定による `Ctrl+Shift+V` / `Ctrl+V` 自動切替、二重引用符付き `HKCU` スタートアップ登録）および macOS（`NSWorkspace` によるアプリ名取得、`Cmd+V`、アクセシビリティ権限不足時の明示エラー判定）のアダプタが実装されていること
- [x] 貼り付け前のクリップボード内容を退避し、ペースト送出後に設定遅延（既定 `150ms`）後に復元する処理が差し替え可能なタイマーで実装されていること
- [x] `global-hotkey` を用いた長押し録音（`Hold`）およびトグル録音（`Toggle`）の制御が動作すること
- [x] `reqwest` (`rustls-tls`) + `tokio` による HTTP エンドポイント非同期 JSON POST クライアントが実装され、リダイレクト無効（`Policy::none()`）・既定ループバック限定（`allow_external_endpoints: true` 時のみ外部許可）・失敗/タイムアウト時もペーストや常駐動作を止めないこと
- [x] 録音 → 無音/短時間/無効モード（`disabled: true`）判定 → 推論 → Core 後処理 → アクティブウィンドウペースト / 非同期 HTTP POST → 履歴保存を調停するオーケストレータが実装され、モックを用いた結合テストが実時間待機なしでパスすること

## Phase 4: Tauri v2 UI・トレイ常駐・結合シナリオ完走

- [ ] システムトレイアイコンおよび常駐メニュー（設定を開く / モデル再読込 / 履歴 / 終了）が動作し、設定ウィンドウを閉じても常駐が継続すること
- [ ] Windows スタートアップ登録の有効化/無効化がユーザー領域（`HKCU`）で動作すること
- [ ] 画面端の非フォーカス最前面状態バッジに「待機 / 録音中 / 認識中 / エラー」と録音経過秒数が表示されること
- [ ] Tauri v2 設定画面（Vanilla HTML/CSS/JS、`textContent` による XSS 防止、厳格 CSP・最小 capabilities）からマイク選択、GGUF モデルパス指定＆再読込、ホットキー/トリガー設定、モード別ルール設定、直近履歴 20 件ワンクリックコピー、個人情報/ホームパス/認識本文をマスクした診断ログワンクリックコピーが行えること
- [ ] モック推論・モック OS/HTTP アダプタ・偽の時計を用いた結合シナリオテスト（日本語のみ、英語翻訳、日英同時出力、WSL ペースト切替、無音/無効モードスキップ、不正設定保存時のエラー返却と既存設定保護、エラー通知）がすべてパスすること
- [ ] `reifu hook verify` がエラー 0 で完了し、不要な成果物や `BLOCKED_REPORT.md` が存在しないこと
