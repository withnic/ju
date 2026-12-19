# Kanaria の CPU 音声認識

- [x] Windows の試験ビルドで、公式 Kanaria v1.0 INT8 を sherpa-onnx 経由で使えるようにする。
- [x] 既存のモデルパス欄から、公式 ONNX 一式の `model.json` を選んで読み込めるようにする。
- [x] 入力は既存の 16 kHz モノラル PCM を使い、認識結果は既存の辞書適用、翻訳、貼り付けの処理に渡す。Whisper の初期プロンプトは Kanaria には送らない。
- [x] 公式モデル以外や、必要ファイルの不足・破損は読み込みエラーで返す。Kanaria v1.0 の試験対応範囲は 1 発話あたり約 0.09〜60 秒とする。
- [x] 同じ短い日本語録音で Whisper small と処理時間を比較する。Core i9-12900K で約 4 秒の録音を処理した結果、Kanaria INT8 は 0.243 秒、Whisper small Q5 は 2.75 秒。モデル初期化の時間は計測範囲外。Kanaria の結果は、公式 ONNX Runtime のサンプル実装と一致した。
- [ ] 固有名詞や英字の製品名を含む複数の録音で、普段の音声入力に必要な認識精度を確認する。

既存の Whisper モデルはこれまで通り選択できる。最初は Cargo feature `onnx-asr` を有効にしたビルドで評価する。

## Windows リリース

- ONNX 版は `onnx-asr` でビルドし、設定画面で Kanaria v1.0 INT8 をインストールできる。配布元の5ファイルのサイズと SHA-256 を検証し、一式がそろってから保存を確定する。
- CUDA 版は `cuda` でビルドし、既存の Whisper large-v3-turbo と Kotoba-Whisper v2.0 を表示する。インストーラーとポータブル ZIP に CUDA の再配布用 DLL を含める。
- macOS の Metal 版では既存の Whisper モデルを表示する。翻訳の PLaMo 3 Translate と `llama-server` は各版で共通とする。
