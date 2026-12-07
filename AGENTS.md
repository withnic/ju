# AGENTS.md — ju

全エージェント共通の行動規範は `CORE.md` にある。作業を始める前に必ず `CORE.md` を読み、従うこと。本ファイルには Codex CLI だけへの指示を書く。

# Codex CLI だけへの指示

* **自動検証はない**: Codex CLI には終了時の検証フックがない。作業を終える前に、`.reifu.jsonc` の `hooks.verify_command` の検証コマンド（内蔵プリセットでは `reifu hook verify`）を自分で回すこと。
