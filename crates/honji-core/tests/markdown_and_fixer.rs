use std::collections::BTreeMap;

use honji_core::{
    BuiltinBundle, ByteSpan, CheckOptions, CompiledEngine, Config, DictionaryFile, DictionaryMeta,
    FixMode, FixSafety, GlyphFallbackFile, HonjiError, MarkdownFlavor, NoteStatus, Origin, PosTag,
    ProtectedFile, QuotePolicy, ResourceLimits, Rule, RuleTests, Suggestion, TextEdit, Tier,
};

fn make_rule(id: &str, pattern: &str, replacement: &str, fix: FixSafety) -> Rule {
    Rule {
        id: id.to_owned(),
        origin: Origin::Joyo2010,
        pattern: pattern.to_owned(),
        fix,
        pos: PosTag::Noun,
        conj: None,
        suggestions: vec![Suggestion {
            text: replacement.to_owned(),
            reading: Some("かいざん".to_owned()),
            readings: None,
            gloss: None,
        }],
        preceded_by: Vec::new(),
        not_preceded_by: Vec::new(),
        followed_by: Vec::new(),
        not_followed_by: Vec::new(),
        exclude: Vec::new(),
        note: "test note".to_owned(),
        note_status: NoteStatus::Verified,
        sources: vec!["常用漢字表(2010)".to_owned()],
        tests: RuleTests {
            hit: vec![
                [pattern.to_owned(), replacement.to_owned()],
                [format!("テスト{pattern}"), format!("テスト{replacement}")],
            ],
            pass: vec![replacement.to_owned(), "正常な文章".to_owned()],
        },
    }
}

fn synthetic_bundle(rules: Vec<Rule>) -> BuiltinBundle {
    BuiltinBundle {
        dictionary_version: "0.1.0-test".to_owned(),
        dictionaries: vec![DictionaryFile {
            schema_version: 1,
            meta: DictionaryMeta {
                tier: Tier::Tier1,
                description: "test".to_owned(),
                dictionary_version: Some("0.1.0-test".to_owned()),
            },
            rules,
            deprecated: Vec::new(),
        }],
        protected: ProtectedFile {
            schema_version: 1,
            entries: Vec::new(),
        },
        glyph_fallback: GlyphFallbackFile {
            schema_version: 1,
            x0208: BTreeMap::new(),
        },
    }
}

#[test]
fn markdown_protects_frontmatter_code_math_links_urls_and_html() {
    let bundle = synthetic_bundle(vec![make_rule("kaizan", "改ざん", "改竄", FixSafety::Safe)]);
    let engine =
        CompiledEngine::from_bundle(bundle, Config::default(), &[], ResourceLimits::default())
            .unwrap();
    let opts = CheckOptions::default();

    let md = concat!(
        "\u{FEFF}---\r\n",
        "title: 改ざん\r\n",
        "---\r\n",
        "\r\n",
        "`改ざん` と $改ざん$ と $100 改ざん。\r\n",
        "\r\n",
        "```rust\r\n",
        "let x = \"改ざん\";\r\n",
        "```\r\n",
        "\r\n",
        "[改ざん](https://example.com/改ざん \"改ざん\")\r\n",
        "[改ざん][ref1] と [改ざん][] と [改ざん]\r\n",
        "\r\n",
        "https://ja.wikipedia.org/wiki/改ざん。次の改ざん\r\n",
        "\r\n",
        "<span title=\"改ざん\">改ざん</span>と<ruby>改ざん<rt>改ざん</rt></ruby>\r\n",
        "\r\n",
        "**改ざん** と 改**ざん**。\r\n",
        "\r\n",
        "[ref1]: https://example.com/ref\r\n",
        "[改ざん]: https://example.com/collapsed\r\n",
    );

    let diags = engine.check(md, &opts).unwrap();
    let matched: Vec<&str> = diags
        .iter()
        .map(|d| &md[d.span.start..d.span.end])
        .collect();
    assert!(matched.iter().all(|&s| s == "改ざん"));
    // Expected hits:
    // 1. `$100 改ざん`
    // 2. `[改ざん](...)` label
    // 3. `[改ざん][ref1]` label
    // 4. `次の改ざん` (after raw URL)
    // 5. `<span ...>改ざん</span>` inner text
    // 6. `<ruby>改ざん<rt>...</rt></ruby>` base text
    // 7. `**改ざん**`
    assert_eq!(diags.len(), 7, "unexpected diagnostics: {diags:#?}");

    let fixed = engine.fix(md, &opts, FixMode::SafeOnly).unwrap();
    assert_eq!(fixed.edits_applied, 7);
    assert!(fixed.text.contains("title: 改ざん"));
    assert!(fixed.text.contains("`改ざん`"));
    assert!(fixed.text.contains("$改ざん$"));
    assert!(fixed.text.contains("[改竄](https://example.com/改ざん \"改ざん\")"));
    assert!(fixed.text.contains("[改竄][ref1] と [改ざん][] と [改ざん]"));
    assert!(fixed.text.contains("https://ja.wikipedia.org/wiki/改ざん。次の改竄"));
    assert!(fixed.text.contains("<span title=\"改ざん\">改竄</span>"));
    assert!(fixed.text.contains("<ruby>改竄<rt>改ざん</rt></ruby>"));
    assert!(fixed.text.contains("**改竄** と 改**ざん**。"));
}

#[test]
fn unclosed_frontmatter_and_unclosed_comment_do_not_hide_document() {
    let bundle = synthetic_bundle(vec![make_rule("kaizan", "改ざん", "改竄", FixSafety::Safe)]);
    let engine =
        CompiledEngine::from_bundle(bundle, Config::default(), &[], ResourceLimits::default())
            .unwrap();
    let opts = CheckOptions::default();

    let md = "---\ntitle: test\n\n改ざん\n\n本文 <!-- honji-disable\n\n改ざん\n";
    let diags = engine.check(md, &opts).unwrap();
    assert_eq!(diags.len(), 2);
}

#[test]
fn obsidian_wikilinks_tags_comments_callouts_block_ids_and_headings() {
    let bundle = synthetic_bundle(vec![make_rule("kaizan", "改ざん", "改竄", FixSafety::Safe)]);
    let config = Config {
        quote_policy: QuotePolicy::Suggest,
        flavor: MarkdownFlavor::Obsidian,
        ..Config::default()
    };
    let engine =
        CompiledEngine::from_bundle(bundle, config, &[], ResourceLimits::default()).unwrap();
    let opts = CheckOptions {
        flavor: MarkdownFlavor::Obsidian,
        ..CheckOptions::default()
    };

    let md = concat!(
        "# 改ざん見出し\n\n",
        "[[改ざん#節^id]] と [[改ざん|別名改ざん]] と ![[改ざん|画像]]\n",
        "本文 #改ざん/サブ 改ざん ^block-1\n",
        "%% 改ざん %%\n",
        "%% honji-disable-next-line %%\n",
        "無効行の改ざん\n",
        "> [!note] 改ざん\n",
    );

    let diags = engine.check(md, &opts).unwrap();
    // Hits:
    // 1. `# 改ざん見出し` (allow_autofix = false)
    // 2. `別名改ざん` (allow_autofix = true)
    // 3. `本文 #... 改ざん` (allow_autofix = true)
    // 4. `> [!note] 改ざん` (allow_autofix = false under QuotePolicy::Suggest)
    assert_eq!(diags.len(), 4, "diags: {diags:#?}");
    assert!(!diags[0].allow_autofix);
    assert!(diags[1].allow_autofix);
    assert!(diags[2].allow_autofix);
    assert!(!diags[3].allow_autofix);

    let fixed = engine.fix(md, &opts, FixMode::SafeOnly).unwrap();
    assert_eq!(fixed.edits_applied, 2);
    assert_eq!(fixed.remaining_diagnostics.len(), 2);
    assert!(fixed.text.starts_with("# 改ざん見出し\n"));
    assert!(fixed.text.contains("[[改ざん#節^id]] と [[改ざん|別名改竄]]"));
    assert!(fixed.text.contains("![[改ざん|画像]]"));
    assert!(fixed.text.contains("#改ざん/サブ 改竄 ^block-1"));
    assert!(fixed.text.contains("%% 改ざん %%"));
    assert!(fixed.text.contains("無効行の改ざん"));
}

#[test]
fn exclude_ranges_and_fixer_idempotency_and_errors() {
    let bundle = synthetic_bundle(vec![
        make_rule("r1", "甲", "乙", FixSafety::Safe),
        make_rule("r2", "乙丙", "丁", FixSafety::Safe),
    ]);
    let engine =
        CompiledEngine::from_bundle(bundle, Config::default(), &[], ResourceLimits::default())
            .unwrap();
    let opts = CheckOptions::default();

    // Non-idempotent chain: 甲丙 -> 乙丙 -> 丁
    let err = engine.fix("甲丙", &opts, FixMode::SafeOnly).unwrap_err();
    assert!(matches!(err, HonjiError::NonIdempotentFix { .. }));

    // Exclude ranges protects span
    let input = "甲と甲";
    let first_len = "甲".len();
    let excl_opts = CheckOptions {
        exclude_ranges: vec![ByteSpan::new(0, first_len)],
        ..CheckOptions::default()
    };
    let fixed = engine.fix(input, &excl_opts, FixMode::SafeOnly).unwrap();
    assert_eq!(fixed.text, "甲と乙");

    // apply_edits validation
    let bad_edit = TextEdit {
        span: ByteSpan::new(1, 2),
        replacement: "x".to_owned(),
        rule_id: "r1".to_owned(),
    };
    assert!(matches!(
        CompiledEngine::apply_edits("あ", &[bad_edit]),
        Err(HonjiError::InvalidEditRange { .. })
    ));

    let overlapping = vec![
        TextEdit {
            span: ByteSpan::new(0, 2),
            replacement: "a".to_owned(),
            rule_id: "r1".to_owned(),
        },
        TextEdit {
            span: ByteSpan::new(1, 3),
            replacement: "b".to_owned(),
            rule_id: "r1".to_owned(),
        },
    ];
    assert!(matches!(
        CompiledEngine::apply_edits("abc", &overlapping),
        Err(HonjiError::InvalidEditRange { .. })
    ));
}
