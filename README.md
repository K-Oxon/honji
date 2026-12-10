# 本字（`honji`）

**本字（`honji`）** は、「`改ざん` → 改竄」「`編集` → 編輯」のように、交ぜ書きや同音書きかえ・別字統合を検知し、本来の漢字表記へ戻す Rust 製の決定論的な日本語 Linter です。

LLM や外部形態素解析器に依存せず単一辞書（Single Source of Truth）と純 Rust 製コアエンジン（`honji-core`）で動作し、CLI・ネイティブ LSP・日本語 IME 辞書書き出し・WebAssembly（Web 試用版および各種拡張向け基盤）へ一貫した検査規範を提供します。

[デモ](https://k-oxon.github.io/honji/)

## 設計思想

1. **語義・語源の復元に注力する**  
   交ぜ書き、同音の別漢字への置きかえ、当用漢字表・同字体表における別字統合によって語の構成素や本来の字義が失われた語を対象とします。
2. **適合率を再現率より優先する（Precision over Recall）**  
   文脈による誤検知や、コードブロック・Markdown リンク・固有名詞・法令名の破壊を防ぐことを最優先とします。複数の本字が文脈によって分かれる語や同形衝突の恐れがある語は、無条件の自動置換を行わず提案（`suggest`）に留めます。
3. **完全決定論・外部実行時依存なし**  
   検査および書き戻しは大規模言語モデルや外部形態素解析器に依存せず、内蔵辞書と決定論的アルゴリズムのみで完結します。
4. **原文の非破壊保存**  
   自動修正は合致した箇所のみを置きかえ、範囲外のバイト列（UTF-8 BOM、LF／CRLF 改行、末尾改行、Unicode 正規化形）を一切改変しません。
5. **v1 における対象外事項と収録基準**  
   次の表記は対象外とします。(1) `國` や `學` のような単なる画数削減の新字体の旧字体化、(2) 字義の変わらない表外漢字の字体揺れ、(3) 現代語として完全に定着した語（`台風`、`連合` 等）および書きかえ後の表記の方が古くから通用する語（`回転`、`注文`、`欲`、`座`、`火炎` 等）の強制的な差し戻し。提案する表外字には原則として表外漢字字体表の「印刷標準字体」を採用し、当用漢字以前の旧字体や慣用表記を扱う規則では対応する字形を用います。

## 3 つの Tier とプロファイル

表記の性質と厳格度に応じて、辞書規則を 3 段階の Tier に分類しています。

| Tier | 対象領域 | 代表例（括弧内は差し戻し前の表記） | 既定の重大度 |
| :--- | :--- | :--- | :--- |
| **Tier 1** | 交ぜ書きの是正（2010年改定常用漢字表で表内字になった字、および表外字） | 毀損（`き損`）、改竄（`改ざん`）、破綻（`破たん`）、𠮟責（`しっ責`） | `warning` |
| **Tier 2** | 1956年「同音の漢字による書きかえ」および新聞・学術慣用書きかえの差し戻し | 編輯（`編集`）、稀釈（`希釈`）、車輛（`車両`）、蒐集（`収集`） | `info` |
| **Tier 3** | 当用漢字表・同字体表における別字統合の分離 | 辨別（`弁別`）、花瓣（`花弁`）、辯護（`弁護`）、豫定（`予定`） | `hint` |

### 厳格度プロファイル（`--profile`）

* **`conservative`（既定）**: **Tier 1 のみ**を有効化します。`改竄`・`捏造`・`冤罪`・`譴責`・`梱包` のように表外漢字へ書き戻す規則も含むため、公用文・新聞用語集・JIS 規格等の表記基準とは意図的に方針が異なります。運用方針に合わない規則は `disabled_rules` で個別無効化するか、`--fix` なし（診断のみ）で調整してください。
* **`standard`**: **Tier 1 + Tier 2** を有効化します。同音書きかえを本来の漢字へ戻したい文章に適しています。
* **`purist`**: **Tier 1 + Tier 2 + Tier 3**（`予` ← `豫` や `余` ← `餘` などの一対一統合を含む）をすべて有効化します。

### 修正安全性（`fix`）の分類

* **`safe`**: 語義・文脈の曖昧さがなく、自動置換しても誤変換の恐れが極めて低い規則です（`honji check --fix` の既定対象）。
* **`unsafe`**: 対象語としての曖昧さは低いものの、文体方針や現代の慣用表記と競合し得る規則です（`--fix --unsafe-fixes` 指定時のみ自動置換します）。
* **`suggest`**: 複数の本字候補が文脈で分かれる語、または別語・和語との同形衝突を防ぐため機械的な自動置換を行わない規則です（診断と Quick Fix 候補の提示のみ）。

### 字体プロファイル（`--glyph-profile`）

* **`standard`（既定）**: 表外漢字字体表に基づく印刷標準字体（`瀆`、`繫`、`顚` 等）および 2010 年改定常用漢字表の通用字体（`剝`、`塡`、`頰`、`𠮟` 等）を提案します。
* **`x0208`**: JIS X 0208 環境や古い端末・組版環境向けに、互換字体（`涜`、`繋`、`顛`、`剥`、`填`、`頬`、`叱` 等）へ変換して出力します。

## インストールとビルド

### 1. GitHub Releases から取得（推奨）

[GitHub Releases](https://github.com/K-Oxon/honji/releases) に主要環境向けのビルド済み単一バイナリを配布しています。辞書データはバイナリに内蔵されているため、追加のランタイムや外部辞書ファイルの導入は不要です（CLI・LSP・IME 書き出しすべてを単一バイナリで実行できます）。

対応ターゲット：`aarch64-apple-darwin`（macOS Apple Silicon）、`x86_64-apple-darwin`（macOS Intel）、`x86_64-unknown-linux-gnu`（Linux x86_64）、`x86_64-pc-windows-msvc`（Windows x86_64）。

```bash
# macOS (Apple Silicon) v0.1.0 の取得例
curl -fLO https://github.com/K-Oxon/honji/releases/download/v0.1.0/honji-v0.1.0-aarch64-apple-darwin.tar.gz
curl -fLO https://github.com/K-Oxon/honji/releases/download/v0.1.0/SHA256SUMS.txt
shasum -a 256 -c --ignore-missing SHA256SUMS.txt

tar -xzf honji-v0.1.0-aarch64-apple-darwin.tar.gz
install -m 755 honji-v0.1.0-aarch64-apple-darwin/honji /usr/local/bin/honji
```

> **補足（macOS）**: ブラウザ経由でダウンロードした場合に Gatekeeper の検疫属性が付与されるときは、`xattr -d com.apple.quarantine ./honji` で解除できます。

### 2. Cargo でソースからビルド

ソースからビルドする場合は Rust 1.85 以降（2024 edition 対応版）が必要です。

```bash
# リポジトリから CLI バイナリ（honji）を導入
cargo install --path crates/honji-cli

# あるいはワークスペースをビルドして実行
cargo build --release -p honji-cli
```

## CLI の使い方

### 検査・自動修正・差分確認

引数にディレクトリを指定（または省略して `.` を走査）した場合、拡張子 `.md`・`.markdown`（Markdown）および `.txt`（プレーンテキスト）のファイルを検査対象とします（明示的に単一ファイルを指定する場合は `--input-format markdown|plain` で他拡張子も対象にできます）。

```bash
# カレントディレクトリ配下を検査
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

#### 終了コード

* `0`: 検査が完了し、`--fail-on`（既定 `hint`）以上の指摘がない状態（`--fix` 時は残存指摘なし、`--diff` 時は適用可能な差分なし）。
* `1`: `--fail-on` 以上の指摘が残存している状態（`--fix` 適用後に `suggest` や未指定の `unsafe` 指摘が残った場合、および `--diff` 時に適用可能な差分がある場合を含む）。
* `2`: コマンド引数エラー、設定・辞書エラー、I/O エラー、安全上の制約違反、非冪等修正の検出などの実行時エラー。

### ルールの参照・辞書検証

```bash
# 有効なルール一覧を表示（table / json）
honji rules list --profile standard --format table

# 個別ルールの解説ノート・典拠・例文を表示
honji rules explain kaizan

# 組み込み辞書・追加辞書の整合性を検証
honji dict validate
```

### 出力形式（`--format`）

* `pretty`（既定）: 表記の経緯や字義の解説ノートと候補を人間向けに整形表示します。
* `efm`: 1行1指摘の形式（`path:line:col: [tier/id] ...`）で出力します。
* `json`: [`schemas/diagnostics.v1.schema.json`](./schemas/diagnostics.v1.schema.json) に準拠した決定論的 JSON を出力します。
* `github`: GitHub Actions ワークフローコマンドを出力します。
* `sarif`: SARIF 2.1.0 形式を出力します（GitHub Code Scanning 連携用）。

## エコシステム連携

### 1. ネイティブ LSP サーバー（`honji lsp`）

`lsp-server` による軽量な同期型 Language Server を単一バイナリに内蔵しています（UTF-16 位置基準、Full 同期）。Quick Fix、保存時一括修正（`source.fixAll.honji` — `safe` 規則のみ適用）、および解説ノートの Hover 表示に対応します。

#### Neovim（`vim.lsp.config` / Neovim 0.11+）設定例

```lua
vim.lsp.config('honji', {
  cmd = { 'honji', 'lsp' },
  filetypes = { 'markdown', 'text' },
  root_markers = { 'honji.toml', '.git' },
})
vim.lsp.enable('honji')
```

#### Zed 設定例

Zed で `honji lsp` を利用するには、Zed の `settings.json` に加えて、`honji` 言語サーバーを登録する Zed 拡張（Extension）の導入が必要です（本リポジトリには Zed／VS Code 向けのクライアント拡張本体は同梱していないため、各エディタ側の言語サーバー登録用拡張を別途用意してください）。

```json
{
  "lsp": {
    "honji": {
      "binary": {
        "path": "honji",
        "arguments": ["lsp"]
      }
    }
  },
  "languages": {
    "Markdown": {
      "language_servers": ["honji", "..."]
    },
    "Plain Text": {
      "language_servers": ["honji", "..."]
    }
  }
}
```

### 2. 日本語 IME 辞書書き出し（`honji export ime`）

通常変換の候補汚染を防ぐため、IME 書き出しの既定対象は `tier1` のみとなっています（必要に応じて `--tier` や `--profile` を指定してください）。v1 では活用の誤登録を防ぐため動詞規則を除外し、名詞・サ変名詞・形容動詞・語句を対象とします。`--prefix <文字列>` を指定すると、書き出す読みの先頭に接頭辞を付与して通常の変換候補と分離できます。

```bash
# macOS 日本語 IM 追加辞書テキスト（単体環境での差し替えが容易な推奨形式）
honji export ime --target macos-text --output honji-macos.txt

# macOS ユーザ辞書 .plist
honji export ime --target macos --output honji-mac.plist

# Google 日本語入力 / Mozc（4列 TSV、接頭辞付き・サジェストのみの例）
honji export ime --target google --output honji-mozc.txt
honji export ime --target mozc --prefix "ほんじ" --suggest-only --output honji-mozc-suggest.txt

# SKK 辞書（UTF-8 / EUC-JP）
honji export ime --target skk --output SKK-JISYO.honji
honji export ime --target skk --encoding euc-jp --glyph-profile x0208 --output SKK-JISYO.honji.eucjp

# Microsoft IME テキスト辞書（UTF-16LE BOM 付き・CRLF）
honji export ime --target msime --output honji-msime.txt
```

#### IME ごとの導入上の注意

* **macOS（`macos` `.plist`）**: ユーザ辞書には辞書単位の名前空間がなく一括削除が難しいため、取り込み前に既存の一覧をドラッグして控えを取ることを推奨します。また、iCloud 同期では数百件以上の一括投入で反映遅延が起きる場合があるため、Mac 単体運用では差し替えが容易な `macos-text` 形式を推奨します。
* **Google 日本語入力 / Mozc**: 同名辞書へ再取り込みすると追記・重複となるため、更新時は既存の `honji` 辞書を削除してから新規辞書として取り込んでください。先頭 `#` はコメント構文と衝突するため `--prefix` では使用できません。
* **SKK**: 個人辞書へ直接統合せず、`SKK-JISYO.honji` 等の独立辞書ファイルとして追加設定してください。先頭や途中の `;`・`>`・`/`、および送りあり見出しと衝突する末尾 ASCII 英小文字は SKK 構文上特殊な意味を持つため、`--prefix` では使用できません。
* **Microsoft IME**: 文字化け防止のため UTF-16LE（BOM あり・CRLF）形式で出力します。

### 3. WebAssembly（`honji-wasm`）と Web 試用版

`crates/honji-wasm` は `honji-core` を WebAssembly（`--target web` / `--target nodejs`）へ公開し、Obsidian プラグイン（CodeMirror 6）や textlint ルール等のクライアント側統合に利用できる `HonjiLinter` API を提供します。

[`packages/web-playground`](./packages/web-playground) には、ブラウザ内で完結し入力文章を外部へ一切送信しない静的試用サイトを同梱しています（GitHub Pages へ自動公開されます）。手元での起動方法は [`packages/web-playground/README.md`](./packages/web-playground/README.md) を参照してください。

### 4. textlint カスタムルールとしての利用（`honji-wasm`）

npm パッケージとしての単体配布は行っていませんが、`honji-wasm` を Node.js 向けにビルドすれば、手元のローカルカスタムルールとして textlint へ組み込めます。

```bash
# リポジトリ直下で Node.js 向け WASM パッケージを生成
(cd crates/honji-wasm && wasm-pack build --target nodejs --release --out-dir ../../pkg-node --no-default-features)
```

`honji-textlint-rule.cjs` を用意し、textlint 側の AST 走査でコードブロックやリンク等を除外した本文ノードに `HonjiLinter` を適用します（`startOffset` / `endOffset` は 0 起算 UTF-16 単位のため、そのまま `fixer.replaceTextRange` へ渡せます）。

```javascript
const { RuleHelper } = require("textlint-rule-helper");
const { HonjiLinter } = require("./pkg-node/honji_wasm.js");

function reporter(context, options = {}) {
  const { Syntax, RuleError, fixer, getSource } = context;
  const helper = new RuleHelper(context);
  const linter = new HonjiLinter(
    JSON.stringify({
      schema_version: 1,
      profile: options.profile ?? "standard",
      glyph_profile: options.glyphProfile ?? "standard",
    })
  );
  const allowUnsafe = Boolean(options.unsafeFixes);

  return {
    [Syntax.Str](node) {
      if (
        helper.isChildNode(node, [
          Syntax.Code,
          Syntax.CodeBlock,
          Syntax.Link,
          Syntax.BlockQuote,
        ])
      ) {
        return;
      }
      const text = getSource(node);
      const diagnostics = linter.check(text, { format: "plain" });
      for (const diag of diagnostics) {
        const primary = diag.suggestions[0]?.text;
        const canFix =
          primary &&
          (diag.fix === "safe" || (allowUnsafe && diag.fix === "unsafe"));
        const candidates = diag.suggestions.map((s) => s.text).join(" / ");
        const message = candidates
          ? `「${diag.pattern}」は「${candidates}」が本字表記です（${diag.ruleId}）`
          : `${diag.pattern}（${diag.ruleId}）`;
        context.report(
          node,
          new RuleError(message, {
            index: diag.startOffset,
            fix: canFix
              ? fixer.replaceTextRange(
                  [diag.startOffset, diag.endOffset],
                  primary
                )
              : undefined,
          })
        );
      }
    },
  };
}

module.exports = {
  linter: reporter,
  fixer: reporter,
};
```

```json
{
  "rules": {
    "./honji-textlint-rule.cjs": {
      "profile": "standard"
    }
  }
}
```

## 設定ファイル（`honji.toml`）

検査対象パスから親階層へ辿り、`.git`（ディレクトリまたはファイル）が存在する最寄りのディレクトリを**ワークスペース境界（ルート）**とします（Git 管理外の場合は対象パスが属するディレクトリを境界とします）。境界内で最初に見つかった `honji.toml` を読み込みます。`--config <PATH>` を指定した場合は自動探索を停止してその設定を適用します。設定項目全体のスキーマは [`schemas/config.schema.json`](./schemas/config.schema.json) を参照してください。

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

### 追加辞書（`extra_dictionaries`）のスキーマ

プロジェクト固有の追加辞書（TOML／JSON）は [`schemas/dictionary.schema.json`](./schemas/dictionary.schema.json) に準拠します。文脈ガードのうち、`not_followed_by` は `pattern` 直後の先頭文字列または文字種クラス（`@kanji`、`@hiragana`、`@katakana`、`@ascii`、`@punct`、`@space`、`@bos`、`@eos`）で前方一致判定を行い、`exclude` は `pattern` を部分文字列として含む除外語句全体（例: `"短編集"`）と重なる一致を抑止します。

### インライン抑止コメント

Markdown またはプレーンテキスト内で、特定箇所の指摘を抑止できます。

```markdown
<!-- honji-disable-next-line kison -->
この行の `き損` は原文資料の表記のまま残します。

<!-- honji-disable -->
この区間では指摘をすべて抑止します。
<!-- honji-enable -->
```

### 安全上の制約

他者が管理するリポジトリを clone してエディタで開いたり `honji check --fix` を実行したりしても、仕込まれた設定やリンクによって意図しない書きかえが起きないよう、既定で次の制約を設けています。

* **追加辞書での自動修正は既定で無効**: `honji.toml` から自動読み込みされた `extra_dictionaries` は指摘のみを行います。手元の信頼できるプロジェクトで追加辞書の自動修正も有効にしたい場合は、実行時に `--trust-extra-dictionaries` を明示してください。
* **プロジェクト外への参照・リンク経由の書きかえを拒否**: 自動探索された `honji.toml` からプロジェクト外（`..` 等）の辞書を参照すること、およびシンボリックリンク・ハードリンク先を `--fix` で上書きすることはできません。
* **CI で設定を固定したい場合**: プルリクエスト内で `honji.toml` が変更されても検査基準が変わらないよう、`--config .github/honji.ci.toml` のように設定ファイルを明示指定できます。

## 適合性テスト・CI

* [`fixtures/conformance/`](./fixtures/conformance): `honji-core` / `honji-cli` / `honji-wasm` 間で共有する適合性テストデータ（Markdown 除外領域、UTF-8 BOM／CRLF／非 BMP UTF-16 座標、重複抑止、非冪等修正の検出、NFD および異体字セレクタ境界）。
* [`.github/workflows/ci.yml`](./.github/workflows/ci.yml): ワークスペース全体のテスト、Clippy、`wasm32-unknown-unknown` ビルド確認、組み込み辞書検証、および `README.md` 自身の `purist` 検査を自動実行します。

---

## ライセンス

* ソースコード（`crates/` および周辺スクリプト）: [Apache License 2.0](./LICENSE)
* 辞書データ（`crates/honji-core/dictionaries/`）: [CC0 1.0 Universal](./LICENSE-DICTIONARY)
