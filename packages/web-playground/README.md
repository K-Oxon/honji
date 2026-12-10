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
(cd crates/honji-wasm && wasm-pack build --target web --out-dir ../../packages/web-playground/pkg --no-default-features)
```

2. 静的ファイルを HTTP 経由で配信します（多くのブラウザでは CORS と MIME 型の制約により、`file://` からは ES モジュールおよび `.wasm` を読み込めません）。

```bash
python3 -m http.server 8080 --directory packages/web-playground
```

3. ブラウザで `http://localhost:8080/` を開きます。

## 主な機能

- `原稿` と `honji 適用後` を並べる見開き二頁構成（横組み時は左右並置、縦組み時はヘッダーを除き原稿・見出し・適用後すべて `writing-mode: vertical-rl` で右から左へ配置）
- 対象範囲別の傍線（実線・破線・点線）と傍記ルビ、および押下で開く付箋ポップオーバーでの字義解説と個別書き戻し
- 右側ヘッダーのコピーアイコンによる、表示中の候補（`safe` / `unsafe` / `suggest` の第一候補）をすべて反映した文章のワンクリックコピー
- 上部バーの対象範囲切り替え（既定は `すべて`、`交ぜ書き` / `書きかえ` / `すべて`）、`例文` メニュー、`設定` 小窓（`JIS X 0208 互換`・`Markdown / Plain`）
- 「本字とは」モーダルでの対象分類と規則体系の案内

> **表示フォントに関する補足**: `𠮟`（サロゲートペア／CJK 統合漢字拡張 B）・`塡`・`顚` などの字形表示は、閲覧環境の OS およびインストール済みフォントの対応状況に依存します。

## GitHub Pages への公開

`main` ブランチへの更新時に `.github/workflows/pages.yml` が `honji-wasm` をビルドし、生成物を含めて GitHub Pages へ自動公開します。初回公開時はリポジトリの **Settings → Pages → Build and deployment → Source** で **GitHub Actions** を選択してください。
