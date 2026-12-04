# 本字 honji Web 試用版（`packages/web-playground`）

外部サーバーへ文章を送信せず、ブラウザ内の WebAssembly（`honji-wasm`）だけで日本語表記の校正を試せる静的サイトです。

## 前提条件

手元で WebAssembly パッケージをビルドするには、Rust ツールチェーンに加えて `wasm32-unknown-unknown` ターゲットと `wasm-pack` が必要です。

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-pack
```

> **補足**: `wasm-pack` は内部で `wasm-bindgen-cli` を利用します。`Cargo.lock` の `wasm-bindgen` とバージョンの不整合が生じる場合は、対応するバージョンの `wasm-bindgen-cli` を導入してください。

## 手元での起動手順

以下のコマンドはすべて**リポジトリ直下（ルートディレクトリ）**で実行します。

1. `honji-wasm` を Web 向けにビルドし、`packages/web-playground/pkg` へ出力します。

```bash
(cd crates/honji-wasm && wasm-pack build --target web --out-dir ../../packages/web-playground/pkg)
```

2. 静的ファイルを HTTP 経由で配信します（多くのブラウザでは CORS と MIME 型の制約により、`file://` からは ES モジュールおよび `.wasm` を読み込めません）。

```bash
python3 -m http.server 8080 --directory packages/web-playground
```

3. ブラウザで `http://localhost:8080/` を開きます。

## 主な機能

- 厳格度（`conservative` / `standard` / `purist`）および字体（`standard` / `x0208`）の即時切り替え
- `Markdown（GFM）` と `プレーンテキスト（Plain）` の 2 形式の切り替え（CLI および `honji.toml` の `flavor` では `commonmark` / `gfm` / `obsidian` の 3 種に対応していますが、Web 試用版では代表的な GFM とプレーンテキストのみを切り替える構成です）
- 朱入れ表示と書き戻し後プレビューの比較、ならびに横組み・縦組み（`writing-mode: vertical-rl`）の切り替え
- 字義や表記の経緯を記した解説メモの表示、候補ごとの個別適用、および書き戻し結果のコピー

> **表示フォントに関する補足**: `𠮟`（サロゲートペア／CJK 統合漢字拡張 B）・`塡`・`顚` などの字形表示は、閲覧環境の OS およびインストール済みフォントの対応状況に依存します。

## GitHub Pages への公開

`main` ブランチへの更新時に `.github/workflows/pages.yml` が `honji-wasm` をビルドし、生成物を含めて GitHub Pages へ自動公開します。初回公開時はリポジトリの **Settings → Pages → Build and deployment → Source** で **GitHub Actions** を選択してください。
