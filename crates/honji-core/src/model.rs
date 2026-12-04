use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Rule tier exposed to users and configuration files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Tier {
    #[serde(rename = "tier1")]
    Tier1,
    #[serde(rename = "tier2")]
    Tier2,
    #[serde(rename = "tier3")]
    Tier3,
}

impl Tier {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tier1 => "tier1",
            Self::Tier2 => "tier2",
            Self::Tier3 => "tier3",
        }
    }
}

/// Historical and orthographic provenance of a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Origin {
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

impl Origin {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Joyo2010 => "joyo2010",
            Self::Hyogai => "hyogai",
            Self::Kakikae1956 => "kakikae1956",
            Self::ToyoMergerMulti => "toyo_merger_multi",
            Self::ToyoMerger1to1 => "toyo_merger_1to1",
            Self::Custom => "custom",
        }
    }
}

/// Safety classification for automatic replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FixSafety {
    #[serde(rename = "safe")]
    Safe,
    #[serde(rename = "unsafe")]
    Unsafe,
    #[serde(rename = "suggest")]
    Suggest,
}

impl FixSafety {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Unsafe => "unsafe",
            Self::Suggest => "suggest",
        }
    }
}

/// Normalized part-of-speech tag shared with IME exporters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PosTag {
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

impl PosTag {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Noun => "noun",
            Self::Sahen => "sahen",
            Self::AdjNa => "adj_na",
            Self::Verb => "verb",
            Self::Phrase => "phrase",
        }
    }
}

/// Japanese verb conjugation class for stem expansion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VerbConj {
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

/// Verification status of a rule's etymology / orthography note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoteStatus {
    #[serde(rename = "verified")]
    Verified,
    #[serde(rename = "draft")]
    Draft,
}

/// Strictness preset profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Profile {
    #[default]
    #[serde(rename = "conservative")]
    Conservative,
    #[serde(rename = "standard")]
    Standard,
    #[serde(rename = "purist")]
    Purist,
}

impl Profile {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Conservative => "conservative",
            Self::Standard => "standard",
            Self::Purist => "purist",
        }
    }
}

/// Output character glyph profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum GlyphProfile {
    #[default]
    #[serde(rename = "standard")]
    Standard,
    #[serde(rename = "x0208")]
    X0208,
}

impl GlyphProfile {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::X0208 => "x0208",
        }
    }
}

/// Handling policy for Markdown blockquotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum QuotePolicy {
    #[default]
    #[serde(rename = "skip")]
    Skip,
    #[serde(rename = "suggest")]
    Suggest,
    #[serde(rename = "check")]
    Check,
}

/// Document input format mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum FormatMode {
    #[serde(rename = "plain")]
    Plain,
    #[default]
    #[serde(rename = "markdown")]
    Markdown,
}

/// Markdown syntax flavor for exclusion extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum MarkdownFlavor {
    #[serde(rename = "commonmark")]
    CommonMark,
    #[default]
    #[serde(rename = "gfm")]
    Gfm,
    #[serde(rename = "obsidian")]
    Obsidian,
}

/// Diagnostic severity level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Severity {
    #[serde(rename = "hint")]
    Hint,
    #[serde(rename = "info")]
    Info,
    #[serde(rename = "warning")]
    Warning,
    #[serde(rename = "error")]
    Error,
}

impl Severity {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hint => "hint",
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// A single candidate replacement for a matched pattern.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suggestion {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readings: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gloss: Option<String>,
}

impl Suggestion {
    /// Returns all configured kana readings for this candidate.
    #[must_use]
    pub fn resolved_readings(&self) -> Vec<&str> {
        if let Some(readings) = &self.readings {
            readings.iter().map(String::as_str).collect()
        } else if let Some(reading) = &self.reading {
            vec![reading.as_str()]
        } else {
            Vec::new()
        }
    }
}

/// In-dictionary positive and negative regression test cases.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleTests {
    #[serde(default)]
    pub hit: Vec<[String; 2]>,
    #[serde(default)]
    pub pass: Vec<String>,
}

/// Single orthographic rule in an SSOT dictionary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub origin: Origin,
    pub pattern: String,
    pub fix: FixSafety,
    pub pos: PosTag,
    #[serde(default)]
    pub conj: Option<VerbConj>,
    pub suggestions: Vec<Suggestion>,
    #[serde(default)]
    pub preceded_by: Vec<String>,
    #[serde(default)]
    pub not_preceded_by: Vec<String>,
    #[serde(default)]
    pub followed_by: Vec<String>,
    #[serde(default)]
    pub not_followed_by: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    pub note: String,
    pub note_status: NoteStatus,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub tests: RuleTests,
}

/// Retired rule tombstone preserving identifier history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeprecatedRule {
    pub id: String,
    #[serde(default)]
    pub replaced_by: Option<String>,
    pub reason: String,
    pub deprecated_since: String,
}

/// Metadata header of a dictionary TOML/JSON file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DictionaryMeta {
    pub tier: Tier,
    pub description: String,
    #[serde(default)]
    pub dictionary_version: Option<String>,
}

/// Complete dictionary file representation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DictionaryFile {
    pub schema_version: u32,
    pub meta: DictionaryMeta,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub deprecated: Vec<DeprecatedRule>,
}

/// Rule paired with the tier declared by its owning dictionary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedRule {
    pub tier: Tier,
    pub is_extra: bool,
    pub rule: Rule,
}

/// Classification for built-in protected terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProtectedCategory {
    #[serde(rename = "law")]
    Law,
    #[serde(rename = "organization")]
    Organization,
    #[serde(rename = "proper_noun")]
    ProperNoun,
    #[serde(rename = "native_homograph")]
    NativeHomograph,
}

/// Single protected term entry that suppresses overlapping rule matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectedEntry {
    pub pattern: String,
    pub category: ProtectedCategory,
    pub note: String,
}

/// Protected terms dictionary file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectedFile {
    pub schema_version: u32,
    #[serde(default)]
    pub entries: Vec<ProtectedEntry>,
}

/// Character-level glyph fallback mappings for environments lacking JIS X 0213 glyphs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlyphFallbackFile {
    pub schema_version: u32,
    #[serde(default)]
    pub x0208: BTreeMap<char, char>,
}

/// Pre-validated built-in dictionary bundle emitted at build time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltinBundle {
    pub dictionary_version: String,
    pub dictionaries: Vec<DictionaryFile>,
    pub protected: ProtectedFile,
    pub glyph_fallback: GlyphFallbackFile,
}

/// Per-tier diagnostic severity mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeverityConfig {
    #[serde(default = "default_tier1_severity")]
    pub tier1: Severity,
    #[serde(default = "default_tier2_severity")]
    pub tier2: Severity,
    #[serde(default = "default_tier3_severity")]
    pub tier3: Severity,
}

const fn default_tier1_severity() -> Severity {
    Severity::Warning
}

const fn default_tier2_severity() -> Severity {
    Severity::Info
}

const fn default_tier3_severity() -> Severity {
    Severity::Hint
}

impl Default for SeverityConfig {
    fn default() -> Self {
        Self {
            tier1: default_tier1_severity(),
            tier2: default_tier2_severity(),
            tier3: default_tier3_severity(),
        }
    }
}

impl SeverityConfig {
    #[must_use]
    pub const fn for_tier(&self, tier: Tier) -> Severity {
        match tier {
            Tier::Tier1 => self.tier1,
            Tier::Tier2 => self.tier2,
            Tier::Tier3 => self.tier3,
        }
    }
}

/// User / project configuration loaded from `honji.toml` or JSON.
///
/// Trust for applying automatic fixes from `extra_dictionaries` is intentionally
/// omitted from deserialization so untrusted repository configuration files cannot
/// grant themselves write permission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub schema_version: Option<u32>,
    #[serde(default)]
    pub profile: Option<Profile>,
    #[serde(default)]
    pub enabled_tiers: Option<Vec<Tier>>,
    #[serde(default)]
    pub glyph_profile: GlyphProfile,
    #[serde(default)]
    pub quote_policy: QuotePolicy,
    #[serde(default)]
    pub flavor: MarkdownFlavor,
    #[serde(default)]
    pub heading_autofix: Option<bool>,
    #[serde(default)]
    pub disabled_rules: Vec<String>,
    #[serde(default)]
    pub ignore_patterns: Vec<String>,
    #[serde(default)]
    pub extra_dictionaries: Vec<String>,
    #[serde(default)]
    pub exclude_paths: Vec<String>,
    #[serde(default)]
    pub severity: SeverityConfig,
    /// Caller-controlled trust flag; never parsed from config files.
    #[serde(skip)]
    pub trust_extra_dictionaries: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: Some(1),
            profile: None,
            enabled_tiers: None,
            glyph_profile: GlyphProfile::Standard,
            quote_policy: QuotePolicy::Skip,
            flavor: MarkdownFlavor::Gfm,
            heading_autofix: None,
            disabled_rules: Vec::new(),
            ignore_patterns: Vec::new(),
            extra_dictionaries: Vec::new(),
            exclude_paths: Vec::new(),
            severity: SeverityConfig::default(),
            trust_extra_dictionaries: false,
        }
    }
}

/// Per-invocation options passed to `CompiledEngine::check` / `fix`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckOptions {
    #[serde(default)]
    pub format: FormatMode,
    #[serde(default)]
    pub flavor: MarkdownFlavor,
    /// Half-open UTF-8 byte ranges bound to the input snapshot passed to the engine.
    #[serde(default)]
    pub exclude_ranges: Vec<ByteSpan>,
    #[serde(default)]
    pub allow_heading_autofix: Option<bool>,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            format: FormatMode::Markdown,
            flavor: MarkdownFlavor::Gfm,
            exclude_ranges: Vec::new(),
            allow_heading_autofix: None,
        }
    }
}

/// Half-open UTF-8 byte interval `[start, end)` on a specific input text snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ByteSpan {
    pub start: usize,
    pub end: usize,
}

impl ByteSpan {
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    #[must_use]
    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }

    #[must_use]
    pub const fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

/// Engine diagnostic tied to a contiguous UTF-8 span in the original input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub rule_id: String,
    pub tier: Tier,
    pub origin: Origin,
    pub severity: Severity,
    pub fix: FixSafety,
    pub allow_autofix: bool,
    pub pattern: String,
    pub suggestions: Vec<Suggestion>,
    pub note: Option<String>,
    pub span: ByteSpan,
}

/// Single non-overlapping text replacement edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextEdit {
    pub span: ByteSpan,
    pub replacement: String,
    pub rule_id: String,
}

/// Controls which rules are eligible for automatic replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum FixMode {
    #[default]
    SafeOnly,
    IncludeUnsafe,
}

/// Outcome of an idempotent fix pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixResult {
    pub text: String,
    pub edits_applied: usize,
    pub remaining_diagnostics: Vec<Diagnostic>,
    /// Input `exclude_ranges` shifted into `text` coordinates for subsequent passes.
    #[serde(default)]
    pub exclude_ranges: Vec<ByteSpan>,
}

/// Resource ceilings enforced by `honji-core` to bound memory and CPU consumption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLimits {
    pub max_dictionary_bytes: usize,
    pub max_total_extra_dictionary_bytes: usize,
    pub max_extra_dictionaries: usize,
    pub max_total_rules: usize,
    pub max_pattern_bytes: usize,
    pub max_input_bytes: usize,
    pub max_candidates: usize,
    pub max_diagnostics: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_dictionary_bytes: 2 * 1024 * 1024,
            max_total_extra_dictionary_bytes: 8 * 1024 * 1024,
            max_extra_dictionaries: 16,
            max_total_rules: 50_000,
            max_pattern_bytes: 256,
            max_input_bytes: 10 * 1024 * 1024,
            max_candidates: 200_000,
            max_diagnostics: 50_000,
        }
    }
}

/// Public rule metadata summary for listing, explaining, and WASM inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleInfo {
    pub id: String,
    pub tier: Tier,
    pub origin: Origin,
    pub fix: FixSafety,
    pub pos: PosTag,
    pub pattern: String,
    pub suggestions: Vec<Suggestion>,
    pub note: Option<String>,
    pub note_status: NoteStatus,
    pub sources: Vec<String>,
}
