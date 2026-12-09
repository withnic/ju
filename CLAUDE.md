# CLAUDE.md — ju

全エージェント共通の行動規範は `CORE.md` にある。必ず先に読み、従うこと。

@CORE.md

# Claude Code だけへの指示

* **自動検証**: `.claude/settings.json` の `Stop` フックで、応答の終わりに `.reifu.jsonc` の `hooks.verify_command` の検証コマンド（内蔵プリセットでは `reifu hook verify`）が自動で走る。フックが失敗を返したら、その出力を読んで直す。
