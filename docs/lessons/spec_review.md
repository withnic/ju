# 仕様・設計レビュー知見 — ju

## アーキテクチャ規約・機械検査

- `crates/ju-core/clippy.toml` と `lib.rs` → `clippy.toml` はワイルドカード（`*`）非対応のため禁止 API・マクロは完全修飾パスで列挙し、`lib.rs` 先頭に `#![deny(clippy::disallowed_methods, clippy::disallowed_types, clippy::disallowed_macros)]` を置く（`-D warnings` なしの `cargo clippy` でも境界違反を確実にエラー化するため）。

## セキュリティ境界

- HTTP エンドポイント URL 検証と送信クライアント → `url` クレートでパースして userinfo 拒否と `localhost` / `IpAddr::is_loopback()` 判定を行い、`reqwest` では `Policy::none()` でリダイレクトを無効化する（部分文字列判定による `127.0.0.1.evil.com` 偽装やリダイレクト経由の SSRF 迂回を防ぐため）。
- 設定・履歴・モデル・辞書ファイル I/O → 保存時は親ディレクトリ `canonicalize` に加えて既存対象パスの `symlink_metadata` でシンボリックリンク上書きを拒否し、衝突回避付き一時ファイル（`.tmp.<pid>.<counter>`）から `sync_all` 後に `rename` する（未作成ファイルや既存シンボリックリンク経由の境界外書き込みを防ぐため）。
- Tauri UI・診断ログ・Windows スタートアップ登録 → UI 描画は `textContent` と厳格 CSP（`default-src 'self'`）に限定し、`get_diagnostics` はホームパスをマスクして認識本文・URL 資格情報を除外し、Windows `HKCU\...\Run` 登録パスは二重引用符で囲む（XSS・情報漏洩・空白パス分割を防ぐため）。
- 保存した JSON から読んだ値をファイル名に使う場合（`stock.json` の `id` 等） → Tauri コマンドの引数だけでなく、Core の読み込み関数でも形式と重複を検査し、壊れたファイルは上書きせずエラーにする。付随ファイル（WAV 等）を書く前に JSON を読んで検査する（パストラバーサル・データ消失・孤立ファイルを防ぐため）。
- 音声などのバイナリを画面へ渡すコマンド → 読む前にメタデータで大きさの上限、読んだら先頭のマジックを検査し、`ipc::Response` で返す。CSP は `media-src 'self' blob:` だけ足す（巨大ファイルの読み込みと CSP の緩めすぎを防ぐため）。
- ユーザーが選ぶ書き出し先フォルダ → `validate_path_lexical` + 存在するディレクトリ・非シンボリックリンクを確かめ、`create_dir` で新規フォルダを作ってその中だけをフォルダ境界の `atomic_write_bytes` で書く（既存ファイルの上書きと境界外への書き込みを防ぐため）。
- 外部バイナリパス解決（`llama-server` 等） → ユーザー明示パスは `validate_existing_file_path` でシンボリックリンクを含め拒否し、未指定時の `PATH` 自動検出は Homebrew 等の配置を許容して `canonicalize` + `is_file()` で検証する（セキュリティ境界維持と実運用互換性の両立のため）。

## OS・子プロセス・非同期実行

- 常駐子プロセス管理（`llama-server` 等） → Windows の `canonicalize` `\\?\` 接頭辞は正規化して `Command` へ渡し、`stdout` は `Stdio::null()`・`stderr` は軽量スレッドで有界ドレインしてデッドロックを防ぎ、Tauri 常駐スレッドの `Arc` 保持で `Drop` が走らないため `MENU_QUIT` / `RunEvent::Exit` で明示終了する（パス認識失敗・パイプ詰まり・孤児プロセス残留を防ぐため）。
- パイプラインのスレッドと Tauri コマンドのスレッドの両方から更新される JSON ストア → 「読む → 変える → 保存」をストア内の 1 つの `Mutex` で丸ごと直列にする（自動処理と画面操作の同時実行で更新が失われるのを防ぐため）。
- パイプラインの付随処理（音声の保存など、失敗しても出力を止めないもの） → 失敗は専用の欄に残して診断情報で見せ、状態を `Error` にせず、バッジに出る `last_error` にも入れない。`append_history` の失敗は `Err` で抜けるので、「履歴の成否によらず」行う処理はその前に置く（エラー表示の誤りと処理の取りこぼしを防ぐため）。
- 同期調停（`Orchestrator`）からの HTTP 通信 → `reqwest::blocking`（Tokio ランタイム上のドロップでパニックする）を使わず、モジュール内トレイトで抽象化した上で非同期 `reqwest::Client` を既存ランタイム外または専用スレッド経由で実行する（テスト差し替え性とランタイム安全性を両立するため）。

## ドメインルール・互換性

- `AppConfig` 構造体とモード未一致時 → `AppConfig` 全体に `#[serde(default)]` を付与し、アクティブアプリが `app_modes` に一致しない場合の既定挙動と `mode_behaviors` の空/重複 `mode_name` 禁止を明記する（設定スキーマ拡張時の既存 `config.json` 互換性と決定的な動作を保つため）。
- `VoiceGlossary` 置換と無効モード → `alias_modes` 優先・未記載時のみ `context_only` を参照し、単一パス最長一致で置換する。`disabled == true` のモードは推論・後処理・出力・履歴保存をすべてスキップして `Idle` へ戻す（二重置換と不要な推論・誤出力を防ぐため）。

- 時刻からファイル名・フォルダ名を作る場合 → `Clock::now_ms()` を Infra で取り、UTC の暦への変換は Core の純粋関数にし、2 つ目の機能が使うときに `shared/clock.rs` へ移す（偽の時計で決定的にテストし、機能どうしの import を避けるため）。
- 同じ秒の衝突に `-1`・`-2` を付けた世代ファイル（辞書のバックアップ等） → 残す・消すは名前から読んだ（時刻, 番号）の順で決め、形に合わないファイルとシンボリックリンクは消さない（文字列順では `Z-1.yaml` が `Z.yaml` より前になるため）。
- 共通辞書 `voice-glossary.yaml` の編集 → 同じ `term` の要素が複数ありうる前提で追加先（最初の要素）と削除範囲（全要素）を決め、モード名 `global` は拒否する（実データに重複があり、`alias_modes` の `global` と紛れるため）。
- 起動時にだけ走る処理（期限切れの削除など） → `Orchestrator` のメソッドにまとめて `lib.rs` からは呼ぶだけにする（Tauri のセットアップは結合テストで回せないため）。
- 設定画面で 1 つしか持てない行ごとの非同期操作（再生等） → 古い応答を番号で捨て、描き直しとタブ切り替えで止める（連打の重複と止められない状態を防ぐため）。
- 設定画面の履歴表示 → 履歴の更新を知らせるイベントはなく、タブを開いたときと「更新」ボタンで読み直す仕組みなので、仕様で「既存の更新イベント」を前提にしない。

## ビルド・フェーズ分割

- Core だけを変えるフェーズで `ju-core` の公開構造体（`TranscriptionRecord` 等）に項目を足す場合 → `src-tauri` の構造体リテラル（`orchestrator.rs`・既存の結合テスト）へのコンパイル修正を許可範囲に明記する（`reifu hook verify` はワークスペース全体をビルドするため）。

- `whisper-rs` と `tauri` v2 の段階導入 → `whisper-rs` は既定オフの任意 Cargo feature `real-whisper` とし、`src-tauri` への `tauri` クレート導入は Phase 4 まで遅延させる（`cmake`/`libclang`/GPU SDK 不在環境や 30m ステップ制限内で Phase 1〜3 の高速検証を維持するため）。
