use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use crate::error::HonjiError;
use crate::model::{
    BuiltinBundle, Config, DictionaryFile, GlyphProfile, LoadedRule, Origin, PosTag, Profile,
    ResourceLimits, Rule, Suggestion, Tier, VerbConj,
};

const BUILTIN_BUNDLE_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/builtin_bundle.json"));

static BUNDLE_CACHE: OnceLock<BuiltinBundle> = OnceLock::new();

/// Returns the pre-validated built-in dictionary bundle compiled into `honji-core`.
#[must_use]
pub fn builtin_bundle() -> BuiltinBundle {
    BUNDLE_CACHE
        .get_or_init(|| {
            serde_json::from_str(BUILTIN_BUNDLE_JSON)
                .expect("compiled built-in dictionary bundle JSON must be valid")
        })
        .clone()
}

/// Parses a `DictionaryFile` from JSON and verifies `schema_version == 1`.
pub fn parse_dictionary_json(input: &str) -> Result<DictionaryFile, HonjiError> {
    let dict: DictionaryFile =
        serde_json::from_str(input).map_err(|e| HonjiError::InvalidDictionary(e.to_string()))?;
    validate_dictionary_schema_version(&dict)?;
    Ok(dict)
}

/// Parses a `Config` from JSON and verifies `schema_version` if specified.
pub fn parse_config_json(input: &str) -> Result<Config, HonjiError> {
    let config: Config =
        serde_json::from_str(input).map_err(|e| HonjiError::InvalidConfig(e.to_string()))?;
    validate_config_schema_version(&config)?;
    Ok(config)
}

/// Parses a `DictionaryFile` from TOML and verifies `schema_version == 1`.
#[cfg(feature = "runtime-toml")]
pub fn parse_dictionary_toml(input: &str) -> Result<DictionaryFile, HonjiError> {
    let dict: DictionaryFile =
        toml::from_str(input).map_err(|e| HonjiError::InvalidDictionary(e.to_string()))?;
    validate_dictionary_schema_version(&dict)?;
    Ok(dict)
}

/// Parses a `Config` from TOML and verifies `schema_version` if specified.
#[cfg(feature = "runtime-toml")]
pub fn parse_config_toml(input: &str) -> Result<Config, HonjiError> {
    let config: Config =
        toml::from_str(input).map_err(|e| HonjiError::InvalidConfig(e.to_string()))?;
    validate_config_schema_version(&config)?;
    Ok(config)
}

pub(crate) fn validate_dictionary_schema_version(dict: &DictionaryFile) -> Result<(), HonjiError> {
    if dict.schema_version != 1 {
        return Err(HonjiError::InvalidDictionary(format!(
            "unsupported schema_version {}; expected 1",
            dict.schema_version
        )));
    }
    Ok(())
}

pub(crate) fn validate_config_schema_version(config: &Config) -> Result<(), HonjiError> {
    if let Some(version) = config.schema_version
        && version != 1
    {
        return Err(HonjiError::InvalidConfig(format!(
            "unsupported schema_version {version}; expected 1"
        )));
    }
    Ok(())
}

/// Checks whether `id` matches `^[a-z0-9]+(-[a-z0-9]+)*$`.
#[must_use]
pub(crate) fn is_valid_rule_id(id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    id.split('-').all(|seg| {
        !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// Returns `true` for CJK Unified Ideographs (Basic, Extensions A–I, 12 unified
/// compatibility ideographs) and `々` (`U+3005`).
#[must_use]
pub(crate) const fn is_kanji(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x3005
            | 0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0xFA0E
            | 0xFA0F
            | 0xFA11
            | 0xFA13
            | 0xFA14
            | 0xFA1F
            | 0xFA21
            | 0xFA23
            | 0xFA24
            | 0xFA27..=0xFA29
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EBEF
            | 0x2EBF0..=0x2EE5F
            | 0x30000..=0x3134F
            | 0x31350..=0x323AF
    )
}

#[must_use]
pub(crate) const fn is_hiragana(ch: char) -> bool {
    matches!(ch, '\u{3041}'..='\u{3096}' | '\u{309D}'..='\u{309E}')
}

#[must_use]
pub(crate) const fn is_katakana(ch: char) -> bool {
    matches!(ch, '\u{30A1}'..='\u{30FA}' | '\u{30FC}'..='\u{30FE}')
}

#[must_use]
pub(crate) fn is_known_context_token(token: &str) -> bool {
    matches!(
        token,
        "@kanji" | "@hiragana" | "@katakana" | "@ascii" | "@punct" | "@space" | "@bos" | "@eos"
    )
}

/// Returns `true` if `ch` belongs to a forbidden dictionary range (control chars,
/// IVS, combining dakuten/handakuten, CJK radicals, non-unified compatibility ideographs).
#[must_use]
pub(crate) const fn is_forbidden_unicode(ch: char) -> bool {
    let cp = ch as u32;
    if ch.is_control() {
        return true;
    }
    if matches!(
        cp,
        0x3099..=0x309A
            | 0xFE00..=0xFE0F
            | 0xE0100..=0xE01EF
            | 0x2E80..=0x2FDF
            | 0x2F800..=0x2FA1F
    ) {
        return true;
    }
    if matches!(cp, 0xF900..=0xFAFF) && !is_kanji(ch) {
        return true;
    }
    false
}

/// Returns the ordered, deterministic conjugation suffixes for `conj`.
///
/// Bare stems are never returned for `ichidan`, `sahen_suru`, or `zahen` to avoid
/// false positives on homographs and compound stems.
#[must_use]
pub fn verb_conjugation_suffixes(conj: VerbConj) -> Vec<String> {
    match conj {
        VerbConj::Ichidan => vec_strings(&[
            "る",
            "た",
            "て",
            "たら",
            "たり",
            "ない",
            "なかった",
            "なくて",
            "なく",
            "ず",
            "ぬ",
            "ん",
            "ます",
            "ました",
            "まして",
            "ません",
            "ましょう",
            "れば",
            "ろ",
            "よ",
            "よう",
            "られる",
            "られた",
            "られて",
            "られない",
            "られます",
            "させる",
            "させた",
            "させて",
            "させない",
            "させます",
            "たい",
            "たかった",
            "たくて",
            "たく",
            "たがる",
            "そう",
            "ながら",
            "つつ",
        ]),
        VerbConj::GodanKa => godan_suffixes("か", "こ", "き", "く", "け", "いた", "いて", "いたら", "いたり"),
        VerbConj::GodanGa => godan_suffixes("が", "ご", "ぎ", "ぐ", "げ", "いだ", "いで", "いだら", "いだり"),
        VerbConj::GodanSa => godan_suffixes("さ", "そ", "し", "す", "せ", "した", "して", "したら", "したり"),
        VerbConj::GodanTa => godan_suffixes("た", "と", "ち", "つ", "て", "った", "って", "ったら", "ったり"),
        VerbConj::GodanNa => godan_suffixes("な", "の", "に", "ぬ", "ね", "んだ", "んで", "んだら", "んだり"),
        VerbConj::GodanBa => godan_suffixes("ば", "ぼ", "び", "ぶ", "べ", "んだ", "んで", "んだら", "んだり"),
        VerbConj::GodanMa => godan_suffixes("ま", "も", "み", "む", "め", "んだ", "んで", "んだら", "んだり"),
        VerbConj::GodanRa => godan_suffixes("ら", "ろ", "り", "る", "れ", "った", "って", "ったら", "ったり"),
        VerbConj::GodanWa => godan_suffixes("わ", "お", "い", "う", "え", "った", "って", "ったら", "ったり"),
        VerbConj::SahenSuru => vec_strings(&[
            "する",
            "した",
            "して",
            "したら",
            "したり",
            "しない",
            "しなかった",
            "しなく",
            "します",
            "しました",
            "しません",
            "しましょう",
            "したい",
            "したかった",
            "したく",
            "しながら",
            "しつつ",
            "すれば",
            "しろ",
            "せよ",
            "しよう",
            "される",
            "された",
            "されて",
            "されない",
            "させる",
            "させた",
            "させて",
            "させない",
            "せず",
            "せぬ",
            "せん",
        ]),
        VerbConj::Zahen => vec_strings(&[
            "ずる",
            "ず",
            "じた",
            "じて",
            "じたら",
            "じたり",
            "じない",
            "じなかった",
            "じなく",
            "じます",
            "じました",
            "じません",
            "じましょう",
            "じたい",
            "じながら",
            "じつつ",
            "ずれば",
            "じれば",
            "じろ",
            "じよ",
            "ぜよ",
            "じよう",
            "じられる",
            "じられた",
            "じられて",
            "じられない",
            "じさせる",
            "じさせた",
            "じさせて",
            "じさせない",
            "ぜず",
            "ぜぬ",
            "ぜん",
        ]),
    }
}

fn vec_strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[allow(clippy::too_many_arguments)]
fn godan_suffixes(
    a: &str,
    o: &str,
    i: &str,
    u: &str,
    e: &str,
    ta: &str,
    te: &str,
    tara: &str,
    tari: &str,
) -> Vec<String> {
    vec![
        u.to_owned(),
        ta.to_owned(),
        te.to_owned(),
        tara.to_owned(),
        tari.to_owned(),
        format!("{a}ない"),
        format!("{a}なかった"),
        format!("{a}なくて"),
        format!("{a}なく"),
        format!("{a}ず"),
        format!("{a}ぬ"),
        format!("{a}ん"),
        format!("{a}れる"),
        format!("{a}れた"),
        format!("{a}れて"),
        format!("{a}れない"),
        format!("{a}れます"),
        format!("{a}せる"),
        format!("{a}せた"),
        format!("{a}せて"),
        format!("{a}せない"),
        format!("{a}せます"),
        format!("{o}う"),
        i.to_owned(),
        format!("{i}ます"),
        format!("{i}ました"),
        format!("{i}まして"),
        format!("{i}ません"),
        format!("{i}ましょう"),
        format!("{i}たい"),
        format!("{i}たかった"),
        format!("{i}たくて"),
        format!("{i}たく"),
        format!("{i}そう"),
        format!("{i}ながら"),
        format!("{i}つつ"),
        format!("{e}ば"),
        e.to_owned(),
        format!("{e}る"),
        format!("{e}た"),
        format!("{e}て"),
        format!("{e}ない"),
        format!("{e}ます"),
    ]
}

/// Expands a rule into inflected `(pattern, suggestions)` pairs if `conj` is set,
/// or a single-element vector with the rule's own `(pattern, suggestions)` otherwise.
#[must_use]
pub(crate) fn expand_rule_patterns(rule: &Rule) -> Vec<(String, Vec<Suggestion>)> {
    let Some(conj) = rule.conj else {
        return vec![(rule.pattern.clone(), rule.suggestions.clone())];
    };
    let suffixes = verb_conjugation_suffixes(conj);
    let mut out = Vec::with_capacity(suffixes.len());
    for suffix in suffixes {
        let pattern = format!("{}{}", rule.pattern, suffix);
        let suggestions = rule
            .suggestions
            .iter()
            .map(|s| {
                let mut cloned = s.clone();
                cloned.text = format!("{}{}", s.text, suffix);
                cloned
            })
            .collect();
        out.push((pattern, suggestions));
    }
    out
}

/// Resolves active built-in and extra dictionary rules for a `CompiledEngine`.
///
/// Profile resolution rules:
/// - Default (`profile == None` and `enabled_tiers == None`): `Conservative`
///   (`Tier1`, excluding `Origin::ToyoMerger1to1`).
/// - `Profile::Conservative`: `Tier1` (excluding `Origin::ToyoMerger1to1`).
/// - `Profile::Standard`: `Tier1` + `Tier2` (excluding `Origin::ToyoMerger1to1`).
/// - `Profile::Purist`: `Tier1` + `Tier2` + `Tier3` (including `Origin::ToyoMerger1to1`).
/// - Explicit `enabled_tiers`: enables the listed built-in tiers; `Origin::ToyoMerger1to1`
///   is enabled only when `Tier3` is enabled and either `profile == Some(Profile::Purist)`
///   or `enabled_tiers` explicitly contains `Tier3`.
pub(crate) fn resolve_rules(
    bundle: &BuiltinBundle,
    config: &Config,
    extra_dicts: &[DictionaryFile],
    limits: &ResourceLimits,
) -> Result<Vec<LoadedRule>, HonjiError> {
    validate_config_schema_version(config)?;

    if extra_dicts.len() > limits.max_extra_dictionaries {
        return Err(HonjiError::LimitExceeded {
            kind: "max_extra_dictionaries",
            limit: limits.max_extra_dictionaries,
        });
    }

    for dict in extra_dicts {
        validate_dictionary_schema_version(dict)?;
    }

    let (t1, t2, t3, allow_toyo_1to1) = match (&config.enabled_tiers, config.profile) {
        (None, None | Some(Profile::Conservative)) => (true, false, false, false),
        (None, Some(Profile::Standard)) => (true, true, false, false),
        (None, Some(Profile::Purist)) => (true, true, true, true),
        (Some(tiers), prof) => {
            let has_t1 = tiers.contains(&Tier::Tier1);
            let has_t2 = tiers.contains(&Tier::Tier2);
            let has_t3 = tiers.contains(&Tier::Tier3);
            let toyo = has_t3 && (prof == Some(Profile::Purist) || has_t3);
            (has_t1, has_t2, has_t3, toyo)
        }
    };

    let disabled: HashSet<&str> = config.disabled_rules.iter().map(String::as_str).collect();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut loaded: Vec<LoadedRule> = Vec::new();

    for (is_extra, dict) in bundle
        .dictionaries
        .iter()
        .map(|d| (false, d))
        .chain(extra_dicts.iter().map(|d| (true, d)))
    {
        for dep in &dict.deprecated {
            if !seen_ids.insert(dep.id.clone()) {
                return Err(HonjiError::DuplicateRuleId { id: dep.id.clone() });
            }
        }

        for rule in &dict.rules {
            if !seen_ids.insert(rule.id.clone()) {
                return Err(HonjiError::DuplicateRuleId {
                    id: rule.id.clone(),
                });
            }
            if disabled.contains(rule.id.as_str()) {
                continue;
            }

            if !is_extra {
                let tier_enabled = match dict.meta.tier {
                    Tier::Tier1 => t1,
                    Tier::Tier2 => t2,
                    Tier::Tier3 => t3,
                };
                if !tier_enabled {
                    continue;
                }
                if rule.origin == Origin::ToyoMerger1to1 && !allow_toyo_1to1 {
                    continue;
                }
            }

            validate_runtime_rule(rule, limits)?;

            let mut resolved_rule = rule.clone();
            if config.glyph_profile == GlyphProfile::X0208 {
                apply_glyph_fallback(&mut resolved_rule, &bundle.glyph_fallback.x0208);
                if resolved_rule.suggestions.is_empty() {
                    continue;
                }
            }

            loaded.push(LoadedRule {
                tier: dict.meta.tier,
                is_extra,
                rule: resolved_rule,
            });
        }
    }

    loaded.sort_by(|a, b| a.rule.id.cmp(&b.rule.id));

    if loaded.len() > limits.max_total_rules {
        return Err(HonjiError::LimitExceeded {
            kind: "max_total_rules",
            limit: limits.max_total_rules,
        });
    }

    Ok(loaded)
}

fn validate_runtime_rule(rule: &Rule, limits: &ResourceLimits) -> Result<(), HonjiError> {
    if rule.pattern.is_empty() {
        return Err(HonjiError::InvalidDictionary(format!(
            "rule `{}` has empty pattern",
            rule.id
        )));
    }
    if rule.pattern.len() > limits.max_pattern_bytes {
        return Err(HonjiError::LimitExceeded {
            kind: "max_pattern_bytes",
            limit: limits.max_pattern_bytes,
        });
    }
    if rule.suggestions.is_empty() {
        return Err(HonjiError::InvalidDictionary(format!(
            "rule `{}` must have at least one suggestion",
            rule.id
        )));
    }
    for s in &rule.suggestions {
        if s.text.is_empty() {
            return Err(HonjiError::InvalidDictionary(format!(
                "rule `{}` has empty suggestion text",
                rule.id
            )));
        }
        if s.text == rule.pattern {
            return Err(HonjiError::InvalidDictionary(format!(
                "rule `{}` suggestion `{}` equals pattern",
                rule.id, s.text
            )));
        }
    }
    if rule.pos == PosTag::Verb && rule.conj.is_none() {
        return Err(HonjiError::InvalidDictionary(format!(
            "verb rule `{}` must specify `conj`",
            rule.id
        )));
    }
    if rule.pos != PosTag::Verb && rule.conj.is_some() {
        return Err(HonjiError::InvalidDictionary(format!(
            "non-verb rule `{}` must not specify `conj`",
            rule.id
        )));
    }
    for ctx in rule.preceded_by.iter().chain(rule.not_preceded_by.iter()) {
        if ctx.is_empty() {
            return Err(HonjiError::InvalidDictionary(format!(
                "rule `{}` has empty context matcher",
                rule.id
            )));
        }
        if ctx == "@eos" {
            return Err(HonjiError::InvalidDictionary(format!(
                "rule `{}` cannot use `@eos` in preceded_by / not_preceded_by",
                rule.id
            )));
        }
        if ctx.starts_with('@') && !is_known_context_token(ctx) {
            return Err(HonjiError::InvalidDictionary(format!(
                "rule `{}` has unknown context token `{ctx}`",
                rule.id
            )));
        }
    }
    for ctx in rule.followed_by.iter().chain(rule.not_followed_by.iter()) {
        if ctx.is_empty() {
            return Err(HonjiError::InvalidDictionary(format!(
                "rule `{}` has empty context matcher",
                rule.id
            )));
        }
        if ctx == "@bos" {
            return Err(HonjiError::InvalidDictionary(format!(
                "rule `{}` cannot use `@bos` in followed_by / not_followed_by",
                rule.id
            )));
        }
        if ctx.starts_with('@') && !is_known_context_token(ctx) {
            return Err(HonjiError::InvalidDictionary(format!(
                "rule `{}` has unknown context token `{ctx}`",
                rule.id
            )));
        }
    }
    for ex in &rule.exclude {
        if ex.is_empty() {
            return Err(HonjiError::InvalidDictionary(format!(
                "rule `{}` has empty exclude pattern",
                rule.id
            )));
        }
        if ex.len() > limits.max_pattern_bytes {
            return Err(HonjiError::LimitExceeded {
                kind: "max_pattern_bytes",
                limit: limits.max_pattern_bytes,
            });
        }
    }
    Ok(())
}

fn apply_glyph_fallback(rule: &mut Rule, x0208: &BTreeMap<char, char>) {
    let mut mapped = Vec::with_capacity(rule.suggestions.len());
    for mut s in std::mem::take(&mut rule.suggestions) {
        let converted: String = s
            .text
            .chars()
            .map(|c| *x0208.get(&c).unwrap_or(&c))
            .collect();
        if converted != rule.pattern {
            s.text = converted;
            mapped.push(s);
        }
    }
    rule.suggestions = mapped;
}
