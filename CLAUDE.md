# CLAUDE.md — ju

@CORE.md

## Claude Code だけへの指示

`.claude/settings.json` の `Stop` フックが終了時に `.reifu.jsonc` の `hooks.verify_command` を実行する。失敗時は出力を読んで修正する。
