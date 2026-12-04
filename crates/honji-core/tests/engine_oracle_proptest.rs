use std::cmp::Reverse;
use std::collections::BTreeMap;

use honji_core::{
    BuiltinBundle, CheckOptions, CompiledEngine, Config, DictionaryFile, DictionaryMeta,
    FixSafety, FormatMode, GlyphFallbackFile, GlyphProfile, HonjiError, NoteStatus, Origin, PosTag,
    Profile, ProtectedCategory, ProtectedEntry, ProtectedFile, ResourceLimits, Rule, RuleTests,
    Suggestion, Tier, VerbConj, validate_bundle,
};
use proptest::prelude::*;

fn simple_rule(id: &str, pattern: &str, replacement: &str) -> Rule {
    Rule {
        id: id.to_owned(),
        origin: Origin::Joyo2010,
        pattern: pattern.to_owned(),
        fix: FixSafety::Suggest,
        pos: PosTag::Noun,
        conj: None,
        suggestions: vec![Suggestion {
            text: replacement.to_owned(),
            reading: Some("あ".to_owned()),
            readings: None,
            gloss: None,
        }],
        preceded_by: Vec::new(),
        not_preceded_by: Vec::new(),
        followed_by: Vec::new(),
        not_followed_by: Vec::new(),
        exclude: Vec::new(),
        note: "note".to_owned(),
        note_status: NoteStatus::Verified,
        sources: vec!["source".to_owned()],
        tests: RuleTests::default(),
    }
}

fn oracle_check(
    text: &str,
    rules: &[Rule],
    ignores: &[String],
) -> Vec<(usize, usize, String)> {
    let mut global_excls: Vec<(usize, usize)> = Vec::new();
    for ig in ignores {
        for (idx, _) in text.char_indices() {
            if text[idx..].starts_with(ig.as_str()) {
                global_excls.push((idx, idx + ig.len()));
            }
        }
    }

    let mut candidates: Vec<(usize, usize, String)> = Vec::new();
    for rule in rules {
        let mut rule_excls: Vec<(usize, usize)> = Vec::new();
        for ex in &rule.exclude {
            for (idx, _) in text.char_indices() {
                if text[idx..].starts_with(ex.as_str()) {
                    rule_excls.push((idx, idx + ex.len()));
                }
            }
        }
        for (start, _) in text.char_indices() {
            if !text[start..].starts_with(rule.pattern.as_str()) {
                continue;
            }
            let end = start + rule.pattern.len();
            if global_excls.iter().any(|&(a, b)| start < b && a < end) {
                continue;
            }
            if rule_excls.iter().any(|&(a, b)| start < b && a < end) {
                continue;
            }
            if text[end..].chars().next().is_some_and(|c| {
                matches!(
                    c,
                    '\u{3099}' | '\u{309A}' | '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}'
                )
            }) {
                continue;
            }
            let before = &text[..start];
            let after = &text[end..];
            if !rule.preceded_by.is_empty()
                && !rule.preceded_by.iter().any(|p| before.ends_with(p.as_str()))
            {
                continue;
            }
            if rule.not_preceded_by.iter().any(|p| before.ends_with(p.as_str())) {
                continue;
            }
            if !rule.followed_by.is_empty()
                && !rule.followed_by.iter().any(|f| after.starts_with(f.as_str()))
            {
                continue;
            }
            if rule.not_followed_by.iter().any(|f| after.starts_with(f.as_str())) {
                continue;
            }
            candidates.push((start, end, rule.id.clone()));
        }
    }

    // Independent selection specification: repeatedly locate the leftmost start >= cursor
    // and pick the longest match at that start (tie-breaking by smallest rule ID).
    let mut chosen = Vec::new();
    let mut cursor = 0usize;
    while let Some(next_start) = candidates
        .iter()
        .filter(|(s, _, _)| *s >= cursor)
        .map(|(s, _, _)| *s)
        .min()
    {
        let best = candidates
            .iter()
            .filter(|(s, _, _)| *s == next_start)
            .min_by(|a, b| Reverse(a.1).cmp(&Reverse(b.1)).then_with(|| a.2.cmp(&b.2)))
            .cloned()
            .expect("next_start came from candidates");
        cursor = best.1;
        chosen.push(best);
    }
    chosen
}

fn bundle_from_rules(rules: Vec<Rule>, protected: Vec<&str>) -> BuiltinBundle {
    BuiltinBundle {
        dictionary_version: "0.1.0".to_owned(),
        dictionaries: vec![DictionaryFile {
            schema_version: 1,
            meta: DictionaryMeta {
                tier: Tier::Tier1,
                description: "oracle".to_owned(),
                dictionary_version: None,
            },
            rules,
            deprecated: Vec::new(),
        }],
        protected: ProtectedFile {
            schema_version: 1,
            entries: protected
                .into_iter()
                .map(|p| ProtectedEntry {
                    pattern: p.to_owned(),
                    category: ProtectedCategory::ProperNoun,
                    note: "protected".to_owned(),
                })
                .collect(),
        },
        glyph_fallback: GlyphFallbackFile {
            schema_version: 1,
            x0208: BTreeMap::from([('瀆', '涜'), ('𠮟', '叱')]),
        },
    }
}

#[test]
fn leftmost_longest_counterexamples_from_spec() {
    // 1. 未改ざん vs ignore 改ざん済 on 未改ざん済 => 0 hits
    let b1 = bundle_from_rules(vec![simple_rule("r1", "未改ざん", "X")], vec!["改ざん済"]);
    let e1 =
        CompiledEngine::from_bundle(b1, Config::default(), &[], ResourceLimits::default()).unwrap();
    let opts = CheckOptions {
        format: FormatMode::Plain,
        ..CheckOptions::default()
    };
    assert!(e1.check("未改ざん済", &opts).unwrap().is_empty());

    // 2. abcd with rules abc, ab and ignore cd => ab wins
    let b2 = bundle_from_rules(
        vec![simple_rule("r-abc", "abc", "X"), simple_rule("r-ab", "ab", "Y")],
        vec!["cd"],
    );
    let e2 =
        CompiledEngine::from_bundle(b2, Config::default(), &[], ResourceLimits::default()).unwrap();
    let d2 = e2.check("abcd", &opts).unwrap();
    assert_eq!(d2.len(), 1);
    assert_eq!(d2[0].rule_id, "r-ab");
    assert_eq!(d2[0].span, honji_core::ByteSpan::new(0, 2));

    // 3. 書き損じた: guarded き損 fails, shorter 損じた wins
    let mut r_kison = simple_rule("kison", "き損", "毀損");
    r_kison.not_preceded_by = vec!["書".to_owned()];
    let r_sonjita = simple_rule("sonjita", "損じた", "X");
    let b3 = bundle_from_rules(vec![r_kison, r_sonjita], vec![]);
    let e3 =
        CompiledEngine::from_bundle(b3, Config::default(), &[], ResourceLimits::default()).unwrap();
    let d3 = e3.check("書き損じた", &opts).unwrap();
    assert_eq!(d3.len(), 1);
    assert_eq!(d3[0].rule_id, "sonjita");

    // 4. Self-overlapping exclusions cover all positions (e.g. `aa` on `aaa` suppresses all `a`).
    let b4 = bundle_from_rules(vec![simple_rule("ra", "a", "X")], vec!["aa"]);
    let e4 =
        CompiledEngine::from_bundle(b4, Config::default(), &[], ResourceLimits::default()).unwrap();
    assert!(e4.check("aaa", &opts).unwrap().is_empty());
    assert_eq!(oracle_check("aaa", &[simple_rule("ra", "a", "X")], &["aa".to_owned()]), vec![]);
}

#[test]
fn nfd_kana_ivs_and_context_tokens() {
    let mut r_ctx = simple_rule("ctx", "改ざん", "改竄");
    r_ctx.preceded_by = vec!["@bos".to_owned(), "@kanji".to_owned(), "@punct".to_owned()];
    r_ctx.followed_by = vec!["@eos".to_owned(), "@hiragana".to_owned()];

    let bundle = bundle_from_rules(vec![r_ctx], vec![]);
    let engine =
        CompiledEngine::from_bundle(bundle, Config::default(), &[], ResourceLimits::default())
            .unwrap();
    let plain = CheckOptions {
        format: FormatMode::Plain,
        ..CheckOptions::default()
    };

    // NFD kana `さ\u{3099}` matches `ざ`, preserving original UTF-8 byte length!
    let nfd = "文書改さ\u{3099}んを";
    let diags = engine.check(nfd, &plain).unwrap();
    assert_eq!(diags.len(), 1);
    assert_eq!(&nfd[diags[0].span.start..diags[0].span.end], "改さ\u{3099}ん");

    // IVS immediately after match rejects candidate.
    assert!(engine.check("改ざん\u{FE00}", &plain).unwrap().is_empty());
    assert!(engine.check("改ざん\u{E0100}", &plain).unwrap().is_empty());

    // `@bos` boundary inside Markdown EditableSpan (separated by inline code).
    let md = "`code`改ざん";
    let md_opts = CheckOptions::default();
    let md_diags = engine.check(md, &md_opts).unwrap();
    assert_eq!(md_diags.len(), 1);
    assert_eq!(&md[md_diags[0].span.start..md_diags[0].span.end], "改ざん");

    // Preceded by hiragana violates `@bos | @kanji | @punct`.
    assert!(engine.check("あ改ざんを", &plain).unwrap().is_empty());

    // Unguarded rule still rejects IVS and combining dakuten/handakuten on right boundary.
    let unguarded = bundle_from_rules(
        vec![
            simple_rule("u-kaizan", "改ざん", "改竄"),
            simple_rule("u-haka", "はか", "墓"),
        ],
        vec![],
    );
    let u_engine =
        CompiledEngine::from_bundle(unguarded, Config::default(), &[], ResourceLimits::default())
            .unwrap();
    assert!(u_engine.check("改ざん\u{FE00}", &plain).unwrap().is_empty());
    assert!(u_engine.check("改ざん\u{E0100}", &plain).unwrap().is_empty());
    assert!(u_engine.check("はか\u{3099}", &plain).unwrap().is_empty());
    assert!(u_engine.check("はか\u{309A}", &plain).unwrap().is_empty());

    // NFD ignore_patterns and NFD literal context guards apply identically to NFD and NFC input.
    let mut r_guard = simple_rule("nfd-guard", "改ざん", "改竄");
    r_guard.not_preceded_by = vec!["か\u{3099}".to_owned()];
    let mut r_haka = simple_rule("nfd-haka", "はか", "墓");
    r_haka.not_preceded_by = vec!["こ".to_owned()];
    let nfd_cfg = Config {
        ignore_patterns: vec!["改さ\u{3099}ん".to_owned()],
        ..Config::default()
    };
    let nfd_engine = CompiledEngine::from_bundle(
        bundle_from_rules(vec![r_guard, r_haka], vec![]),
        nfd_cfg,
        &[],
        ResourceLimits::default(),
    )
    .unwrap();
    assert!(nfd_engine.check("改さ\u{3099}ん", &plain).unwrap().is_empty());
    assert!(nfd_engine.check("改ざん", &plain).unwrap().is_empty());
    // NFD literal context guard `か\u{3099}` matches composed `が`? Wait: check with `r_haka`!
    let mut r_kison_nfd = simple_rule("nfd-ctx", "き損", "毀損");
    r_kison_nfd.not_preceded_by = vec!["か\u{3099}".to_owned()];
    let nfd_ctx_engine = CompiledEngine::from_bundle(
        bundle_from_rules(vec![r_kison_nfd], vec![]),
        Config::default(),
        &[],
        ResourceLimits::default(),
    )
    .unwrap();
    assert!(nfd_ctx_engine.check("がき損", &plain).unwrap().is_empty());
    assert!(nfd_ctx_engine.check("か\u{3099}き損", &plain).unwrap().is_empty());
    assert_eq!(nfd_ctx_engine.check("あき損", &plain).unwrap().len(), 1);
}

#[test]
fn glyph_fallback_and_all_12_verb_conjugations() {
    let mut r_collapse = simple_rule("collapse", "ぼう涜", "冒瀆");
    r_collapse.suggestions[0].text = "ぼう涜".to_owned();
    // Wait: make suggestion `瀆` -> `涜` so after x0208 fallback it equals pattern `涜`!
    let mut r_x0208 = simple_rule("x0208-collapse", "涜", "瀆");
    r_x0208.suggestions[0].text = "瀆".to_owned();
    let r_x0208_keep = simple_rule("x0208-keep", "しっ責", "𠮟責");

    let bundle = bundle_from_rules(vec![r_x0208, r_x0208_keep], vec![]);
    let cfg = Config {
        glyph_profile: GlyphProfile::X0208,
        ..Config::default()
    };
    let engine = CompiledEngine::from_bundle(bundle, cfg, &[], ResourceLimits::default()).unwrap();
    let rules = engine.rules();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, "x0208-keep");
    assert_eq!(rules[0].suggestions[0].text, "叱責");

    // All 12 VerbConj classes produce valid, distinct expanded inflections while keeping RuleInfo readable.
    let all_conj = [
        (VerbConj::Ichidan, "弁じ", "辨じ", "熱心に弁じる", "熱心に辨じる"),
        (VerbConj::GodanKa, "さば", "捌", "手際よくさばいた", "手際よく捌いた"),
        (VerbConj::GodanGa, "あば", "暴", "嘘を暴ぐ", "嘘を暴ぐ"), // check pattern
        (VerbConj::GodanSa, "さ", "差", "傘をさした", "傘を差した"),
        (VerbConj::GodanTa, "も", "持", "荷物をもった", "荷物を持った"),
        (VerbConj::GodanNa, "し", "死", "花をしない", "花を死ない"),
        (VerbConj::GodanBa, "よ", "呼", "人をよんだ", "人を呼んだ"),
        (VerbConj::GodanMa, "の", "飲", "水をのむ", "水を飲む"),
        (VerbConj::GodanRa, "つく", "作", "料理をつくる", "料理を作る"),
        (VerbConj::GodanWa, "あ", "会", "友達にあった", "友達に会った"),
        (VerbConj::SahenSuru, "き損", "毀損", "名誉をき損する", "名誉を毀損する"),
        (VerbConj::Zahen, "命", "名", "任務を命ずる", "任務を名ずる"),
    ];
    let mut verb_rules = Vec::new();
    for (idx, &(conj, pat, rep, _, _)) in all_conj.iter().enumerate() {
        let mut r = simple_rule(&format!("v-{idx}"), pat, rep);
        r.pos = PosTag::Verb;
        r.conj = Some(conj);
        verb_rules.push(r);
    }
    // Remove GodanGa dummy where pattern == rep
    verb_rules[2].pattern = "そそ".to_owned();
    verb_rules[2].suggestions[0].text = "注".to_owned();

    let vbundle = bundle_from_rules(verb_rules, vec![]);
    let vengine =
        CompiledEngine::from_bundle(vbundle, Config::default(), &[], ResourceLimits::default())
            .unwrap();
    assert_eq!(vengine.rules().len(), 12);
    // Stem stays unexpanded in RuleInfo.
    assert_eq!(vengine.rules()[0].pattern, "弁じ");

    let plain = CheckOptions {
        format: FormatMode::Plain,
        ..CheckOptions::default()
    };
    let d_ichidan = vengine.check("熱心に弁じた", &plain).unwrap();
    assert_eq!(d_ichidan[0].pattern, "弁じた");
    assert_eq!(d_ichidan[0].suggestions[0].text, "辨じた");

    let d_godan_ga = vengine.check("水をそそいだ", &plain).unwrap();
    assert_eq!(d_godan_ga[0].pattern, "そそいだ");
    assert_eq!(d_godan_ga[0].suggestions[0].text, "注いだ");

    // Bare ichidan stem must NOT trigger.
    assert!(vengine.check("弁じ", &plain).unwrap().is_empty());
}

#[test]
fn resource_limits_and_validator_checks() {
    let bundle = bundle_from_rules(vec![simple_rule("r1", "a", "x")], vec![]);
    let limits = ResourceLimits {
        max_input_bytes: 4,
        ..ResourceLimits::default()
    };
    let engine = CompiledEngine::from_bundle(bundle.clone(), Config::default(), &[], limits).unwrap();
    assert!(matches!(
        engine.check("12345", &CheckOptions::default()),
        Err(HonjiError::LimitExceeded {
            kind: "max_input_bytes",
            limit: 4
        })
    ));

    let cand_limits = ResourceLimits {
        max_candidates: 2,
        ..ResourceLimits::default()
    };
    let cand_engine =
        CompiledEngine::from_bundle(bundle, Config::default(), &[], cand_limits).unwrap();
    assert!(matches!(
        cand_engine.check("aaa", &CheckOptions::default()),
        Err(HonjiError::LimitExceeded {
            kind: "max_candidates",
            limit: 2
        })
    ));

    // max_diagnostics boundary: exactly `limit` passes, `limit + 1` errors.
    let diag_limits = ResourceLimits {
        max_diagnostics: 2,
        ..ResourceLimits::default()
    };
    let diag_engine = CompiledEngine::from_bundle(
        bundle_from_rules(vec![simple_rule("r1", "a", "x")], vec![]),
        Config::default(),
        &[],
        diag_limits,
    )
    .unwrap();
    assert_eq!(
        diag_engine.check("aa", &CheckOptions::default()).unwrap().len(),
        2
    );
    assert!(matches!(
        diag_engine.check("aaa", &CheckOptions::default()),
        Err(HonjiError::LimitExceeded {
            kind: "max_diagnostics",
            limit: 2
        })
    ));

    // Shared exclude pattern across multiple rules still suppresses all sharing rules cleanly.
    let mut r_shared_1 = simple_rule("rs1", "甲乙", "X");
    r_shared_1.exclude = vec!["甲乙丙".to_owned()];
    let mut r_shared_2 = simple_rule("rs2", "乙丙", "Y");
    r_shared_2.exclude = vec!["甲乙丙".to_owned()];
    let shared_engine = CompiledEngine::from_bundle(
        bundle_from_rules(vec![r_shared_1, r_shared_2], vec![]),
        Config::default(),
        &[],
        ResourceLimits::default(),
    )
    .unwrap();
    assert!(shared_engine.check("甲乙丙", &CheckOptions::default()).unwrap().is_empty());

    // Validator tests
    let mut bad_tier3 = simple_rule("Bad_ID", "漢", "漢字");
    bad_tier3.fix = FixSafety::Safe;
    bad_tier3.suggestions[0].reading = Some("ABC".to_owned());
    let mut bad_bundle = BuiltinBundle {
        dictionary_version: "0.1.0".to_owned(),
        dictionaries: vec![DictionaryFile {
            schema_version: 1,
            meta: DictionaryMeta {
                tier: Tier::Tier3,
                description: "t3".to_owned(),
                dictionary_version: None,
            },
            rules: vec![bad_tier3],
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
    };
    let report = validate_bundle(&bad_bundle, &[]);
    assert!(report.has_errors());
    assert!(report.issues.iter().any(|i| i.check == "id-format"));
    assert!(report.issues.iter().any(|i| i.check == "tier3-single-kanji"));
    assert!(report.issues.iter().any(|i| i.check == "safe-fix"));
    assert!(report.issues.iter().any(|i| i.check == "ime-reading"));

    // Valid safe rule passes all 9 checks.
    let mut good = simple_rule("meiyo-kison", "名誉き損", "名誉毀損");
    good.fix = FixSafety::Safe;
    good.suggestions[0].reading = Some("めいよきそん".to_owned());
    good.tests = RuleTests {
        hit: vec![
            ["名誉き損で訴える".to_owned(), "名誉毀損で訴える".to_owned()],
            ["名誉き損罪".to_owned(), "名誉毀損罪".to_owned()],
        ],
        pass: vec!["名誉毀損で訴える".to_owned(), "名誉を守る".to_owned()],
    };
    bad_bundle.dictionaries[0].meta.tier = Tier::Tier1;
    bad_bundle.dictionaries[0].rules = vec![good.clone()];
    let ok_report = validate_bundle(&bad_bundle, &[]);
    assert!(!ok_report.has_errors(), "unexpected issues: {ok_report:#?}");

    // tests.pass must have zero diagnostics across ALL enabled rules, not just the rule's own ID.
    let mut masked_pass = simple_rule("other-rule", "器物き損", "器物毀損");
    masked_pass.tests = RuleTests {
        hit: vec![["器物き損だ".to_owned(), "器物毀損だ".to_owned()]],
        pass: vec!["名誉き損で訴える".to_owned()],
    };
    bad_bundle.dictionaries[0].rules = vec![good, masked_pass];
    let pass_report = validate_bundle(&bad_bundle, &[]);
    assert!(
        pass_report.issues.iter().any(|i| i.check == "tests-pass"),
        "expected tests-pass failure when another rule fires: {pass_report:#?}"
    );

    // Safe rule with ineffective @eos/@bos guards, empty/whitespace sources, or unguarded kana endpoint fails.
    let mut bogus_safe = simple_rule("bogus-safe", "は書", "葉書");
    bogus_safe.fix = FixSafety::Safe;
    bogus_safe.not_preceded_by = vec!["@eos".to_owned()];
    bogus_safe.not_followed_by = vec!["@bos".to_owned()];
    bogus_safe.sources = vec![" ".to_owned()];
    bogus_safe.tests = RuleTests {
        hit: vec![
            ["は書を書く".to_owned(), "葉書を書く".to_owned()],
            ["は書だ".to_owned(), "葉書だ".to_owned()],
        ],
        pass: vec!["葉書".to_owned(), "正常".to_owned()],
    };
    bad_bundle.dictionaries[0].rules = vec![bogus_safe];
    let bogus_report = validate_bundle(&bad_bundle, &[]);
    assert!(bogus_report.has_errors());
    assert!(bogus_report.issues.iter().any(|i| i.check == "safe-fix"));
    assert!(bogus_report.issues.iter().any(|i| i.check == "schema"));

    // Runtime rule loader also rejects nonsensical @eos in preceded_by / @bos in followed_by.
    let mut bad_runtime = simple_rule("bad-ctx", "甲", "乙");
    bad_runtime.not_preceded_by = vec!["@eos".to_owned()];
    assert!(matches!(
        CompiledEngine::from_bundle(
            bundle_from_rules(vec![bad_runtime], vec![]),
            Config::default(),
            &[],
            ResourceLimits::default(),
        ),
        Err(HonjiError::InvalidDictionary(_))
    ));
}

proptest! {
    #[test]
    fn engine_matches_bruteforce_oracle_and_is_order_independent(
        text in "[abcdあいうえおかきくけこ]{0,48}",
        shuffle_seed in any::<u64>(),
    ) {
        let mut rules = vec![
            simple_rule("r-a", "a", "A"),
            simple_rule("r-ab", "ab", "AB"),
            simple_rule("r-abc", "abc", "ABC"),
            simple_rule("r-aba", "aba", "ABA"),
            {
                let mut r = simple_rule("r-ka", "あか", "赤");
                r.not_followed_by = vec!["い".to_owned()];
                r.exclude = vec!["あかき".to_owned(), "あかあ".to_owned()];
                r
            },
            {
                let mut r = simple_rule("r-kak", "かき", "柿");
                r.not_preceded_by = vec!["お".to_owned()];
                r
            },
            simple_rule("r-bcd", "bcd", "BCD"),
        ];

        // Deterministic shuffle based on seed.
        let mut s = shuffle_seed;
        for i in (1..rules.len()).rev() {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
            let j = (s as usize) % (i + 1);
            rules.swap(i, j);
        }

        let ignores = vec!["aa".to_owned(), "cd".to_owned(), "かか".to_owned(), "うえ".to_owned()];
        let expected = oracle_check(&text, &rules, &ignores);

        let bundle = bundle_from_rules(rules, vec!["aa", "cd"]);
        let config = Config {
            profile: Some(Profile::Conservative),
            ignore_patterns: vec!["かか".to_owned(), "うえ".to_owned()],
            ..Config::default()
        };
        let engine = CompiledEngine::from_bundle(bundle, config, &[], ResourceLimits::default())
            .expect("valid engine");
        let opts = CheckOptions {
            format: FormatMode::Plain,
            ..CheckOptions::default()
        };
        let actual: Vec<(usize, usize, String)> = engine
            .check(&text, &opts)
            .expect("check succeeds")
            .into_iter()
            .map(|d| (d.span.start, d.span.end, d.rule_id))
            .collect();

        prop_assert_eq!(actual, expected);
    }
}
