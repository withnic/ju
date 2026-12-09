# GEMINI.md — ju

全エージェント共通の行動規範は `CORE.md` にある。作業を始める前に必ず `CORE.md` を読み、従うこと。本ファイルには Gemini CLI だけへの指示を書く。

@CORE.md

# Gemini CLI だけへの指示

* **自動検証**: `.gemini/settings.json` の `AfterAgent` フックで、応答の終わりに `.reifu.jsonc` の `hooks.verify_command` の検証コマンド（内蔵プリセットでは `reifu hook verify`）が自動で走る。フックが失敗を返したら、その出力を読んで直す。
