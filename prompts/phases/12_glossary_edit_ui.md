# Phase 12: 辞書の編集 — アプリの候補、Tauri コマンドと辞書タブの UI

* **レビュー**: full（Windows の `EnumWindows` の FFI を含むため）
* **テスト**: small

## 1. 参照ドキュメント（関係する箇所だけ読む）

* `CORE.md`
* `docs/specs/005_glossary_and_app_modes_editing.md`（§3.4〜§3.6、§5 の T10〜T12）
* 起点ファイル: Phase 11 の `Orchestrator` の辞書の編集用メソッド、`src-tauri/src/infra/os_adapter.rs`（`OsAdapter`・`windows_foreground_app_name`・`MockOsAdapter`）、`src-tauri/src/infra/orchestrator.rs`（`start_recording`）、`src-tauri/src/presentation/commands.rs`、`src-tauri/src/lib.rs`（`invoke_handler`）、`ui/index.html` の `tab-glossary-output`・`ui/app.js`・`ui/styles.css`

## 2. 今回の実装タスク

0. **アプリの候補（Infra）**:
   * `OsAdapter` に `list_window_apps(&self) -> JuResult<Vec<String>>` を足す（Windows は spec 005 §3.4。`EnumWindows` に必要な `windows` クレートの feature が足りなければ足す。macOS は空。`MockOsAdapter` は設定した一覧）。
   * `Orchestrator`: `start_recording` で取った前面のアプリ名を、メモリに新しい順・最大 20 件（定数）で持つ（重複は先頭へ移す。空の名前は入れない）。`recent_apps()`、`app_candidates() -> AppCandidates { recent, windows }`（`list_window_apps` の失敗は `windows` を空にして返す）。

1. **Tauri コマンド**（`AppController` 経由、既存のコマンドと同じ形）:
   * `list_glossary_terms() -> Vec<TermView>`（`{ term, aliases, context_only }`）と `list_glossary_modes() -> Vec<ModeView>`（`{ name, apps: [{ name, maybe_unmatched: bool }] }`。`maybe_unmatched` は Windows のときだけ `looks_like_display_name`）
   * `check_glossary_aliases(aliases) -> Vec<String>`（注意の文）、`add_glossary_term(term, aliases, context_only, note) -> EditResultView`（`{ warnings, merged_into_existing }`）、`remove_glossary_term(term)`、`remove_glossary_alias(term, alias)`
   * `add_glossary_mode(name)`、`remove_glossary_mode(name) -> EditResultView`、`add_app_to_mode(mode, app) -> EditResultView`、`remove_app_from_mode(mode, app)`、`get_app_candidates() -> { recent, windows }`
   * 入力は Presentation で空でないことだけを確かめ、詳しい検証は Core に任せる。
   * `get_diagnostics` に `last_glossary_error()`（`mask_sensitive_text` でマスク）を足す。辞書の中身は含めない。

2. **UI（辞書・後処理・出力タブ）**: spec 005 §3.5 のとおり「語を追加」「語の一覧」「モードとアプリ」の節を足す。保存の後は語の一覧・モードの一覧・既存の辞書の概要（`glossary-summary-text`・`glossary-modes-list`）を読み直す。動的テキストは `textContent` だけで描画し、既存の入力要素の ID は変えない。結果は `setFeedback` で出す。

## 3. このフェーズで書くテスト（`src-tauri/tests/phase12_glossary_ui.rs`、`AppController` 経由、一時ディレクトリ・モックの OS アダプタ）

* T10 `app_candidates_recent_and_windows`（モックの録音を 21 回以上・同じアプリを繰り返して始め、新しい順・最大 20 件・重複は先頭へ移ること。モックの開いているウィンドウの一覧が出ること）
* T11 `glossary_commands_roundtrip`（語の追加・注意・一覧・削除（同じ表記が複数の語）、モードとアプリの追加・削除・`maybe_unmatched`、候補、空の入力の拒否、診断情報に辞書の中身が出ないこと）
* T12 は手動確認。完了報告に手順を書く。

## 4. テストの回し方

* 実装中は `cargo test -p ju --test phase12_glossary_ui` だけを回す。UI の動きは自動テストにしない。

## 5. 完了条件

* T10・T11 が通ること。テストがすべて通ったら、`docs/specs/005_glossary_and_app_modes_editing.md` の Core・Infra / 結合の受け入れ基準のチェックを更新する（手動確認の項目は未チェックのまま）。
* これはフェーズ計画の最後のフェーズなので、仕上げに **`reifu hook verify`** を **1 回だけ** 実行して全体を全パスさせること。
* 既存のタブ（モード別ルールを含む）の動きを壊さないこと。
* `BLOCKED_REPORT.md` が生成されていないこと。修復時は 3 段階エスカレーションを守り、テスト改ざんを禁止する。
* UTF-8（BOM なし）・LF で保存し、一時ファイルを残さないこと。

## 6. 完了時の出力

1. 変更ファイル一覧と責務の要約
2. 実行したテストと `reifu hook verify` の結果（事実のみ）
3. 手動確認の手順（T12）: 辞書タブで語を足す → その誤認識を話して置き換わることを確かめる → 「候補を読み込む」から `Code.exe` をモードに足し、VS Code で話してそのモードの置き換えが効くことを確かめる → 保存した辞書を Claude Code の新しいセッションと `uv run toranomaki configure` で読めることを確かめる
