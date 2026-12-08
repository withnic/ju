# 仕様・設計レビュー知見 — ju

## アーキテクチャ規約・機械検査

- `crates/ju-core/clippy.toml` と `lib.rs` → `clippy.toml` はワイルドカード（`*`）非対応のため禁止 API・マクロは完全修飾パスで列挙し、`lib.rs` 先頭に `#![deny(clippy::disallowed_methods, clippy::disallowed_types, clippy::disallowed_macros)]` を置く（`-D warnings` なしの `cargo clippy` でも境界違反を確実にエラー化するため）。

## セキュリティ境界

- HTTP エンドポイント URL 検証と送信クライアント → `url` クレートでパースして userinfo 拒否と `localhost` / `IpAddr::is_loopback()` 判定を行い、`reqwest` では `Policy::none()` でリダイレクトを無効化する（部分文字列判定による `127.0.0.1.evil.com` 偽装やリダイレクト経由の SSRF 迂回を防ぐため）。
- 設定・履歴・モデル・辞書ファイル I/O → 保存時は親ディレクトリ `canonicalize` に加えて既存対象パスの `symlink_metadata` でシンボリックリンク上書きを拒否し、衝突回避付き一時ファイル（`.tmp.<pid>.<counter>`）から `sync_all` 後に `rename` する（未作成ファイルや既存シンボリックリンク経由の境界外書き込みを防ぐため）。
- Tauri UI・診断ログ・Windows スタートアップ登録 → UI 描画は `textContent` と厳格 CSP（`default-src 'self'`）に限定し、`get_diagnostics` はホームパスをマスクして認識本文・URL 資格情報を除外し、Windows `HKCU\...\Run` 登録パスは二重引用符で囲む（XSS・情報漏洩・空白パス分割を防ぐため）。
- 外部バイナリパス解決（`llama-server` 等） → ユーザー明示パスは `validate_existing_file_path` でシンボリックリンクを含め拒否し、未指定時の `PATH` 自動検出は Homebrew 等の配置を許容して `canonicalize` + `is_file()` で検証する（セキュリティ境界維持と実運用互換性の両立のため）。

## OS・子プロセス・非同期実行

- 常駐子プロセス管理（`llama-server` 等） → Windows の `canonicalize` `\\?\` 接頭辞は正規化して `Command` へ渡し、`stdout` は `Stdio::null()`・`stderr` は軽量スレッドで有界ドレインしてデッドロックを防ぎ、Tauri 常駐スレッドの `Arc` 保持で `Drop` が走らないため `MENU_QUIT` / `RunEvent::Exit` で明示終了する（パス認識失敗・パイプ詰まり・孤児プロセス残留を防ぐため）。
- 同期調停（`Orchestrator`）からの HTTP 通信 → `reqwest::blocking`（Tokio ランタイム上のドロップでパニックする）を使わず、モジュール内トレイトで抽象化した上で非同期 `reqwest::Client` を既存ランタイム外または専用スレッド経由で実行する（テスト差し替え性とランタイム安全性を両立するため）。

## ドメインルール・互換性

- `AppConfig` 構造体とモード未一致時 → `AppConfig` 全体に `#[serde(default)]` を付与し、アクティブアプリが `app_modes` に一致しない場合の既定挙動と `mode_behaviors` の空/重複 `mode_name` 禁止を明記する（設定スキーマ拡張時の既存 `config.json` 互換性と決定的な動作を保つため）。
- `VoiceGlossary` 置換と無効モード → `alias_modes` 優先・未記載時のみ `context_only` を参照し、単一パス最長一致で置換する。`disabled == true` のモードは推論・後処理・出力・履歴保存をすべてスキップして `Idle` へ戻す（二重置換と不要な推論・誤出力を防ぐため）。

## ビルド・フェーズ分割

- `whisper-rs` と `tauri` v2 の段階導入 → `whisper-rs` は既定オフの任意 Cargo feature `real-whisper` とし、`src-tauri` への `tauri` クレート導入は Phase 4 まで遅延させる（`cmake`/`libclang`/GPU SDK 不在環境や 30m ステップ制限内で Phase 1〜3 の高速検証を維持するため）。
