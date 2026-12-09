# ADR-001: 二重起動の防止に tauri-plugin-single-instance を使う

Date: 2026-12-10

## Status

Accepted

## Context

ju はタスクトレイに常駐し、設定ウインドウの × では終了せずに隠す（Tauri の `window.hide()`）。

これまでは、Windows の名前付き mutex で二重起動を検出していた。2 つ目の ju は、タイトル「ju Settings」で設定ウインドウを探し、Win32 の `ShowWindow` で直接表示してから終了していた。この方法では、Tauri（tao）がウインドウを隠したままだと思い込む。そのあと × を押すと `hide()` が何もせず、ウインドウを閉じられなかった。

検討した案:

* **自前の mutex のまま、動いている ju へウインドウメッセージで「表示して」と送る**: 依存は増えないが、Windows 専用の受け渡しのコードが増える。macOS は別に作る必要がある。採らなかった。
* **`tauri-plugin-single-instance`（Tauri 公式）**: 2 つ目の起動を、すでに動いている ju のコールバックで受け取れる。Windows と macOS の両方で動く。

## Decision

`tauri-plugin-single-instance` を最初のプラグインとして登録する。2 つ目の起動を受け取ったら、トレイの「設定」と同じ `reveal_main_window`（`unminimize` → `show` → `set_focus`）で設定ウインドウを出す。自前の `SingleInstanceGuard` と `focus_existing_window` は削除する。

## Consequences

* ウインドウの表示と非表示がいつも Tauri を通るので、× で隠す動作と表示の状態がずれなくなる。
* 依存が 1 つ増える。
* タイトルでウインドウを探さなくなるので、同じタイトルのほかのウインドウを誤って前に出すことがなくなる。
