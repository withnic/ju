# Phase 11: 辞書の編集 — Core（YAML の書き換えと検証）と Infra（保存・アプリの候補）

* **レビュー**: full（固定）
* **テスト**: small

## 1. 参照ドキュメント（関係する箇所だけ読む）

* `CORE.md`
* `docs/specs/005_glossary_and_app_modes_editing.md`（§3.1〜§3.4・§3.6、§5 の T1〜T10）
* `docs/adr/003_edit_shared_glossary_in_place.md`
* `docs/design/02_data_modeling.md`（Toranomaki 辞書置換・アプリグループ / モードの行、§2.2 の `voice-glossary.yaml`）
* 起点ファイル: `crates/ju-core/src/features/glossary/{model.rs, service.rs}`、`src-tauri/src/infra/storage.rs`、`src-tauri/src/infra/os_adapter.rs`（`OsAdapter`・`active_app_name`・モック）、`src-tauri/src/infra/orchestrator.rs`（`start_recording`・`update_glossary`）、`src-tauri/src/lib.rs`（辞書の読み込み）

## 2. 今回の実装タスク

1. **Core（`crates/ju-core/src/features/glossary/edit.rs`、`glossary/mod.rs` に登録。純粋関数）**:
   * `GlossaryDocument`（`header: String` と `doc: serde_yaml::Value`）と `parse_glossary_document(text) -> JuResult<GlossaryDocument>`（BOM を除き、最初のキーより前のコメント行と空行を `header` に切り出す。空の文書は空のマッピング）、`render_glossary_document(&GlossaryDocument) -> JuResult<String>`（`header` + `serde_yaml::to_string`、LF。結果を `parse_glossary_yaml` で読み直して通らなければ `GlossaryParseError`）。
   * 検証: `validate_glossary_text(field, value, max_chars)`（トリム、制御文字なし、長さ）。表記・別名・モード名・アプリ名は 1〜100 文字、メモは 0〜500 文字。
   * `add_term(doc, term, aliases, context_only, note) -> JuResult<EditOutcome>`: spec 005 §3.1・§3.2 のとおり。既存の語には新しい別名だけを足す（文字列だけの語・文字列の `aliases` はマッピング・リストに置き換える）。知らないキー・`alias_modes`・並びは残す。`EditOutcome { warnings: Vec<String>, merged_into_existing: bool }`。
   * `alias_collisions(doc, aliases) -> Vec<(String, String)>`（部分一致の注意。`add_term` の前に UI が問い合わせる）
   * `remove_term(doc, term)`、`remove_alias(doc, term, alias)`（別名がなくなった語は残す）
   * `mode_key(doc) -> JuResult<&'static str>`（`hex_modes` / `app_modes` / 両方はエラー / どちらもなければ `hex_modes`）、`add_mode(doc, name)`、`remove_mode(doc, name, behavior_mode_names: &[String]) -> JuResult<EditOutcome>`（`alias_modes` の参照で拒否、`mode_behaviors` に同じ名前があれば注意）、`add_app_to_mode(doc, mode, app) -> JuResult<EditOutcome>`（大小文字を区別しない重複は飛ばす、ほかのモードとの重なりで注意）、`remove_app_from_mode(doc, mode, app)`
   * `looks_like_display_name(app) -> bool`（`.exe` で終わらない。Windows の表示でだけ使う）
   * `backup_file_name(now_ms, seq) -> String`（`voice-glossary-YYYYMMDD-HHMMSSZ.yaml`、`seq > 0` なら `-<seq>` を付ける。暦の計算は Phase 8 の関数を使う）

2. **Infra（`src-tauri/src/infra/glossary_editor.rs`、`infra/mod.rs` に登録）**:
   * `GlossaryEditor::new(backup_dir)` と、内部の `Mutex<()>`。
   * `edit(&self, glossary_path: &str, now_ms, f: impl FnOnce(&mut GlossaryDocument) -> JuResult<EditOutcome>) -> JuResult<(VoiceGlossary, EditOutcome)>`: パスが空なら `ValidationError`（「辞書ファイルを設定してください」）。`validate_existing_file_path` → 読む → `parse_glossary_document` → `f` → `render_glossary_document` → 書く直前に読み直して違えば `ValidationError`（「辞書がほかで更新されました。読み直してから、もう一度保存してください」）→ 元のバイト列を `backup_dir` に `atomic_write_bytes` で書き（同名があれば `seq` を進める）、`voice-glossary-*.yaml` の新しい 3 個だけを残す → 辞書の親フォルダを境界に `atomic_write_bytes` で置き換える → 書いた内容を `parse_glossary_yaml` した `VoiceGlossary` を返す。バックアップに失敗したら書かない。
   * テストで「読んでから書くまでの変更」を起こせるよう、読み直しの前に呼ぶフックを差し替えられるようにする（`#[cfg(test)]` に限らず、結合テストから使える形で。本番は何もしない）。
   * `OsAdapter` に `list_window_apps(&self) -> JuResult<Vec<String>>` を足す（Windows は spec 005 §3.4。macOS は空。モックは設定した一覧）。
   * `Orchestrator`: `start_recording` で取った前面のアプリ名を、メモリに新しい順・最大 20 件（定数）で持つ。`recent_apps()`、`app_candidates() -> AppCandidates { recent, windows }`、辞書の編集を `GlossaryEditor` に渡して成功したら `update_glossary` で反映するメソッド（`add_glossary_term`・`check_alias_collisions`・`remove_glossary_term`・`remove_glossary_alias`・`add_glossary_mode`・`remove_glossary_mode`・`add_app_to_mode`・`remove_app_from_mode`）、`last_glossary_error()`。バックアップ先はアプリのデータフォルダの `glossary_backups/`。

## 3. このフェーズで書くテスト

* Core（`edit.rs` の `#[cfg(test)]`）: T1 `add_term_new` / `add_aliases_to_existing` / `add_to_string_only_term` / `preserves_unknown_keys_and_order`、T2 `validate_*` / `substring_collision_warnings`、T3 `remove_*` / `mode_*` / `app_*`、T4 `mode_key_hex_or_app_modes`、T5 `header_comments_kept` / `special_characters_roundtrip`（`:`・`#`・`"`・`true`・`- `・先頭の空白を含む入力）
* 結合（`src-tauri/tests/phase11_glossary_edit.rs`、一時ディレクトリ・モックの OS アダプタ・偽の時計）: T6 `add_term_updates_file_and_glossary` / `mode_edit_updates_file`、T7 `backups_keep_latest_three`、T8 `concurrent_change_aborts_save`（ファイルが変わらないこと）、T9 `rejects_unset_missing_symlink_and_broken_yaml`（シンボリックリンクは作れる環境だけ）、T10 `app_candidates_recent_and_windows`

## 4. テストの回し方

* 実装中は `cargo test -p ju-core glossary` と `cargo test -p ju --test phase11_glossary_edit`（`-v` / `--nocapture` なし）だけを回す。

## 5. 完了条件

* T1〜T10 が通ること。既存の辞書の読み込み・置換のテストを壊さないこと。Core に I/O を書かないこと。
* 仕上げに **`reifu hook verify`** を **1 回だけ** 実行して全パスさせること。
* `BLOCKED_REPORT.md` が生成されていないこと。修復時は 3 段階エスカレーションを守り、テスト改ざんを禁止する。
* UTF-8（BOM なし）・LF で保存し、一時ファイルを残さないこと。

## 6. 完了時の出力

1. 変更ファイル一覧と責務の要約
2. 実行したテストと `reifu hook verify` の結果（事実のみ）
3. `docs/specs/005_glossary_and_app_modes_editing.md` の Core・Infra / 結合の受け入れ基準のうち満たしたもの
