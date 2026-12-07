# CLAUDE.md — ju

全エージェント共通の行動規範は `CORE.md` にある。必ず先に読み、従うこと。

@CORE.md

# Claude Code だけへの指示

* **自動検証はない**: 作業を終える前に、`.reifu.jsonc` の `hooks.verify_command` の検証コマンド（内蔵プリセットでは `reifu hook verify`）を自分で回すこと。
