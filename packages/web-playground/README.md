# 本字 honji Web 試用版（`packages/web-playground`）

外部サーバーへ文章を送信せず、ブラウザ内の WebAssembly（`honji-wasm`）だけで日本語表記の校正を試せる静的サイトです。

## 手元での起動手順

1. `honji-wasm` を Web 向けに組み立て、`packages/web-playground/pkg` へ出力します。

```bash
wasm-pack build crates/honji-wasm --target web --out-dir ../../packages/web-playground/pkg
```

2. 静的ファイルを HTTP 経由で配信します（ブラウザの仕様上、`file://` からは ES モジュールおよび `.wasm` を読み込めません）。

```bash
python3 -m http.server 8080 --directory packages/web-playground
```

3. ブラウザで `http://localhost:8080/` を開きます。

## 主な機能

- 厳格度（`conservative` / `standard` / `purist`）および字体（`standard` / `x0208`）の即時切り替え
- Markdown（GFM）と素の文書（Plain）の切り替え
- 朱入れ表示と書き戻し後の紙面対照、ならびに横組み・縦組み（`writing-mode: vertical-rl`）の切り替え
- 典拠照合済みの語源メモ表示、候補ごとの個別適用、および書き戻し結果のワンクリック複写

## GitHub Pages への公開

`main` ブランチへの更新時に `.github/workflows/pages.yml` が `honji-wasm` を組み立て、生成物を含めて GitHub Pages へ自動公開します。
