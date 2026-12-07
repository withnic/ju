# 03_architecture — ju

> 記入ガイド: 常に最新のシステム構成・依存ルール・セキュリティ境界・設計判断（ADR メモ）を保つ正本。

## 1. 技術スタック・前提

* **プリセット**: `minimal`
* **言語 / ランタイム**: 言語非依存（設定・ドキュメント管理）
* **リンター / フォーマッター**: （必要に応じて .reifu.jsonc の workflow.verify_steps で設定）
* **データストア / 外部連携**: <!-- ローカルファイルのみ / SQLite / PostgreSQL 等 -->
* **テストフレームワーク**:

## 2. コンポーネント分割と依存方向

共通アーキテクチャ規約（`docs/design/04_architecture_rules.md`）の 3 層（Presentation → Core ← Infra）と機能ごとの縦割りに従う。配置は Phase 0 で決めた言語の節（規約の A〜D）。

<!-- 機能（features/）の一覧と、各機能の Presentation / Core / Infra に何を置くかを書く -->

```text
<!-- 例: features/task/（service・repository・model）、cli/（コマンド定義） -->
```

## 3. ディレクトリ構成

```text
ju/
├── CORE.md          # 全エージェント共通の行動規範
├── CLAUDE.md        # Claude Code の入口（@CORE.md）
├── AGENTS.md        # Codex CLI の入口
├── GEMINI.md        # Gemini CLI の入口（@CORE.md）
├── .reifu.jsonc
├── docs/
│   ├── agents/
│   │   └── agy.md   # Antigravity の入口（reifu sync で .agents/rules/ に書き出す）
│   ├── design/
│   ├── prompts/
│   └── specs/
└── prompts/
    ├── README.md
    ├── phase0.md
    ├── add_feature.md
    ├── review.md
    └── phases/
```

## 4. セキュリティ境界・環境差異

* **ファイル操作境界**: プロジェクトルート外へのアクセス・シンボリックリンク脱出を禁止する。
* **OS / WSL 差異**: パス区切り・改行コード（LF 統一）・実行権限の扱いを明記する。

## 5. テスト戦略

1. **単体テスト**:
2. **結合 / E2E テスト**:
3. **完了検証コマンド**: `.reifu.jsonc` の `workflow.verify_steps` と `reifu hook verify` で自動検証する。

## 6. 設計判断・ハマりどころメモ（ADR）

<!-- 開発中に行った重要な技術選定・却下案・環境固有の落とし穴を日付付きで簡潔に記録する -->

* （例）`YYYY-MM-DD`: 採用した判断と理由
