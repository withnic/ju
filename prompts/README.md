# Prompts — ju 実行ガイド（人間向け）

このフォルダは AI エージェントへ渡すプロンプトを管理します。

* `phase0.md` — 【初回・対話】仕様整理、`docs/design/` と `prompts/phases/01_*.md`〜 を生成
* `add_feature.md` — 【追加開発・対話】新仕様 `docs/specs/NNN_*.md` 作成、`docs/design/` 更新、追加フェーズ生成
* `spec_review.md` — 【仕様・設計レビュー】`reifu feature` と `reifu spec review` が使う仕様書・設計書・実装フェーズの確認手順
* `review.md` — 【コード実装レビュー】各フェーズ実装後の品質・セキュリティ確認と `docs/design/` への知見還元
* `phases/` — 【自動実行キュー】`01_xxx.md`, `02_xxx.md` ... の実装フェーズ専用（`*.md` でそのまま順番実行可能）

---

## 機能を設計し、実装する

```sh
reifu feature --agent codex --reviewer claude "キャッシュの有効期限を設定できるようにする"
reifu run --agent codex --reviewer claude
```

設計レビューの観点は `spec_review.md`、コードレビューの観点は `review.md` に追記できます。既定では指摘を主担当に差し戻し、修正後に再レビューします。レビューワーが直接修正する場合は対象コマンドに `--fix` を付け、差し戻しの回数を変える場合は `--review-retries` を指定します。

## 仕様・設計を単独でレビューする

Phase 0 で設計書・仕様書・実装フェーズを作成してコミットしたら、実装前に `reifu spec review` を実行します。手動での仕様追加や `reifu feature --no-review` の後にも使えます。既定では未完了フェーズと、その本文から参照される仕様書が対象です。設計書もレビューの資料に含まれます。

```sh
reifu spec review --agent codex --reviewer claude --dry-run
reifu spec review --agent codex --reviewer claude
reifu spec review --reviewer claude --phase 02_cache --spec docs/specs/002_cache.md --fix
```

`--dry-run` はエージェントを起動せず計画を表示します。`--phase` では完了済みフェーズも明示でき、`--spec` は自動抽出した仕様書一覧を置き換えます。どちらも繰り返し指定とカンマ区切りに対応します。`--fix` を付けるとレビューワーが直接修正します。既定では指摘を担当エージェントへ差し戻し、修正後に再レビューします。

## フェーズをまとめて実行する

`prompts/phases/*.md` をファイル名順に実装し、各フェーズで実装 → ローカルコミット → レビュー → ローカルコミットを実行します。

```sh
reifu run --agent codex --reviewer claude
reifu run --agent agy --reviewer codex
reifu run --resume
reifu logs
reifu logs --review
reifu logs -f
```

停止した場合は `reifu logs` で進捗を確認し、原因を解消してから `--resume` で再開します。自動実行時は reifu がコミットするので、フェーズプロンプトからコミット指示を外してください。

コミット前に `reifu` 側でも検証コマンドを強制したい場合は、`.reifu.jsonc` の `workflow.gate_steps`（すべてのフェーズで回すコマンド）か `workflow.gate_test_sizes`（テストの大きさごとのコマンド。フェーズの `* **テスト**:` の大きさ以上のものだけを回し、最後のフェーズでは `medium` まで回す）を設定し `reifu gate approve` で承認します（未設定の場合は警告が出ますが、そのまま続行できます）。

## 1 フェーズを手動で実行する

実装後に差分を確認してコミットし、レビュー後に修正があれば別のコミットにします。

**PowerShell**

```powershell
Get-Content -Raw prompts/phases/01_foundation.md | codex exec -s workspace-write -
Get-Content -Raw prompts/review.md | claude -p
```

**bash / zsh**

```sh
codex exec -s workspace-write - < prompts/phases/01_foundation.md
claude -p < prompts/review.md
```

## レビュー知見

`reifu run` は `docs/lessons/code_review.md` を実装担当とレビューワーに、`reifu feature` は `docs/lessons/spec_review.md` を設計担当とレビューワーに自動で渡します。レビューの差し戻し修正や `--fix` では、再発防止に使えるルールを対応するファイルに追記・統合するようエージェントに指示します。

`reifu lessons` で本文と履歴件数を確認できます。`reifu lessons extract --dry-run` で抽出計画を確認し、`reifu lessons extract` で過去レビューから知見を更新できます。既定では機密スキャン後に自動コミットします。手動でコミットする場合は `--no-commit` を指定します。
