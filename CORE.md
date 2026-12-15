# CORE.md — ju

## 1. プロジェクト概要と参照ドキュメント（オンデマンド参照）

ju の reifu プリセットは `rust-cli`。変更対象に関係する資料だけを参照する。設計書が 20 KB を超えたら、領域別の分割と目次化を検討する。

* `docs/design/01_project_overview.md`: 目的・全体ワークフロー・MVP スコープ・非機能要件
* `docs/design/02_data_modeling.md`: ドメイン用語・データ構造（ファイル / DB）・バリデーション・状態遷移・終了コード（肥大化時は目次として分割）
* `docs/design/03_architecture.md`: アーキテクチャ・ディレクトリ構成・セキュリティ境界・テスト戦略・ハマりどころ・環境制約メモ
* `docs/design/04_architecture_rules.md`: 共通アーキテクチャ規約（言語標準レイアウト × 3 層。書き換えない）
* `docs/adr/`: 設計判断の記録（ADR。書き方・命名・テンプレートは `docs/adr/README.md`）
* `docs/specs/README.md` / `docs/specs/`: 機能追加ごとの仕様書兼タスクチェックリスト（関連仕様のみ参照）
* `docs/lessons/`: 過去のレビューから抽出した横断的な学び（`code_review.md` / `spec_review.md`）
* `docs/prompts/`: 段階的エスカレーション修復用プロンプト（`stage1_local.md` / `stage2_expand.md` / `stage3_pivot.md`）
* `prompts/phase0.md` / `prompts/add_feature.md` / `prompts/spec_review.md` / `prompts/review.md`: 初回設計・機能追加・仕様レビュー・コードレビュー用プロンプト

共通指示は `CORE.md`、個別指示は `CLAUDE.md`・`AGENTS.md`・`GEMINI.md`・`docs/agents/agy.md` に置く。`reifu sync` は `.reifu.jsonc` の設定と Antigravity 向けの `.agents/rules/reifu-agent.md` を反映する。

## 2. プロジェクト完結・安全ルール

* ファイルの作成・編集・削除はリポジトリ内に限る。
* **機密保護**: `.env` / `.env.*` や認証情報の読み書き・コミットを禁止する。コミットの前に `reifu hook verify` が秘密情報と個人情報（ホームのパス・メールアドレス・API キー）を探す。例には `C:\Users\me`・`you@example.com` のような例示用の値を使う。
* **破壊的操作の禁止**: `git push` / `git reset --hard` / `rm -rf` などの破壊的・外部影響コマンドを実行しないこと。
* **文字コード・改行**: 生成・編集するファイルは UTF-8（BOM なし）・LF（`\n`）に統一すること。

## 3. 自律実行における行動規範

- **仕様優先（YAGNI）**: `docs/design/` および `docs/specs/` に記載のない機能や過剰な抽象化を独断で追加しないこと。
- **知見の還元**: 実装・レビュー中に判明したドメイン仕様・環境制約は `docs/design/` へ、設計判断は `docs/adr/` へ簡潔に反映して正本を最新に保つこと。
- **3 層アーキテクチャ**: 「言語標準のエントリーポイント」×「機能ごとの縦割り（`features/`）× 3 層」で作る。依存は Presentation → Core ← Infra（または Presentation → Core → Infra）の一方向。Core は UI・HTTP・CLI フレームワーク・標準出力・SQL・ファイルパス操作を直接書かず、import もしない。Presentation は入力を検証して Core を呼び、結果を整形するだけにする。Infra には業務判断を書かない。4 層以上に分けない。`shared/` には 2 つ以上の機能が使う基盤だけを置く。依存の向きは 04 §5 のテスト・リンターで検査し、落ちたら検査を緩めずにコードを直す。言語ごとの配置・迷ったときの基準・例外は `docs/design/04_architecture_rules.md` に従う。
- **起点探索（Start-From-Target）**: Level 1 は起点ファイルと対応テストから調べる。呼び出し元・型定義・依存パッケージは、エラーから辿れる場合か Level 2 以降に調べる。リポジトリの無差別な走査は避ける。
- **段階的エスカレーション修復（各 Level 最大 3 回・計 3 段階）**:
  1. **Level 1（局所修正）**: 公開 I/F を変えず、該当関数・ロジック・型不整合の局所修正で完結させる。
  2. **Level 2（周辺・構造修正）**: 前回までの失敗履歴を踏まえ、呼び出し元・依存関係・OS 差異・環境依存を含めて構造修正する。
  3. **Level 3（代替設計ピボット）**: 設計書の受け入れ基準を満たすよりシンプルな代替設計へ切り替える。
  - 同じエラーで 3 回連続失敗、または前回と同じエラー出力なら、その Level を打ち切る。出力の最終行は `FAIL_REASON: <試した方針> | <失敗の直接原因>`。全 Level で未解決なら `BLOCKED_REPORT.md` に試行結果と根本原因を記録して終了する。
- テストを通すためにアサーションを緩和・削除したり、テストをスキップしたりしない。

## 4. テストの回し方（トークンと時間を節約する）

* **変更した範囲から**: まず変更モジュールの速いテストだけを回し、全体テストは仕上げの 1 回にする。`.reifu.jsonc` に `workflow.test_sizes` があれば、自分で回すテストもフェーズの大きさまでに留める（Development commands の「テストの大きさ」。全体はフェーズ計画の最後のフェーズで回る）。
* テスト・検証の標準出力と標準エラーはログに保存し、終了コードで成否を判定する。失敗時は `rg -in 'error|fail'` などで該当行だけを読む。原因が分からなければ周辺数行を追加で確認する。
* **重い検査は必要なときだけ**: `-race` やサニタイザーは並行処理変更時の仕上げ確認のみ。
* **終わるまで待つ**: フォアグラウンドで終わるまで待ち、バックグラウンドのログを何度も見に行かない。
* **実時間を待たない**: 長いタイマー・`sleep`・タイムアウトは偽の時計・モック・短い値に差し替え、1 テストを数秒に収める。実時間でしか確かめられないことは自動テストにせず、未確認として理由とともに記録し人の手動確認に回す（エージェントの実機確認も短い設定で数分以内）。
* **独立・並列に保って速く回す**: テストごとに一時ディレクトリ（`t.TempDir()` / `tmp_path` 等）や動的ポートで隔離し、共有グローバル状態・固定パス・カレントディレクトリや環境変数の書き換えを避けて並列実行できるようにする。
* **プロジェクトのコマンドを使う**: Development commands のコマンドを使い、`make` / `just` 前提にしない。

## 5. コードのコメント

* **書きすぎない**: コードだけでは分からないことだけを書く。自明な説明・書き方の説明・変更前と変更後の説明は書かない（経緯はコミットメッセージへ）。
* **長さ・位置**: 関数・メソッド上のコメント（docstring 含む）は 2 行以内。処理途中の補足は直上に 1 行だけ。
* **判断は ADR へ**: なぜその関数・構成・通常と異なる処理を選んだかは `docs/adr/` へ書き、コードからは `ADR-001` のように番号で参照する。
* **保守・定数・対象外**: 古いコメントは同じ変更で直すか消す。意味のある数値は定数にし、マジックナンバーを使わない（0・1・-1 とテスト入出力は除く）。ライセンス表記・リンター・コンパイラへの指示・自動生成されたコードのコメントは対象外。


## Development commands

初回は `prompts/phase0.md` を使って設計書と前提ファイル（`Cargo.toml`）を整えた上で、以下の標準コマンドを使用する。

- Setup — `cargo fetch`
- Run — `cargo run`
- Format — `cargo fmt`
- Lint — `cargo clippy --all-targets -- -D warnings`
- Test — `cargo test`
- Build — `cargo build --release`

### テストの大きさ

テストは触れるもので 3 つの大きさに分ける（言語によらない）。

* **Small**: 1 プロセスの中で完結し、メモリか一時ディレクトリだけを使う。子プロセス（Git を含む）・ネットワーク・実際の時間を使わない。
* **Medium**: ローカルの別プロセス・実際のファイルシステムのツール・一時ディレクトリの Git リポジトリ・ローカルのサーバーやエミュレータを使う。外部のネットワークや費用のかかるサービスは使わない。
* **Large**: 実際の外部ツール・ネットワーク・実機・費用のかかるサービスを使う。

`reifu hook verify` は `workflow.verify_steps` のあとに、フェーズの大きさ（フェーズファイルの `* **テスト**:`。`reifu run` が環境変数 `REIFU_TEST_SIZE` で渡す）に合わせて `.reifu.jsonc` の `workflow.test_sizes` のコマンドを回す。各大きさのコマンドは、その大きさ以下のテストを全部回すものとして書く。全体のテスト（`medium` まで）はフェーズ計画の最後のフェーズで回る。Large は reifu が自動で回さず、人が `reifu hook verify --size large` で回す。`workflow.test_sizes` に書いたテストのコマンドは `workflow.verify_steps` に重ねて書かない（二重に回るため）。今の `workflow.test_sizes`（内蔵プリセットの値は例）:

- small — `cargo test -- --skip medium_`
- medium — `cargo test`
- large — `cargo test -- --include-ignored`

ゲート（reifu がコミットの前にサンドボックスの外で回す。`reifu gate approve` の承認の対象）は、`workflow.gate_steps` のあとに `workflow.gate_test_sizes` のうちフェーズの大きさ以下で最も大きいもののコマンドを回す:

- small — `cargo test -- --skip medium_`
- medium — `cargo test`

* **分け方**: Medium のテストは名前（関数かモジュール）を `medium_` で始める。Large のテストには `#[ignore = "large"]` を付ける。
* **ビルドの重い結合テスト**: `cargo test -- --skip medium_` はすべてのテストのバイナリをビルドしてから実行を飛ばすだけなので、ビルドの重さは減らない。ビルドの重い結合テスト（`tests/`）は Cargo の feature（例 `medium`。`Cargo.toml` の `[features]` に `medium = []`）の後ろに置き（ファイルの先頭に `#![cfg(feature = "medium")]`）、そのプロジェクトの `workflow.test_sizes.medium` を `cargo test --features medium`（`large` は `cargo test --features medium -- --include-ignored`）にする。
* **置き場所**: 新しく書くテストは、触れるものに合わせて上の分け方で置く。迷ったら大きい方にする（Small に入れて Small のコマンドが重くなるより、Medium に入れて Small から外す方が害がない）。
