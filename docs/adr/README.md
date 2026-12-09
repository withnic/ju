# ADR（Architecture Decision Records）— ju

このディレクトリには、設計上の判断を 1 件 1 ファイルで残します。

## 何を書くか

* なぜその関数・アーキテクチャ・ライブラリ・通常と異なる処理を選んだか（コードのコメントには書かず、ここに残す。`CORE.md` §5）
* 検討して採らなかった案と、その理由

次のものはここに書きません。

| 内容 | 書く場所 |
| :---- | :---- |
| 今の構成・依存の向き・ディレクトリ構成（判断の結果） | `docs/design/03_architecture.md` |
| 環境の落とし穴・ツールの制約と回避策 | `docs/design/03_architecture.md` §6 |
| 機能ごとの要件と進み具合 | `docs/specs/` |
| 変更の経緯 | コミットメッセージ |

## 命名

* `NNN_<topic>.md`（3 桁の連番と、英小文字・数字・`_` の題名）。例: `001_use_sqlite.md`
* 新規番号は既存の最大番号の次（初回は 001）とし、欠番は使い回さない。本文・設計書・コードからは `ADR-001` のように番号で参照する。

## 運用

* 判断したときに書く（あとに回さない）。
* `Accepted` の ADR の本文は書き換えない（誤字の修正を除く）。判断を変えるときは新しい ADR を作り、古い ADR の Status を `Superseded by ADR-NNN` に、新しい ADR の Status の下に `Supersedes ADR-NNN` を書く。
* 1 件を短く保つ（1 画面に収まる程度）。

## テンプレート

Michael Nygard の形式（Status / Context / Decision / Consequences）に合わせる。

```markdown
# ADR-NNN: <判断の題名>

Date: YYYY-MM-DD

## Status

<!-- Proposed / Accepted / Deprecated / Superseded by ADR-NNN のどれか -->

## Context

<!-- 何に困っていたか・どんな制約があったか。検討して採らなかった案と、その理由もここに書く -->

## Decision

<!-- 何を選んだか（「〜する」と言い切る） -->

## Consequences

<!-- この判断で何が良くなり、何を受け入れたか（悪いことも書く） -->
```
