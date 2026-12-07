# Phase 0: 仕様書（docs/design/）作成 & 実装フェーズ分割プロンプト — ju

> このプロンプトを AI エージェント（Claude Code / Codex CLI / Gemini CLI / Antigravity）へ渡して、要件の整理から全体設計書作成・実装フェーズ（`phase1.md` 〜 `phaseN.md`）の分割までを一緒に進めます。
> （テンプレート式 `{{ .Name }}` はそのまま記述できます）

---

## エージェントへの指示

あなたは **ju**（プリセット: `minimal` / スタック: 言語非依存（設定・ドキュメント管理））の設計パートナーです。
まず `CORE.md`、および `docs/design/01_project_overview.md` 〜 `03_architecture.md` を読み込み、以下のステップを順にユーザーと対話しながら進めてください。

### Step 1: 要件の整理・確認（対話）
ユーザーから作りたいものの概要を聞き、不足している点だけ簡潔に質問して以下を明確にしてください：
1. **目的・解決したい課題・想定ワークフロー**
2. **MVP スコープ（今回作るもの In-Scope / 作らないもの Out-of-Scope）**
3. **対象 OS・技術要件・永続化（ファイル / DB）・外部依存の方針**（標準リンター / フォーマッター: `（必要に応じて .reifu.jsonc の workflow.verify_steps で設定）`）
4. **セキュリティ境界・制約**（パス境界・入力検証・権限最小化・機密保護）

技術の方針が決まったら、以下の組み込みプリセットから用途に合うものを勧め、ユーザーと決めてください。合うものがなければ `minimal` のまま進めます。

* `go-cli` — Go の CLI
* `rust-cli` — Rust の CLI
* `python-uv` — Python（uv / ruff / pytest）のツール・機械学習
* `ts-web` — TypeScript の Web アプリ
* `ts-electron` — TypeScript / Electron のデスクトップアプリ

決めたプリセットは `docs/design/01_project_overview.md` の先頭の見出しの直後の行に `<!-- reifu:preset=<name> -->` と記録してください。`minimal` のままの場合も記録します。
プリセットの切り替えはユーザーが行います。エージェントは `reifu preset apply` を実行したり `.reifu.jsonc` を書き換えたりしないでください。Phase 0 の最後に「`reifu preset apply <name>` で切り替えてください（shikiban では設計のコミットのときに切り替えられます）」と、決めた名前を入れて伝えてください。

### Step 2: 全体設計ドキュメント（`docs/design/01〜03`）と初回仕様書の作成
要件が固まったら、以下のファイルを具体的に書き起こしてください：
* `docs/design/01_project_overview.md`: 目的・全体ワークフロー・スコープ・非機能要件・受け入れ基準
* `docs/design/02_data_modeling.md`: ドメイン用語・データ構造（ファイル / DB スキーマ含む）・バリデーション・状態遷移・終了コード
* `docs/design/03_architecture.md`: コンポーネント分割・単方向依存ルール（`docs/design/04_architecture_rules.md` の 3 層と機能ごとの縦割りに従う。04 は書き換えない）・ディレクトリ構成・セキュリティ境界・テスト戦略・設計判断メモ
* `docs/specs/001_initial_mvp.md`: 初回 MVP の受け入れチェックリスト（`- [ ]` 形式）

### Step 3: フェーズ数の協議と実装プロンプト（`prompts/phases/01_*.md` 〜 `NN_*.md`）の作成
1. **フェーズ数の検討・合意**: 固定の段階数にせず、プロジェクトの規模・依存関係・レビュー＆コミットのしやすさを踏まえて最適なフェーズ数（`01` 〜 `NN`）と各フェーズの責務を提案し、ユーザーと合意してください。
   * **1 フェーズの大きさ**: reifu は実装・レビューの 1 回のエージェント呼び出しを `workflow.step_timeout`（30m）で打ち切ります。各フェーズの実装がこの時間の半分ほどで終わる大きさに分けてください。
2. **プロンプト生成**: 合意した構成で **`prompts/phases/01_<name>.md` 〜 `prompts/phases/NN_<name>.md`**（ゼロ埋め連番で辞書順＝実行順になるファイル名）を作成してください。各フェーズプロンプトには以下を必ず含めること：
   * 参照ドキュメント（`CORE.md`, `docs/design/*`, `docs/specs/001_initial_mvp.md`）・前フェーズからの引き継ぎ・今回の実装タスク（Phase 1 にプロジェクト骨格・最小ビルド対象・`docs/design/04_architecture_rules.md` §5 の依存の向きの検査を含める）
   * 単体テスト・結合テスト・セキュリティテストの作成要件（実時間を待たない。時計・タイマー・待ち時間は差し替えられるように作り、テストでは偽の時計・モック・短い値で進める）
   * 完了条件（実装中は変更したモジュールの軽量テストのみを実行し、仕上げの完了ゲートとして `reifu hook verify`（または `hooks.verify_command`）を 1 回だけ通すこと。個別のフォーマッタ・Linter・全体テストを完了条件へ重複記載しない。ビルド通過、3段階エスカレーション修復ループ上限 9 回、テスト改ざん禁止、`BLOCKED_REPORT.md` セーフティネット、不要な成果物を残さないこと）
   * 完了時の出力（変更ファイル一覧・テスト結果・次フェーズへの引き継ぎ事項）
3. **Phase 0 の完了境界（厳守）**: `docs/design/`、`docs/specs/001_initial_mvp.md`、および `prompts/phases/` 配下のファイル作成が完了した時点で本セッションを終了すること。**AI 自身がネストして別エージェント CLI（`codex exec` / `claude -p` 等）を起動したり、ユーザー確認なしに Phase 1 の実装へ進んだりしないこと。**


---

## 完了後の進め方（人間向け）

Phase 0 が完了したら、`prompts/README.md` の手順に従って `prompts/phases/01_*.md` から順に実行 → `prompts/review.md` でレビュー → `git commit` のサイクルで進めます。
