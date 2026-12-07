---
trigger: always_on
---
<!-- reifu: generated from docs/agents/agy.md. Edit the source and run reifu sync. -->

# Antigravity（agy）だけへの指示

* **最初に `CORE.md` を読む**: 全エージェント共通の行動規範は `CORE.md` にある。`GEMINI.md` の `@CORE.md` は agy では展開されないので、作業を始める前に `CORE.md` を自分で読み、従うこと。
* **`AGENTS.md` と `GEMINI.md` の扱い**: agy はこの 2 つも読み込むが、`AGENTS.md` の「Codex CLI だけへの指示」と `GEMINI.md` の「Gemini CLI だけへの指示」はそれぞれのエージェント向けなので、本ファイルの指示を優先する。
* **自動検証はない**: agy は `.gemini/settings.json` を読まないので、`AfterAgent` フックは走らない。作業を終える前に、`.reifu.jsonc` の `hooks.verify_command` の検証コマンド（内蔵プリセットでは `reifu hook verify`）を自分で回すこと。
