# 001_initial_mvp — ju 初回 MVP 受け入れチェックリスト

参照正本:
* `docs/design/01_project_overview.md`
* `docs/design/02_data_modeling.md`
* `docs/design/03_architecture.md`
* `docs/design/04_architecture_rules.md`

## Phase 1: Core 基盤・縦割り純粋ロジック・依存境界検査

- [ ] Cargo workspace（`Cargo.toml`：`crates/ju-core`, `src-tauri`）と `ui/` の最小骨格が構築され、`cargo check --workspace` が通ること
- [ ] `crates/ju-core/clippy.toml` により、`ju-core` 内での `std::fs`, `std::process::Command`, `std::net`, `std::io::stdout`, `std::time::SystemTime::now`, `std::thread::sleep`, `println!` 等の直接利用が禁止され、`cargo clippy` で検査されること
- [ ] `AppConfig`, `ModeBehavior`, `VoiceGlossary`（`alias = "hex_modes"` 互換）, `GlossaryTerm`, `AliasModeTarget`, `AudioMetadata`, `EndpointPayload`, `TranscriptionRecord` が定義されていること
- [ ] `voice-glossary.yaml` のパースおよびアクティブアプリ名から `app_modes` を決定的に解決できること
- [ ] 辞書置換で `global` および一致モードの `aliases` のみ置換され、`context_only: true` かつ対象モード未指定または `[]` の語が機械置換されないこと
- [ ] フィラー語除外フィルタで文頭・文中・単独発話のフィラーが除外されること
- [ ] モード別の出力形式（`JapaneseOnly`, `EnglishTranslationOnly`, `BilingualJaEn` テンプレート展開、末尾句点 `。` 除去、前後空白トリム）が正しく動作すること
- [ ] 16kHz モノラル PCM から `duration_ms`, `rms_db`, `normalized_volume` (`0.0..=1.0`), `estimated_emotion` の算出および無音・最小発話時間未満スキップ判定が動作すること
- [ ] `wsl_terminal_processes` と `msrdc.exe` / macOS / `paste_shortcut_override` に応じたペーストショートカット解決および `EndpointPayload` 生成が動作すること
- [ ] URL・数値境界・パス（`..` 遡上拒否）のバリデーションが単体テストで検証されていること

## Phase 2: Infra 永続化・音声録音・Whisper GGUF 推論

- [ ] 設定・履歴の読み書きおよびモデル/辞書パス指定時に `canonicalize` 検証が行われ、パストラバーサル（`..`・シンボリックリンク境界外）が拒否されること
- [ ] `config.json` および `history.json`（最大 20 件リング保持）の保存が同一ディレクトリ内一時ファイル書き込み → `sync_all()` → `rename` のアトミック処理で行われること
- [ ] `notify` による `voice-glossary.yaml` の更新検知・ホットリロードが動作すること（テスト時は短い/モックのデバウンスで検証）
- [ ] `cpal` + `rubato` を用いた 16kHz / モノラル / f32 PCM 録音アダプタがトレイト経由で実装され、デバイス一覧取得・録音開始/停止ができること
- [ ] `whisper-rs` による GGUF モデルロード・メモリ/VRAM 常駐・再読込・文字起こし/英語翻訳パス（CUDA / Metal / CPU 自動切替フォールバック）がトレイト経由で実装され、モック推論と差し替え可能であること

## Phase 3: OS ネイティブ連携・HTTP エンドポイント・パイプライン統合

- [ ] Windows（`GetForegroundWindow` 等によるプロセス名取得、WSL ターミナル判定による `Ctrl+Shift+V` / `Ctrl+V` 自動切替）および macOS（`NSWorkspace` によるアプリ名取得、`Cmd+V`、アクセシビリティ権限判定）のアダプタが実装されていること
- [ ] 貼り付け前のクリップボード内容を退避し、ペースト送出後に設定遅延（既定 `150ms`）後に復元する処理が差し替え可能なタイマーで実装されていること
- [ ] `global-hotkey` を用いた長押し録音（`Hold`）およびトグル録音（`Toggle`）の制御が動作すること
- [ ] `reqwest` (`rustls-tls`) + `tokio` による HTTP エンドポイント非同期 JSON POST クライアントが実装され、既定でループバック（`127.0.0.1` / `localhost` / `[::1]`）のみ許可し、外部ホストは `allow_external_endpoints: true` 時のみ許可されること
- [ ] 録音 → 無音/短時間判定 → 推論 → Core 後処理 → アクティブウィンドウペースト / 非同期 HTTP POST → 履歴保存を調停するオーケストレータが実装され、モックを用いた結合テストが実時間待機なしでパスすること

## Phase 4: Tauri v2 UI・トレイ常駐・結合シナリオ完走

- [ ] システムトレイアイコンおよび常駐メニュー（設定を開く / モデル再読込 / 履歴 / 終了）が動作し、設定ウィンドウを閉じても常駐が継続すること
- [ ] Windows スタートアップ登録の有効化/無効化がユーザー領域（`HKCU`）で動作すること
- [ ] 画面端の非フォーカス最前面状態バッジに「待機 / 録音中 / 認識中 / エラー」と録音経過秒数が表示されること
- [ ] Tauri v2 設定画面（Vanilla HTML/CSS/JS）からマイク選択、GGUF モデルパス指定＆再読込、ホットキー/トリガー設定、モード別ルール設定、直近履歴 20 件ワンクリックコピー、診断ログワンクリックコピーが行えること
- [ ] モック推論・モック OS/HTTP アダプタ・偽の時計を用いた結合シナリオテスト（日本語のみ、英語翻訳、日英同時出力、WSL ペースト切替、無音スキップ、エラー通知）がすべてパスすること
- [ ] `reifu hook verify` がエラー 0 で完了し、不要な成果物や `BLOCKED_REPORT.md` が存在しないこと
