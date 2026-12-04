use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
enum Tier {
    #[serde(rename = "tier1")]
    Tier1,
    #[serde(rename = "tier2")]
    Tier2,
    #[serde(rename = "tier3")]
    Tier3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Origin {
    #[serde(rename = "joyo2010")]
    Joyo2010,
    #[serde(rename = "hyogai")]
    Hyogai,
    #[serde(rename = "kakikae1956")]
    Kakikae1956,
    #[serde(rename = "toyo_merger_multi")]
    ToyoMergerMulti,
    #[serde(rename = "toyo_merger_1to1")]
    ToyoMerger1to1,
    #[serde(rename = "custom")]
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum FixSafety {
    #[serde(rename = "safe")]
    Safe,
    #[serde(rename = "unsafe")]
    Unsafe,
    #[serde(rename = "suggest")]
    Suggest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum PosTag {
    #[serde(rename = "noun")]
    Noun,
    #[serde(rename = "sahen")]
    Sahen,
    #[serde(rename = "adj_na")]
    AdjNa,
    #[serde(rename = "verb")]
    Verb,
    #[serde(rename = "phrase")]
    Phrase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum VerbConj {
    #[serde(rename = "ichidan")]
    Ichidan,
    #[serde(rename = "godan_ka")]
    GodanKa,
    #[serde(rename = "godan_ga")]
    GodanGa,
    #[serde(rename = "godan_sa")]
    GodanSa,
    #[serde(rename = "godan_ta")]
    GodanTa,
    #[serde(rename = "godan_na")]
    GodanNa,
    #[serde(rename = "godan_ba")]
    GodanBa,
    #[serde(rename = "godan_ma")]
    GodanMa,
    #[serde(rename = "godan_ra")]
    GodanRa,
    #[serde(rename = "godan_wa")]
    GodanWa,
    #[serde(rename = "sahen_suru")]
    SahenSuru,
    #[serde(rename = "zahen")]
    Zahen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum NoteStatus {
    #[serde(rename = "verified")]
    Verified,
    #[serde(rename = "draft")]
    Draft,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Suggestion {
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reading: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    readings: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gloss: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleTests {
    #[serde(default)]
    hit: Vec<[String; 2]>,
    #[serde(default)]
    pass: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    origin: Origin,
    pattern: String,
    fix: FixSafety,
    pos: PosTag,
    #[serde(default)]
    conj: Option<VerbConj>,
    suggestions: Vec<Suggestion>,
    #[serde(default)]
    preceded_by: Vec<String>,
    #[serde(default)]
    not_preceded_by: Vec<String>,
    #[serde(default)]
    followed_by: Vec<String>,
    #[serde(default)]
    not_followed_by: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    note: String,
    note_status: NoteStatus,
    #[serde(default)]
    sources: Vec<String>,
    #[serde(default)]
    tests: RuleTests,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeprecatedRule {
    id: String,
    #[serde(default)]
    replaced_by: Option<String>,
    reason: String,
    deprecated_since: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DictionaryMeta {
    tier: Tier,
    description: String,
    #[serde(default)]
    dictionary_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DictionaryFile {
    schema_version: u32,
    meta: DictionaryMeta,
    #[serde(default)]
    rules: Vec<Rule>,
    #[serde(default)]
    deprecated: Vec<DeprecatedRule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum ProtectedCategory {
    #[serde(rename = "law")]
    Law,
    #[serde(rename = "organization")]
    Organization,
    #[serde(rename = "proper_noun")]
    ProperNoun,
    #[serde(rename = "native_homograph")]
    NativeHomograph,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProtectedEntry {
    pattern: String,
    category: ProtectedCategory,
    note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProtectedFile {
    schema_version: u32,
    #[serde(default)]
    entries: Vec<ProtectedEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlyphFallbackFile {
    schema_version: u32,
    #[serde(default)]
    x0208: BTreeMap<char, char>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BuiltinBundle {
    dictionary_version: String,
    dictionaries: Vec<DictionaryFile>,
    protected: ProtectedFile,
    glyph_fallback: GlyphFallbackFile,
}

fn is_valid_rule_id(id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    id.split('-').all(|seg| {
        !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

fn is_nfc(s: &str) -> bool {
    s.nfc().eq(s.chars())
}

fn read_toml<T: for<'de> Deserialize<'de>>(path: &Path) -> T {
    let raw = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    toml::from_str(&raw)
        .unwrap_or_else(|e| panic!("failed to parse TOML in {}: {e}", path.display()))
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let dict_dir = manifest_dir.join("dictionaries");
    println!("cargo:rerun-if-changed=dictionaries");

    let dict_filenames = [
        "tier1_mazegaki.toml",
        "tier2_douon.toml",
        "tier3_tougou.toml",
    ];
    let aux_filenames = ["protected.toml", "glyph_fallback.toml"];

    for name in dict_filenames.iter().chain(aux_filenames.iter()) {
        println!("cargo:rerun-if-changed=dictionaries/{name}");
    }

    let mut dictionaries: Vec<DictionaryFile> = Vec::with_capacity(dict_filenames.len());
    for name in dict_filenames {
        let path = dict_dir.join(name);
        let mut dict: DictionaryFile = read_toml(&path);
        assert_eq!(
            dict.schema_version, 1,
            "{}: unsupported schema_version {}",
            name, dict.schema_version
        );
        dict.rules.sort_by(|a, b| a.id.cmp(&b.id));
        dict.deprecated.sort_by(|a, b| a.id.cmp(&b.id));
        dictionaries.push(dict);
    }
    dictionaries.sort_by_key(|d| d.meta.tier);

    let mut protected: ProtectedFile = read_toml(&dict_dir.join("protected.toml"));
    assert_eq!(
        protected.schema_version, 1,
        "protected.toml: unsupported schema_version {}",
        protected.schema_version
    );
    protected.entries.sort_by(|a, b| a.pattern.cmp(&b.pattern));

    let glyph_fallback: GlyphFallbackFile = read_toml(&dict_dir.join("glyph_fallback.toml"));
    assert_eq!(
        glyph_fallback.schema_version, 1,
        "glyph_fallback.toml: unsupported schema_version {}",
        glyph_fallback.schema_version
    );

    // Basic structural and identifier integrity checks at build time.
    let mut seen_ids = HashSet::new();
    let mut active_rule_ids = HashSet::new();
    for dict in &dictionaries {
        for rule in &dict.rules {
            assert!(
                is_valid_rule_id(&rule.id),
                "invalid rule id `{}` (expected ^[a-z0-9]+(-[a-z0-9]+)*$)",
                rule.id
            );
            assert!(
                seen_ids.insert(rule.id.clone()),
                "duplicate rule id `{}`",
                rule.id
            );
            active_rule_ids.insert(rule.id.clone());
            assert!(
                !rule.pattern.is_empty(),
                "rule `{}` has empty pattern",
                rule.id
            );
            assert!(
                is_nfc(&rule.pattern),
                "rule `{}` pattern `{}` is not NFC normalized",
                rule.id,
                rule.pattern
            );
            assert!(
                !rule.suggestions.is_empty(),
                "rule `{}` has no suggestions",
                rule.id
            );
            if rule.suggestions.len() > 1 {
                assert_eq!(
                    rule.fix,
                    FixSafety::Suggest,
                    "rule `{}` has multiple suggestions so fix must be `suggest`",
                    rule.id
                );
            }
            if rule.pos == PosTag::Verb {
                assert!(
                    rule.conj.is_some(),
                    "verb rule `{}` must specify `conj`",
                    rule.id
                );
            }
            for s in &rule.suggestions {
                assert!(
                    !s.text.is_empty(),
                    "rule `{}` has empty suggestion text",
                    rule.id
                );
                assert_ne!(
                    s.text, rule.pattern,
                    "rule `{}` suggestion `{}` equals pattern",
                    rule.id, s.text
                );
                assert!(
                    is_nfc(&s.text),
                    "rule `{}` suggestion `{}` is not NFC normalized",
                    rule.id,
                    s.text
                );
            }
        }
        for dep in &dict.deprecated {
            assert!(
                is_valid_rule_id(&dep.id),
                "invalid deprecated rule id `{}`",
                dep.id
            );
            assert!(
                seen_ids.insert(dep.id.clone()),
                "duplicate rule/deprecated id `{}`",
                dep.id
            );
        }
    }

    for dict in &dictionaries {
        for dep in &dict.deprecated {
            if let Some(target) = &dep.replaced_by {
                assert!(
                    active_rule_ids.contains(target),
                    "deprecated rule `{}` references missing replaced_by `{}`",
                    dep.id,
                    target
                );
            }
        }
    }

    for entry in &protected.entries {
        assert!(
            !entry.pattern.is_empty(),
            "protected entry has empty pattern"
        );
        assert!(
            is_nfc(&entry.pattern),
            "protected pattern `{}` is not NFC normalized",
            entry.pattern
        );
    }

    let dictionary_version = dictionaries
        .iter()
        .find_map(|d| d.meta.dictionary_version.clone())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());

    let bundle = BuiltinBundle {
        dictionary_version,
        dictionaries,
        protected,
        glyph_fallback,
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let out_path = out_dir.join("builtin_bundle.json");
    let json = serde_json::to_string(&bundle).expect("serialize builtin_bundle.json");
    fs::write(&out_path, json)
        .unwrap_or_else(|e| panic!("failed to write {}: {e}", out_path.display()));
}
