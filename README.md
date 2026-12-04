# 本字（`honji`）

**本字（`honji`）** は、戦後の国語改革や報道基準によって字義・語源が損なわれた日本語表記（交ぜ書き・同音による書きかえ・別字統合）を検知し、本来の漢字表記への書き戻しを提案・自動適用する**決定論的 Linter／辞書基盤**です。

単一の辞書（Single Source of Truth）と純 Rust 製コアエンジン（`honji-core`）を核として、CLI・ネイティブ LSP・日本語 IME 辞書書き出し・WebAssembly（Web 試用版および各種拡張向け基盤）へ一貫した検査規範を提供します。

---

## 設計思想

1. **語義・語源の回復に注力する**  
   交ぜ書き、同音の別漢字への置きかえ、当用漢字字体表における別字統合によって語の構成素や本来の字義が失われた語を対象とします。
2. **適合率を再現率より優先する（Precision over Recall）**  
   文脈による誤検知や、コードブロック・Markdown リンク・固有名詞・法令名の破壊を防ぐことを最優先とします。複数の本字が文脈によって分かれる語や活用に伴う誤認の恐れがある語は、無条件の自動置換を行わず提案（`suggest`）に留めます。
3. **完全決定論・外部実行時依存なし**  
   検査および書き戻しは大規模言語モデルや外部形態素解析器に依存せず、検証済みの辞書と決定論的アルゴリズムのみで完結します。
4. **原文の非破壊保存**  
   自動修正は合致した箇所のみを置きかえ、範囲外のバイト列（UTF-8 BOM、LF／CRLF 改行、末尾改行、Unicode 正規化形）を一切改変しません。
5. **v1 における対象外事項**  
   `國` や `學` のような単なる画数削減の新字体の旧字体化、字義の変わらない表外漢字の字体揺れ、ならびに現代語として完全に定着した語（`台風`、`連合` など）の強制的な差し戻しは行いません。提案する表外字には原則として表外漢字字体表の「印刷標準字体」を採用します。

---

## 3 つの Tier とプロファイル

表記の性質と厳格度に応じて、辞書規則を 3 段階の Tier に分類しています。

| Tier | 対象領域 | 代表例（括弧内は差し戻し前の表記） | 既定の重大度 |
| :--- | :--- | :--- | :--- |
| **Tier 1** | 交ぜ書きの是正（常用漢字表改定で書ける字・表外字） | 毀損（`き損`）、改竄（`改ざん`）、破綻（`破たん`）、𠮟責（`しっ責`） | `warning` |
| **Tier 2** | 1956年「同音の漢字による書きかえ」等の差し戻し | 編輯（`編集`）、稀釈（`希釈`）、車輛（`車両`）、蒐集（`収集`） | `info` |
| **Tier 3** | 当用漢字字体表における別字統合の分離 | 辨別（`弁別`）、花瓣（`花弁`）、辯護（`弁護`）、豫定（`予定`） | `hint` |

### 厳格度プロファイル（`--profile`）

* **`conservative`（既定）**: **Tier 1 のみ**を有効化します。技術文書や一般記事にも安全に導入できます。
* **`standard`**: **Tier 1 + Tier 2** を有効化します。同音書きかえを本来の漢字へ戻したい文章に適しています。
* **`purist`**: **Tier 1 + Tier 2 + Tier 3**（`予` ← `豫` や `余` ← `餘` などの一対一統合を含む）をすべて有効化します。

### 字体プロファイル（`--glyph-profile`）

* **`standard`（既定）**: 表外漢字字体表に基づく印刷標準字体（`瀆`、`繫`、`剝`、`塡`、`頰`、`𠮟` 等）を提案します。
* **`x0208`**: JIS X 0208 環境や古い端末・組版環境向けに、代替字体（`涜`、`繋`、`剥`、`填`、`頬`、`叱`）へ変換して出力します。

---

## インストールと構築

Rust ツールチェーン（2024 edition 対応版）が必要です。

```bash
# リポジトリから CLI バイナリ（honji）を導入
cargo install --path crates/honji-cli

# あるいはワークスペースをビルドして実行
cargo build --release -p honji-cli
```

---

## CLI の使い方

### 検査・自動修正・差分確認

```bash
# カレントディレクトリ配下を検査（終了コード: 0=問題なし, 1=指摘あり, 2=エラー）
honji check

# 厳格度プロファイルを指定して Markdown ファイルを検査
honji check --profile standard README.md

# 安全な規則（fix = "safe"）のみ自動で書き戻す
honji check --fix docs/

# 変更対象を確認する（ファイルは書き換えず unified diff を標準出力へ出す）
honji check --diff docs/

# 安全でない規則（fix = "unsafe"）も一括置換に含める場合
honji check --fix --unsafe-fixes docs/

# 標準入力を修正し、本文のみを標準出力・残存指摘を標準エラー出力へ流す
cat draft.md | honji check --fix - --stdin-filename draft.md
```

### ルールの参照・辞書検証

```bash
# 有効なルール一覧を表示（table / json）
honji rules list --profile standard --format table

# 個別ルールの語源ノート・典拠・例文を表示
honji rules explain kaizan

# 組み込み辞書・追加辞書の整合性を検証
honji dict validate
```

### 出力形式（`--format`）

* `pretty`（既定）: 典拠照合済みの語源ノートと候補を人間向けに整形表示します。
* `efm`: 1行1指摘の形式（`path:line:col: [tier/id] ...`）で出力します。
* `json`: [`schemas/diagnostics.v1.schema.json`](./schemas/diagnostics.v1.schema.json) に準拠した決定論的 JSON を出力します。
* `github`: GitHub Actions ワークフローコマンドを出力します。
* `sarif`: SARIF 2.1.0 形式を出力します（GitHub Code Scanning 連携用）。

---

## 設定ファイル（`honji.toml`）と信頼境界

検査対象ファイルから親階層へ遡り、ワークスペース境界内で最初に見つかった `honji.toml` を読み込みます。`--config <PATH>` を指定した場合は自動探索を停止してその設定を適用します。

```toml
schema_version = 1

profile = "conservative"        # "conservative" | "standard" | "purist"
glyph_profile = "standard"      # "standard" | "x0208"
quote_policy = "skip"           # "skip" | "suggest" | "check"（Markdown 引用行の扱い）
flavor = "gfm"                  # "commonmark" | "gfm" | "obsidian"

disabled_rules = ["henshu"]
ignore_patterns = ["社内固有語"]
extra_dictionaries = ["./dictionaries/team_rules.toml"]
exclude_paths = ["vendor/**", "archive/**"]

[severity]
tier1 = "warning"
tier2 = "info"
tier3 = "hint"
```

### インライン制御コメント

Markdown またはプレーンテキスト内で、特定箇所の指摘を抑止できます。

```markdown
<!-- honji-disable-next-line kison -->
この行の `き損` は原文資料の表記のまま残します。

<!-- honji-disable -->
この区間では指摘をすべて抑止します。
<!-- honji-enable -->
```

### 信頼境界（Untrusted Repository 対策）

* プロジェクト内の `honji.toml` から自動読み込みされた `extra_dictionaries` は、**既定で診断専用**となり、`honji check --fix` や LSP の一括修正では書き換えを実行しません。
* 追加辞書の自動修正を有効にするには、実行側で明示的に `--trust-extra-dictionaries` を指定する必要があります（`honji.toml` 側から信頼フラグを付与することは禁止されています）。
* 自動探索された `honji.toml` からはワークスペース境界外へのパス参照（`..` による脱出やシンボリックリンク越え）およびシンボリックリンクに対する `--fix` を拒否します。
* CI の必須ゲートでは、PR 内の `honji.toml` 改変による規則無効化を防ぐため、`--config .github/honji.ci.toml` のように保護された設定ファイルを明示指定する運用を推奨します。

---

## エコシステム連携

### 1. ネイティブ LSP サーバー（`honji lsp`）

`lsp-server` による軽量な同期型 Language Server を単一バイナリに内蔵しています（UTF-16 位置基準、Full 同期）。Quick Fix、保存時一括修正（`source.fixAll.honji` — `safe` 規則のみ適用）、および語源ノートの Hover 表示に対応します。

#### Neovim（`vim.lsp.config` / Neovim 0.11+）設定例

```lua
vim.lsp.config('honji', {
  cmd = { 'honji', 'lsp' },
  filetypes = { 'markdown', 'text' },
  root_markers = { 'honji.toml', '.git' },
})
vim.lsp.enable('honji')
```

VS Code や Zed 等のエディタからも、`honji lsp` を標準入出力経由で呼び出す拡張・設定により利用できます。

### 2. 日本語 IME 辞書書き出し（`honji export ime`）

通常変換の候補汚染を防ぐため、IME 書き出しの既定対象は `tier1` のみとなっています（必要に応じて `--tier` や `--profile` を指定してください）。v1 では活用の誤登録を防ぐため動詞規則を除外し、名詞・サ変名詞・形容動詞・語句を対象とします。

```bash
# macOS 日本語 IM 追加辞書テキスト（単体環境での差し替えが容易な推奨形式）
honji export ime --target macos-text --output honji-macos.txt

# macOS ユーザ辞書 .plist
honji export ime --target macos --output honji-mac.plist

# Google 日本語入力 / Mozc（4列 TSV）
honji export ime --target google --output honji-mozc.txt
honji export ime --target mozc --suggest-only --output honji-mozc-suggest.txt

# SKK 辞書（UTF-8 / EUC-JP）
honji export ime --target skk --output SKK-JISYO.honji
honji export ime --target skk --encoding euc-jp --glyph-profile x0208 --output SKK-JISYO.honji.eucjp

# Microsoft IME テキスト辞書（UTF-16LE BOM 付き・CRLF）
honji export ime --target msime --output honji-msime.txt
```

#### IME ごとの導入上の注意

* **macOS（`macos` `.plist`）**: ユーザ辞書には辞書単位の名前空間がなく一括削除が難しいため、取り込み前に既存の一覧をドラッグして控えを取ることを推奨します。また、iCloud 同期では数百件以上の一括投入で反映遅延が起きる場合があるため、Mac 単体運用では差し替えが容易な `macos-text` 形式を推奨します。
* **Google 日本語入力 / Mozc**: 同名辞書へ再取り込みすると追記・重複となるため、更新時は既存の `honji` 辞書を削除してから新規辞書として取り込んでください。
* **SKK**: 個人辞書へ直接統合せず、`SKK-JISYO.honji` 等の独立辞書ファイルとして追加設定してください。先頭 `;` や `>` は SKK 構文上特殊な意味を持つため `--prefix` では禁止されています。
* **Microsoft IME**: 文字化け防止のため UTF-16LE（BOM あり・CRLF）形式で出力します。

### 3. WebAssembly（`honji-wasm`）と Web 試用版

`crates/honji-wasm` は `honji-core` を WebAssembly（`--target web` / `--target nodejs`）へ公開し、Obsidian プラグイン（CodeMirror 6）や textlint ルール等のクライアント側統合に利用できる `HonjiLinter` API を提供します。

[`packages/web-playground`](./packages/web-playground) には、ブラウザ内で完結し入力文章を外部へ一切送信しない静的試用サイトを同梱しています（GitHub Pages へ自動公開されます）。手元での起動方法は [`packages/web-playground/README.md`](./packages/web-playground/README.md) を参照してください。

---

## 適合性テスト・CI

* [`fixtures/conformance/`](./fixtures/conformance): `honji-core` / `honji-cli` / `honji-wasm` 間で共有する適合性テストデータ（Markdown 除外領域、UTF-8 BOM／CRLF／非 BMP UTF-16 座標、重複抑止、非冪等修正検出・NFD／異体字セレクタ境界）。
* [`.github/workflows/ci.yml`](./.github/workflows/ci.yml): ワークスペース全体のテスト、Clippy、`wasm32-unknown-unknown` ビルド確認、組み込み辞書検証、および `README.md` 自身の `purist` 検査を自動実行します。

---

## ライセンス

* ソースコード（`crates/` および周辺スクリプト）: [Apache License 2.0](./LICENSE)
* 辞書データ（`crates/honji-core/dictionaries/`）: [CC0 1.0 Universal](./LICENSE-DICTIONARY)
