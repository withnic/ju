# 共通アーキテクチャ規約：言語標準レイアウト × 3層アーキテクチャ

本プロジェクトは、各言語の標準的なディレクトリ慣習（Go / Rust / TypeScript / Python / Kotlin）を尊重しつつ、AIエージェントのコンテキスト効率と保守性を最大化するため、**「言語標準のエントリーポイント配置」と「機能単位の縦割り（Vertical Slice）× 3層アーキテクチャ」**を組み合わせて構成する。

---

## 1. 3層の役割とプラットフォーム別マッピング

すべての機能は、責務に応じて以下の3層に分離する。実装対象（CLI / Web / デスクトップ / モバイル（Android））に応じて、各層の具体的な役割を以下の通り解釈すること。

| 層（レイヤー） | 責務（何をやるか） | CLIアプリでの実装 | Webアプリでの実装 | デスクトップアプリでの実装 | モバイル（Android）アプリでの実装 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **1. Presentation / I/O層**<br>（外との窓口） | 入力の受付・パース、出力の整形、エラー表示・ステータス返却 | コマンド引数・フラグ解析（Cobra / clap等）、標準出力（print/表）、終了コード | HTTPルーティング（Handler / Router）、JSON入出力、フロントエンドUI | 画面UIコンポーネント、IPC通信の受付 | Jetpack Compose Screen / ViewModel（UiState・イベント処理） |
| **2. Core / Service層**<br>（アプリの脳みそ） | ビジネスロジック、業務ルール、計算、バリデーション、処理手順 | 純粋なロジック（CLIライブラリ・標準出力に非依存） | 純粋なロジック（HTTP・SQLに非依存） | 純粋なロジック（UI・OS APIに非依存） | UseCase / ドメインモデル（Android SDK・Compose に非依存な純粋 Kotlin ロジック） |
| **3. Data / Infra層**<br>（永続化・外部通信） | データの読み書き（CRUD）、外部API・OS・ファイル操作 | JSON/YAML/SQLite読み書き、外部コマンド実行 | DB操作（SQL/ORM）、外部Web API・メール・AI連携 | ローカルDB（SQLite）、ファイルシステム、OS API | Repository 実装、Room / DataStore、HTTP API クライアント、Android OS API |

---

## 2. 依存関係の鉄則（厳守ルール）

依存の方向は常に **「外側（Presentation） → 中心（Core） ← 外側（Infra）」** または **「Presentation → Core → Infra」** の一方向とする。

1. **Core層の完全独立（最重要）:**
   - `Core / Service層` のコード内で、UIフレームワーク、HTTPリクエスト/レスポンス（`http.Request` 等）、CLIフレームワーク（`cobra.Command` / `clap` 等）、標準出力（`fmt.Println` / `println!` / `console.log`）、SQL文、ファイルパス操作を直接記述・importしてはならない。
   - Core層は純粋なデータ構造（Struct / Type / Object）を受け取り、データ構造またはエラーを返すこと。
2. **Presentation層の薄型維持:**
   - CLIのコマンド定義・HTTP Handler・画面コンポーネントには、業務上の条件分岐（ビジネスロジック）やDB/ファイル操作を書かない。入力を検証してCore層を呼び、結果を整形して返すだけに留める。
3. **Infra層の受動性:**
   - Repositoryや外部クライアントには業務判断を書かない。「指定条件で取得・保存・送信する」という単純なI/O操作に徹する。

---

## 3. 言語標準レイアウト × 3層のハイブリッド構成

全言語で無理に同じフォルダ名に統一するのではなく、**「言語ごとの慣習的なエントリーポイント（外側）」と「機能ごとの縦割り3層（内側）」**を以下のようにマージして配置する。

### A. Go（CLI / Web API 共通）
Go標準の `cmd/` と `internal/` を採用し、`internal/` 配下に機能ごとの縦割り（1機能＝1パッケージ）で3層を同居させる。

```text
project-root/
├── cmd/
│   └── <app-name>/
│       └── main.go            # 起動・DI（依存性注入）・シグナル処理のみ
├── internal/
│   ├── cli/ (または transport/http/) # 【1層目】Cobraコマンド定義 / HTTPルーター・Handler
│   ├── features/              # 機能ごとの縦割り（1機能＝1パッケージ）
│   │   ├── <feature_a>/       # 例: task, auth, sync
│   │   │   ├── service.go     # 【2層目】ビジネスロジック（単体テストの主対象）
│   │   │   ├── repository.go  # 【3層目】DB・ファイル・外部APIアクセス
│   │   │   └── model.go       # この機能で扱うドメインデータ構造体
│   │   └── <feature_b>/
│   │       └── ...
│   └── shared/                # 全機能共通の基盤（db接続, config, logger等）
└── go.mod
```
- **Go固有ルール:** 1機能内のファイル数が少ない場合は `handler.go` まで同居させてよい。小規模CLIで機能分割が不要な場合は `internal/features/` を作らず `internal/core/` と `internal/infra/` の直下に配置してもよい。

### B. Rust（CLI / Web API / Tauri 共通）
Rust標準の `src/main.rs`（薄いバイナリエントリー）＋ `src/lib.rs`（ライブラリクレート境界）を採用し、`lib.rs` 配下に機能ごとのモジュール（`mod.rs` または `<feature>.rs`）を配置する。

```text
project-root/
├── src/
│   ├── main.rs                # 【1層目・入口】CLI引数パース(clap) / サーバー起動 / エラー終了コード制御
│   ├── lib.rs                 # クレート公開境界（結合テストは tests/ からここを呼ぶ）
│   ├── cli/ (または routes/)  # 【1層目】サブコマンド定義・出力フォーマット / HTTP Handler
│   ├── features/              # 機能ごとの縦割りモジュール
│   │   ├── mod.rs
│   │   └── <feature_a>/       # 例: task, parser, engine
│   │       ├── mod.rs         # モジュール公開定義
│   │       ├── service.rs     # 【2層目】ビジネスロジック（#[cfg(test)] 単体テスト同居）
│   │       ├── repository.rs  # 【3層目】DB・ファイル・外部APIアクセス
│   │       └── model.rs       # ドメイン構造体・独自Error型（thiserror等）
│   └── shared/                # 全機能共通の基盤（db, config, error等）
└── Cargo.toml
```
- **Rust固有ルール:** コアロジックを `lib.rs` 配下に置くことで、`tests/` ディレクトリからの結合テストや将来的な別バイナリ（GUI/Tauri等）からの再利用を容易にする。

### C. TypeScript（Web Fullstack / Next.js / Node CLI / Electron 共通）
TypeScriptエコシステム標準の `src/` 構成をベースに、機能ごとの縦割りディレクトリ（`src/features/`）へUI/Handler・Service・Repositoryを集約する。

```text
project-root/
├── src/
│   ├── app/ (または pages/, cli/) # 【1層目・入口】Next.js App Router / HTTPルート / CLIエントリ
│   ├── features/              # 機能ごとの縦割り（UIからDBまで1フォルダで完結）
│   │   └── <feature_a>/       # 例: auth, evaluation, billing
│   │       ├── components/    # 【1層目】この機能専用のUIコンポーネント（Web/Desktop時）
│   │       ├── handler.ts     # 【1層目】API Route Handler / Server Action / CLIコマンド
│   │       ├── service.ts     # 【2層目】ビジネスロジック（単体テストの主対象）
│   │       ├── repository.ts  # 【3層目】DB(ORM/SQL)・外部API・ローカルストレージ
│   │       └── schema.ts      # 型定義・バリデーションスキーマ（Zod等）
│   └── shared/                # 全機能共通の基盤（uiパーツ, dbクライアント, apiクライアント）
└── package.json
```
- **TypeScript固有ルール:** フロントエンドとバックエンドが分離しているリポジトリでは、`frontend/src/features/` と `backend/src/features/` で同じ機能名を対称に配置する。

### D. Python（CLI / ツール / 機械学習 共通）
uv の `src` レイアウト（`uv init --package --no-workspace --author-from none .`）を採用し、`src/<package>/` 配下に機能ごとの縦割りで3層を配置する。

```text
project-root/
├── src/
│   └── <package>/
│       ├── __init__.py
│       ├── __main__.py        # 【1層目・入口】起動・依存の組み立てのみ（python -m <package>）
│       ├── cli/               # 【1層目】argparse / typer 等のコマンド定義・出力整形
│       ├── features/
│       │   └── <feature_a>/
│       │       ├── __init__.py
│       │       ├── service.py     # 【2層目】ビジネスロジック（単体テストの主対象）
│       │       ├── repository.py  # 【3層目】ファイル・DB・外部API・モデルの読み込み
│       │       └── model.py       # dataclass / TypedDict 等のドメインデータ
│       └── shared/            # 全機能共通の基盤（config, logger 等）
├── tests/                     # pytest（重いテストは @pytest.mark.slow）
├── pyproject.toml
└── uv.lock
```
- **Python固有ルール:** 機械学習のモデル・推論ライブラリ（`torch`・`transformers` など）、GUI ツールキット（`tkinter` など）、ネイティブドライバ依存ライブラリ（`sounddevice` など）の読み込みは Infra（`repository.py` 等）に置いて遅延 import し、Core にはテンソルや配列・ドメイン値を受け取る純粋な処理だけを置く（Core の単体テストを重い依存やネイティブ環境なしで回すため）。また、`shared/` 配下であってもファイル・DB・OS 操作を含む基盤（`path_guard`・`manifest_io` など）は Infra 層専用とし、Core から import しない。

### E. Kotlin（Android / Jetpack Compose）
Android 標準の Gradle 構成（`app/src/main/java/<pkg>/`）をベースに、エントリーポイント（`ui/` または `app/`）の内側へ機能ごとの縦割りディレクトリ（`features/`）を配置する。

```text
project-root/
├── app/
│   ├── src/
│   │   ├── main/java/<pkg>/
│   │   │   ├── ui/ (または app/)       # 【1層目・入口】MainActivity.kt / Navigation / テーマ
│   │   │   ├── features/               # 機能ごとの縦割り（1機能＝1パッケージ）
│   │   │   │   └── <feature_a>/        # 例: task, note, sync
│   │   │   │       ├── <Feature>Screen.kt     # 【1層目】Jetpack Compose UI
│   │   │   │       ├── <Feature>ViewModel.kt  # 【1層目】UiState 管理・イベント受付
│   │   │   │       ├── <Feature>UseCase.kt    # 【2層目】ビジネスロジック（JVM単体テストの主対象）
│   │   │   │       ├── <Feature>Repository.kt # 【3層目】Room / DataStore / HTTP / Android OS API
│   │   │   │       └── <Feature>Model.kt      # ドメインモデル・独自エラー型
│   │   │   └── shared/                 # 全機能共通の基盤（DBインスタンス, HTTPクライアント, 共通UIパーツ等）
│   │   └── test/java/<pkg>/            # JVM単体テスト（エミュレータ不要）
│   └── build.gradle.kts
├── settings.gradle.kts
├── gradlew
└── gradlew.bat
```
- **Kotlin（Android）固有ルール:** Core層（`UseCase` / `Model`）は `android.*` や `androidx.compose.*` を import せず純粋な Kotlin で書き、`./gradlew testDebugUnitTest` でエミュレータ不要の JVM 単体テストとして実行できるようにする。

---

## 4. AIエージェント実装時の行動規範

1. **「入り口だけ言語標準、中身は縦割り3層」を守る:**
   - Goの `cmd/`、Rustの `main.rs` + `lib.rs`、TypeScriptの `src/app/`、Python の `src/<package>/` ＋ `__main__.py`、Kotlin（Android）の `app/src/main/java/<pkg>/`（`MainActivity` / Navigation）といった各言語の定石を崩さず、その内側のビジネスロジックとI/O分離を `features/` 配下の3層ルールで統一する。
2. **3層で止める（過剰抽象化の禁止）:**
   - 4層以上の細分化（過剰なDTO詰め替えや全層への無意味なInterface/Trait定義）は行わない。Interface/Traitは、テスト時のモックや実装差し替えが明確に必要な外部I/O境界（`repository` 等）にのみ定義する。
3. **迷ったときの配置基準:**
   - 入出力フォーマット・画面表示・HTTPステータス・CLIフラグ・終了コードに関係する → **1層目（Presentation）**
   - 「〜の場合はエラーにする」「〜を計算する」「〜の順序で処理する」といったアプリ固有のルール → **2層目（Core）**
   - SQL・ファイルI/O・OSコマンド実行・外部APIのURLやSDKが登場する → **3層目（Infra）**
4. **例外（小規模ツール）:**
   - 全体のコード量が300行未満で完結する単発スクリプトや単一HTMLツールに限り、無理にディレクトリ分割せず1〜2ファイルに集約してよい。
5. **`shared/` を物置にしない:**
   - `shared/` には、2つ以上の機能が実際に使っているものだけを置く。1つの機能でしか使わないものはその機能のフォルダに置き、2つ目の機能が使うときに `shared/` へ移す。
   - 業務ロジック（Core にあたるもの）は `shared/` に置かない。`shared/` に置くのは db接続・config・logger・UIパーツなどの基盤だけとする。

---

## 5. 依存の向きを機械で検査する

文章の決まりは読み飛ばされることがあるため、§2 の依存の向きはテストまたはリンターで検査する。検査は Phase 1（プロジェクトの骨格を作るフェーズ）で入れ、以後のフェーズで通し続ける。検査が落ちたときは、検査を緩めず（対象から外さず）にコードを直す。

* **検査する対象（Core）:** `features/<feature>/` の `service.*`・`model.*`（TypeScript では `schema.ts`、Kotlin では `*UseCase.kt`・`*Model.kt` も）。小規模構成で `core/` を使う場合はその下すべて。
* **Core で禁止するもの:** UI・HTTP・CLI フレームワーク、標準出力、DB・SQL のクライアント、ファイル・プロセス・ネットワークの API。
* **Presentation で禁止するもの:** DB・SQL のクライアント、外部コマンドの実行（これらは Infra を通す）。

### A. Go — `internal/archtest/arch_test.go`（標準ライブラリだけ。`go test ./...` で回る）
* `go/parser` で Core のファイルの import を読み、`os`・`os/exec`・`io/fs`・`path/filepath`・`net`・`net/http`・`database/sql`・`github.com/spf13/cobra` などに当たれば失敗させる。`go/ast` で `fmt.Print*`・`os.Stdout`・`os.Stderr` の使用も見る。
* `internal/cli/`（または `transport/http/`）の import に `database/sql`・`os/exec` があれば失敗させる。
* Go はパッケージ単位で import するため、同じ機能パッケージ内のファイルの区別はファイルごとの import で検査する。

### B. Rust — Core を別クレートに分け、`clippy.toml` で禁止する（追加のインストール不要。`cargo clippy` で回る）
* Core（`features/*/service.rs`・`model.rs` にあたるもの）を Cargo workspace の別クレート（例: `crates/<app>-core`）に分ける。Core のクレートの `Cargo.toml` には UI・CLI（`clap`）・DB（`rusqlite`・`sqlx`）・HTTP（`reqwest`）などのクレートを書かない（書かなければ import できない）。
* Core のクレートの直下に `clippy.toml` を置き、`disallowed-methods`・`disallowed-types`・`disallowed-macros` で `std::fs::*`・`std::process::Command`・`std::net::*`・`std::io::stdout`・`println!`・`eprintln!`・`print!` などを禁止する。clippy は型を解決して検査するので、`use ... as` の別名でも取りこぼさない。
* Presentation（`src/cli/`・`routes/`・`main.rs`）は本体のクレートに置き、DB・SQL のクライアントや外部コマンドの実行は Infra（別クレートまたは本体の `infra` モジュール）を通す。
* 小規模で 1 クレートのままにする場合は、`tests/architecture.rs` で Core のファイルの文字列を検査してよい（別名やマクロ内は取りこぼすため、近似の検査であることを 03 に書く）。

### C. TypeScript — dependency-cruiser（Biome / ESLint のどちらでも使える。`npm run lint` で `depcruise src` も回す）
* `.dependency-cruiser.cjs` の `forbidden` に、Core（`src/features/*/service.ts`・`schema.ts`）から `node:*`・`fs`・`child_process`・`http`・`electron`・UI フレームワーク・DB クライアントへの依存を禁止するルールを書く。
* `src/features/*/components/` から `repository.ts`・`node:*`・`electron` への依存を禁止する（Electron の Renderer は Node の API を使えないので、Main プロセスの service を IPC で呼ぶ）。
* 標準出力（`console.*`）は依存では検査できないので、Core のファイルにリンターの `noConsole`（Biome）または `no-console`（ESLint）をかける。

### D. Python — `tests/test_architecture.py`（標準ライブラリの `ast` を使い、`uv run --project . --no-env-file --locked --isolated --no-default-groups --group reifu-verify pytest -m "not slow" tests/test_architecture.py` で回る）
* プロジェクトルートは `Path(__file__).resolve().parents[1]` で求める。新規プロジェクトのパッケージルートは `src/<package>/`。既存の異なる配置ではテスト内にルートからの相対パスを明示する。パッケージ配下の `features/*/service.py`・`features/*/model.py`・`core/**/*.py` を Core、`cli/**/*.py` を CLI として調べる。パッケージルートがなくても、Core と CLI の検査対象が合計 0 件でも失敗させる。使っていない層のディレクトリは省略できる。
* Core の禁止 import は `os`・`sys`・`subprocess`・`pathlib`・`shutil`・`io`・`socket`・`http`・`urllib`・`sqlite3`・`requests`・`httpx`・`argparse`・`click`・`typer`・`importlib`・`torch`・`transformers`・GUI ツールキット（`tkinter` 等）・ネイティブドライバ依存ライブラリ（`sounddevice` 等）と各サブモジュール、およびプロジェクト内の `cli`・各機能の `repository.py`・I/O や OS 操作を含む `shared/` 基盤モジュール（`path_guard`・`manifest_io` 等）。CLI では `sqlite3`・`subprocess` と各サブモジュールの直接 import を禁止する。
* AST の `Import` と `ImportFrom` を全スコープで調べ、`as` で付けた別名にかかわらず元の名前を照合する。相対 import は対象ファイルのパッケージと `level` から解決する。`from . import repository as repo`、`from ..feature_b.repository import load`、`from <package>.features.feature_a import repository` も検出対象とする。Core では組み込みの `print(...)`・`open(...)`・`__import__(...)` の直接呼び出しも禁止する。推移 import や実行時の間接参照は対象外とする。
* 違反時はルート相対パス・行番号・禁止対象を報告する。このテストには `slow` を付けない。Phase 1 の最小構成では規約に沿った Core を少なくとも 1 ファイル置く。

### E. Kotlin（Android） — JVM 単体テスト（`app/src/test/java/<pkg>/ArchitectureTest.kt`。`./gradlew testDebugUnitTest` で回る）
* JVM 単体テストで Core 層（`features/*/*UseCase.kt`・`*Model.kt` または `core/`）のソースコードの `import` を走査し、`android.*`・`androidx.compose.*`・`androidx.room.*`・`androidx.datastore.*`・HTTP クライアント（`retrofit2.*`・`okhttp3.*`・`io.ktor.client.*`）・`java.io.File` などの禁止依存や `println` 呼び出しがあれば失敗させる。
* Presentation 層（`*Screen.kt`・`*ViewModel.kt`・`ui/`）の `import` に DB（`androidx.room.*`・`android.database.*`）や HTTP クライアントの直接参照があれば失敗させる（必ず Core / Repository 境界を通す）。
* マルチモジュール構成にする場合は、Core を純粋な Kotlin/JVM モジュール（`plugins { kotlin("jvm") }`）として切り出し、Android SDK・Compose・Room を依存に含めないことでコンパイル時に遮断する。
