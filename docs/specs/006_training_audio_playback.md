# 006_training_audio_playback — 学習データタブの音声の再生仕様書

参照正本:
* `docs/specs/004_training_data_stock.md`（§3.4・§3.6・§3.7）
* `docs/design/03_architecture.md`（§4 セキュリティ境界）

## 1. 背景・目的

学習データタブの「直近 24 時間の発話」では、認識した文言は見えるが音声を聞けない。そのため、録音が途切れていないか・雑音が多くないかが分からず、その発話を学習データに使ってよいか判断できない。ログとストックの各行で、保存した音声をその場で再生できるようにする。

## 2. スコープ

### In-Scope

1. **ログの再生**: 「直近 24 時間の発話」の各行に「再生」ボタンを付け、`utterance_log/audio/<id>.wav` を再生する。音声を保存していない行（`has_audio == false`）はボタンを無効にする。
2. **ストックの再生**: ストックの一覧の各行にも「再生」ボタンを付け、`training_stock/audio/<id>.wav` を再生する。
3. **停止**: 再生中のボタンは「停止」に変わり、押すと止まる。ほかの行の再生を始めたら、前の再生は止める。

### Out-of-Scope

* 再生位置の操作（シーク）・音量・再生速度の調整、波形の表示。
* 音声の切り取り・編集。
* 履歴タブの再生（履歴は音声を持たない）。
* ネイティブの再生処理（Rust 側でスピーカーへ出す処理）。

## 3. 詳細仕様

### 3.1 音声の読み込み（Infra）

* `TrainingStore::read_audio(&self, source: AudioSource, id: &str) -> JuResult<Vec<u8>>`。`AudioSource` は `Log`（`utterance_log`）と `Stock`（`training_stock`）。
* 読む前に `validate_utterance_id` で `id` を検査する。`validate_existing_file_within_base` で境界とシンボリックリンクを検査してから読む（既存の `read_wav` と同じ検査。`read_wav` はエクスポートでも使うので、大きさの検査は `read_audio` 側に足す）。`TrainingStore` の `Mutex` の中で読む（掃除・削除と同時に起きても、読みかけのファイルを消さないため）。
* ファイルがなければ（`symlink_metadata` が `NotFound`）`ValidationError`（「音声がありません」）。ログの期限切れの掃除で消えた直後に押された場合もこれになる。ファイル自体がシンボリックリンクなら拒否する（`ValidationError`）。
* 大きさの上限は、30 秒（`MAX_TRAINABLE_MS`）の 16kHz・16bit・モノラルの WAV（約 0.94 MiB）に余裕を持たせた 2 MiB（`MAX_PLAYBACK_WAV_BYTES` などの名前の付いた定数）。**読み込む前に** 検査済みのパスのメタデータの長さで確かめ、上限を超えたら読まずに `ValidationError`（手で置き換えた巨大なファイルをメモリへ読まないため）。上限ちょうどは通す。
* 読んだバイト列が 12 バイト未満か、先頭 4 バイトが `RIFF`・8〜11 バイト目が `WAVE` でなければ `ValidationError`（手で置き換えられたファイルを画面へ渡さないため）。
* エラーの文言には絶対パスを入れない（画面の `setFeedback` に出るため）。

### 3.2 Tauri コマンド（Presentation）

* 中身は `AppController::get_training_audio(&self, source: &str, id: &str) -> JuResult<Vec<u8>>` に置く。`source` は `"log"` か `"stock"`（大文字小文字も含めて完全一致。それ以外は `ValidationError`）。`id` は `validate_utterance_id` を通してから `Orchestrator::training_audio` へ渡す。
* Tauri コマンドは `get_training_audio(source: String, id: String) -> Result<tauri::ipc::Response, String>`（既存のコマンドと同じくエラーは文字列）。WAV のバイト列を `tauri::ipc::Response::new(bytes)` でそのまま返す（JSON の数値配列や Base64 にしない）。UI の `invoke` は `ArrayBuffer` を受け取る。
* ログの読み込み（`get_training_log`）では、音声がある行だけ再生できるよう、既存の `LogItemView` に `has_audio: bool`（`UtteranceLogEntry::has_audio` をそのまま）を足す。ストックは音声がある発話しか入らない（004 §3.6）ので、ストックの表示用の型は変えず、ストックの行の「再生」は常に有効にする。

### 3.3 UI（学習データタブ）

* ログの各行とストックの各行に「再生」ボタンを足す。押すと `get_training_audio` を呼び、受け取った `ArrayBuffer` から `Blob`（`audio/wav`）と `URL.createObjectURL` を作り、1 つだけ持つ `Audio` で再生する。
* 再生が終わったとき・停止したとき・別の行を再生するときは、前の `Audio` を止めて `URL.revokeObjectURL` で URL を解放し、ボタンを「再生」に戻す。タブを切り替えたとき・ログやストックの一覧を描き直すとき（読み直し・ストック・削除・ログの消去）も止める（描き直しで「停止」ボタンの行が消えて止められなくなるのを防ぐため）。
* `get_training_audio` の呼び出しごとに番号を振り、応答が返るまでに別の行の再生・停止・描き直しがあったら、その応答は再生せずに捨てる（連打で 2 つの音が重なるのを防ぐため）。
* 失敗（音声がない・読めない・`audio.play()` の Promise の拒否・`error` イベント）は既存の `setFeedback` で出し、ボタンを「再生」に戻して URL を解放する。
* 動的なテキストは `textContent` だけで描画する。

### 3.4 CSP

* `src-tauri/tauri.conf.json` の CSP に `media-src 'self' blob:` を足す（`blob:` は音声の再生にだけ許す。`default-src` などほかの指定は変えない。`script-src` などほかの指定に `blob:` を足さない）。
* `docs/design/03_architecture.md` §4 の CSP の記述に、`media-src` で `blob:` だけを音声の再生に許していることを足す。

### 3.5 セキュリティ・プライバシー

* 音声は設定画面の中で再生するだけで、ファイルの外への書き出しや外部への送信はしない。
* 読めるのは `utterance_log/audio/` と `training_stock/audio/` の `<id>.wav` だけ（`id` の検査と境界の検査）。
* 診断情報は変えない。

## 4. 受け入れ基準

### Infra / 結合

- [ ] ログとストックの WAV を `read_audio` で読めること。上限ちょうどの WAV は読めること
- [ ] 音声のない `id`・不正な `id`（`../x` など）・WAV でないファイル・12 バイト未満のファイル・上限を 1 バイト超えるファイル・シンボリックリンクのファイル（作れる環境のみ）が拒否され、エラーの文言に絶対パスが入らないこと
- [ ] `get_training_audio` が `"log"` / `"stock"` 以外の `source`（`"LOG"`・空文字を含む）と不正な `id` を拒否し、正しい入力では WAV のバイト列を返すこと
- [ ] `get_training_log` の各行に `has_audio` が入ること
- [ ] CSP に `media-src 'self' blob:` が入り、ほかの指定は変わっていないこと

### UI・手動確認

- [ ] 学習データタブで、ログとストックの各行の音声を再生・停止でき、別の行を再生すると前の再生が止まること（手動）
- [ ] 再生中にタブを切り替える・一覧を読み直すと再生が止まること（手動）
- [ ] 音声のない行の「再生」が無効になっていること（手動）

## 5. テスト設計

差し替えるもの: 保存先は一時ディレクトリ、録音・推論はモックのエンジン、時刻は偽の時計。実時間は待たない。

| ID | 受け入れ基準 | 置き場所・テスト名案 | 種別 |
| :-- | :-- | :-- | :-- |
| T1 | `read_audio` の正常系（ログ・ストック・上限ちょうど）と拒否（音声なし・不正な `id`・WAV でない・12 バイト未満・上限 +1 バイト・シンボリックリンク（作れない環境では飛ばす）・文言に一時ディレクトリの絶対パスがない） | `src-tauri/tests/phase13_training_audio.rs` `read_audio_log_and_stock` / `read_audio_rejections`（上限のファイルは一時ディレクトリに直接書く） | Small |
| T2 | `get_training_audio` の `source`（`"log"`・`"stock"`・`"LOG"`・`""`・`"other"`）・`id` の検査とバイト列 | `phase13_training_audio.rs` `get_training_audio_command`（`AppController::get_training_audio` を呼ぶ） | Small |
| T3 | `get_training_log` の `has_audio`（音声あり・なしの行） | `phase13_training_audio.rs` `training_log_reports_has_audio` | Small |
| T4 | CSP の `media-src 'self' blob:` とほかの指定が変わらないこと | `phase13_training_audio.rs` `csp_allows_blob_media_only`（`tauri.conf.json` を `include_str!` で読み、`serde_json` で CSP の文字列を取り出して指定ごとに比べる） | Small |
| T5 | 再生・停止・切り替え・タブ切り替えと読み直しでの停止・無効の表示 | 手動（Phase 13 の完了報告に手順。音の再生は WebView と実際のスピーカーが要り自動化できないため、人が実機で確かめる） | 手動 |
