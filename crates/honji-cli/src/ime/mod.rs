pub mod google_ime;
pub mod macos_plist;
pub mod macos_text;
pub mod msime;
pub mod skk;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use honji_core::{
    BuiltinBundle, CompiledEngine, Config, DictionaryFile, NoteStatus, PosTag, Profile,
    ResourceLimits,
};

use crate::error::CliError;
use crate::fs_safe::atomic_write_new_or_replace;

/// Supported Japanese IME export targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ImeTarget {
    Macos,
    MacosText,
    Google,
    Mozc,
    Skk,
    Msime,
}

/// Output character encoding for SKK dictionary export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SkkEncoding {
    #[value(name = "utf-8")]
    Utf8,
    #[value(name = "euc-jp")]
    EucJp,
}

/// Options controlling `honji export ime`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportImeOptions {
    pub target: ImeTarget,
    pub encoding: SkkEncoding,
    pub prefix: String,
    pub no_comment_prefix: bool,
    pub suggest_only: bool,
    pub output: Option<PathBuf>,
}

/// Normalized, deduplicated IME dictionary entry ready for target-specific encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImeEntry {
    pub reading: String,
    pub word: String,
    pub pos: PosTag,
    pub comment: String,
}

/// Exports the resolved dictionary rules to the requested Japanese IME format.
///
/// Writes to `opts.output` when specified, or standard output otherwise, and
/// returns any non-fatal skip/encoding warnings for `stderr`.
pub fn run_export_ime(
    bundle: &BuiltinBundle,
    config: &Config,
    extra_dicts: &[DictionaryFile],
    opts: &ExportImeOptions,
    limits: &ResourceLimits,
) -> Result<Vec<String>, CliError> {
    let (bytes, warnings) = render_ime_dictionary(bundle, config, extra_dicts, opts, limits)?;

    if let Some(path) = &opts.output {
        atomic_write_new_or_replace(path, &bytes)?;
    } else {
        let stdout = std::io::stdout();
        let mut handle = stdout.lock();
        handle.write_all(&bytes).map_err(|source| CliError::Io {
            path: PathBuf::from("<stdout>"),
            source,
        })?;
        handle.flush().map_err(|source| CliError::Io {
            path: PathBuf::from("<stdout>"),
            source,
        })?;
    }

    Ok(warnings)
}

/// Renders the IME dictionary bytes and collects non-fatal warnings without performing I/O.
pub(crate) fn render_ime_dictionary(
    bundle: &BuiltinBundle,
    config: &Config,
    extra_dicts: &[DictionaryFile],
    opts: &ExportImeOptions,
    limits: &ResourceLimits,
) -> Result<(Vec<u8>, Vec<String>), CliError> {
    validate_prefix(opts.target, opts.encoding, &opts.prefix)?;

    let mut effective_config = config.clone();
    if effective_config.profile.is_none() && effective_config.enabled_tiers.is_none() {
        effective_config.profile = Some(Profile::Conservative);
    }

    let engine = CompiledEngine::from_bundle(
        bundle.clone(),
        effective_config,
        extra_dicts,
        *limits,
    )?;

    let mut warnings = Vec::new();
    let mut deduped: BTreeMap<(String, String), ImeEntry> = BTreeMap::new();

    for rule in engine.rules() {
        if rule.pos == PosTag::Verb {
            warnings.push(format!(
                "warning: skipped verb rule `{}` (v1 IME export does not support verb entries)",
                rule.id
            ));
            continue;
        }

        let verified_note = (rule.note_status == NoteStatus::Verified)
            .then_some(rule.note.as_deref())
            .flatten()
            .map(sanitize_comment)
            .filter(|s| !s.is_empty());

        let is_multi = rule.suggestions.len() > 1;

        for suggestion in &rule.suggestions {
            let word = sanitize_column(&suggestion.text);
            if word.is_empty() {
                warnings.push(format!(
                    "warning: skipped empty suggestion in rule `{}`",
                    rule.id
                ));
                continue;
            }

            let readings = suggestion.resolved_readings();
            if readings.is_empty() {
                warnings.push(format!(
                    "warning: skipped suggestion `{word}` in rule `{}` (empty reading)",
                    rule.id
                ));
                continue;
            }

            let gloss = is_multi
                .then_some(suggestion.gloss.as_deref())
                .flatten()
                .map(sanitize_comment)
                .filter(|s| !s.is_empty());

            let comment = match (&gloss, &verified_note) {
                (Some(g), Some(n)) => format!("{g}: {n}"),
                (Some(g), None) => g.clone(),
                (None, Some(n)) => n.clone(),
                (None, None) => String::new(),
            };

            for raw_reading in readings {
                let clean_reading = sanitize_column(raw_reading);
                if clean_reading.is_empty() {
                    warnings.push(format!(
                        "warning: skipped suggestion `{word}` in rule `{}` (empty reading)",
                        rule.id
                    ));
                    continue;
                }
                if !clean_reading.chars().all(is_valid_kana_reading_char) {
                    warnings.push(format!(
                        "warning: skipped reading `{clean_reading}` for `{word}` in rule `{}` (non-hiragana characters)",
                        rule.id
                    ));
                    continue;
                }

                let full_reading = format!("{}{}", opts.prefix, clean_reading);
                let key = (full_reading.clone(), word.clone());

                match deduped.get_mut(&key) {
                    Some(existing) => {
                        if existing.comment.is_empty() && !comment.is_empty() {
                            existing.comment = comment.clone();
                        }
                    }
                    None => {
                        deduped.insert(
                            key,
                            ImeEntry {
                                reading: full_reading,
                                word: word.clone(),
                                pos: rule.pos,
                                comment: comment.clone(),
                            },
                        );
                    }
                }
            }
        }
    }

    let entries: Vec<ImeEntry> = deduped.into_values().collect();

    let bytes = match opts.target {
        ImeTarget::Macos => macos_plist::render(&entries).into_bytes(),
        ImeTarget::MacosText => macos_text::render(&entries, &mut warnings).into_bytes(),
        ImeTarget::Google | ImeTarget::Mozc => google_ime::render(
            &entries,
            opts.no_comment_prefix,
            opts.suggest_only,
            &mut warnings,
        )
        .into_bytes(),
        ImeTarget::Skk => skk::render(&entries, opts.encoding, &mut warnings)?,
        ImeTarget::Msime => msime::render(&entries, opts.no_comment_prefix),
    };

    Ok((bytes, warnings))
}

/// Validates `--prefix` against target-specific forbidden character rules.
pub(crate) fn validate_prefix(
    target: ImeTarget,
    encoding: SkkEncoding,
    prefix: &str,
) -> Result<(), CliError> {
    if prefix.is_empty() {
        return Ok(());
    }

    if prefix
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || !is_xml10_char(c))
    {
        return Err(CliError::ImeExport(
            "`--prefix` must not contain whitespace or control characters".to_owned(),
        ));
    }

    match target {
        ImeTarget::Skk => {
            if prefix.contains(';') || prefix.contains('>') || prefix.contains('/') {
                return Err(CliError::ImeExport(
                    "SKK `--prefix` must not contain `;`, `>`, or `/`".to_owned(),
                ));
            }
            if prefix.chars().last().is_some_and(|c| c.is_ascii_lowercase()) {
                return Err(CliError::ImeExport(
                    "SKK `--prefix` must not end with an ASCII lowercase letter (conflicts with okuri-ari)".to_owned(),
                ));
            }
            if encoding == SkkEncoding::EucJp && !skk::euc_jp_roundtrips(prefix) {
                return Err(CliError::ImeExport(
                    "SKK `--prefix` contains characters not representable losslessly in EUC-JP"
                        .to_owned(),
                ));
            }
        }
        ImeTarget::Google | ImeTarget::Mozc => {
            if prefix.starts_with('#') {
                return Err(CliError::ImeExport(
                    "Google IME / Mozc `--prefix` must not start with `#`".to_owned(),
                ));
            }
            if !prefix
                .chars()
                .all(|c| is_valid_kana_reading_char(c) || c.is_ascii_graphic())
            {
                return Err(CliError::ImeExport(
                    "Google IME / Mozc `--prefix` must contain only hiragana, `ー`, or ASCII graphic characters".to_owned(),
                ));
            }
        }
        ImeTarget::Msime => {
            if prefix.starts_with('!') {
                return Err(CliError::ImeExport(
                    "MS-IME `--prefix` must not start with `!` (conflicts with comment lines)"
                        .to_owned(),
                ));
            }
        }
        ImeTarget::Macos | ImeTarget::MacosText => {}
    }

    Ok(())
}

/// Returns `true` if `ch` is allowed in XML 1.0 documents (excluding control chars).
#[must_use]
pub(crate) const fn is_xml10_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}

#[must_use]
const fn is_valid_kana_reading_char(ch: char) -> bool {
    matches!(ch, '\u{3041}'..='\u{3096}' | '\u{309D}'..='\u{309E}' | 'ー')
}

/// Strips all control characters and XML-1.0-illegal characters from a reading or word column.
#[must_use]
pub(crate) fn sanitize_column(s: &str) -> String {
    s.chars()
        .filter(|&c| !c.is_control() && is_xml10_char(c))
        .collect()
}

/// Normalizes whitespace/newlines/tabs into single spaces and strips control/XML-illegal chars.
#[must_use]
pub(crate) fn sanitize_comment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for c in s.chars() {
        if matches!(c, '\t' | '\n' | '\r' | ' ') {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else if !c.is_control() && is_xml10_char(c) {
            out.push(c);
            prev_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Truncates `s` to at most `max_chars` Unicode scalar values, appending `…` when truncated.
#[must_use]
pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Truncates `s` to at most `max_bytes` UTF-8 bytes on a char boundary, appending `…` when truncated.
#[must_use]
pub(crate) fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    const ELLIPSIS: &str = "…";
    if max_bytes < ELLIPSIS.len() {
        return String::new();
    }
    let budget = max_bytes - ELLIPSIS.len();
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        let next = idx + ch.len_utf8();
        if next > budget {
            break;
        }
        end = next;
    }
    let mut out = String::with_capacity(end + ELLIPSIS.len());
    out.push_str(&s[..end]);
    out.push_str(ELLIPSIS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use honji_core::{
        DictionaryMeta, FixSafety, GlyphFallbackFile, Origin, ProtectedFile, Rule, RuleTests,
        Suggestion, Tier,
    };

    fn test_bundle(rules: Vec<Rule>) -> BuiltinBundle {
        BuiltinBundle {
            dictionary_version: "test".to_owned(),
            dictionaries: vec![honji_core::DictionaryFile {
                schema_version: 1,
                meta: DictionaryMeta {
                    tier: Tier::Tier1,
                    description: "test".to_owned(),
                    dictionary_version: Some("test".to_owned()),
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

    fn make_rule(id: &str, pattern: &str, pos: PosTag, suggestions: Vec<Suggestion>) -> Rule {
        Rule {
            id: id.to_owned(),
            origin: Origin::Joyo2010,
            pattern: pattern.to_owned(),
            fix: FixSafety::Suggest,
            pos,
            conj: None,
            suggestions,
            preceded_by: Vec::new(),
            not_preceded_by: Vec::new(),
            followed_by: Vec::new(),
            not_followed_by: Vec::new(),
            exclude: Vec::new(),
            note: "検証済みノート".to_owned(),
            note_status: NoteStatus::Verified,
            sources: Vec::new(),
            tests: RuleTests::default(),
        }
    }

    #[test]
    fn default_export_uses_tier1_only_and_deduplicates() {
        let mut t2_rule = make_rule(
            "t2-henshu",
            "編集",
            PosTag::Sahen,
            vec![Suggestion {
                text: "編輯".to_owned(),
                reading: Some("へんしゅう".to_owned()),
                readings: None,
                gloss: None,
            }],
        );
        t2_rule.origin = Origin::Kakikae1956;

        let bundle = BuiltinBundle {
            dictionary_version: "test".to_owned(),
            dictionaries: vec![
                honji_core::DictionaryFile {
                    schema_version: 1,
                    meta: DictionaryMeta {
                        tier: Tier::Tier1,
                        description: "t1".to_owned(),
                        dictionary_version: None,
                    },
                    rules: vec![
                        make_rule(
                            "kison-a",
                            "き損",
                            PosTag::Sahen,
                            vec![Suggestion {
                                text: "毀損".to_owned(),
                                reading: Some("きそん".to_owned()),
                                readings: None,
                                gloss: None,
                            }],
                        ),
                        make_rule(
                            "kison-b",
                            "棄損",
                            PosTag::Sahen,
                            vec![Suggestion {
                                text: "毀損".to_owned(),
                                reading: Some("きそん".to_owned()),
                                readings: None,
                                gloss: None,
                            }],
                        ),
                    ],
                    deprecated: Vec::new(),
                },
                honji_core::DictionaryFile {
                    schema_version: 1,
                    meta: DictionaryMeta {
                        tier: Tier::Tier2,
                        description: "t2".to_owned(),
                        dictionary_version: None,
                    },
                    rules: vec![t2_rule],
                    deprecated: Vec::new(),
                },
            ],
            protected: ProtectedFile {
                schema_version: 1,
                entries: Vec::new(),
            },
            glyph_fallback: GlyphFallbackFile {
                schema_version: 1,
                x0208: BTreeMap::new(),
            },
        };

        let opts = ExportImeOptions {
            target: ImeTarget::Google,
            encoding: SkkEncoding::Utf8,
            prefix: String::new(),
            no_comment_prefix: false,
            suggest_only: false,
            output: None,
        };

        let (bytes, warnings) = render_ime_dictionary(
            &bundle,
            &Config::default(),
            &[],
            &opts,
            &ResourceLimits::default(),
        )
        .unwrap();
        assert!(warnings.is_empty());
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(text, "きそん\t毀損\t名詞サ変\t[honji] 検証済みノート\n");
    }

    #[test]
    fn verb_and_empty_reading_are_warned_and_skipped() {
        let mut verb = make_rule(
            "verb-1",
            "はが",
            PosTag::Verb,
            vec![Suggestion {
                text: "剝が".to_owned(),
                reading: Some("はが".to_owned()),
                readings: None,
                gloss: None,
            }],
        );
        verb.conj = Some(honji_core::VerbConj::GodanGa);

        let no_reading = make_rule(
            "no-read",
            "かいざん",
            PosTag::Noun,
            vec![Suggestion {
                text: "改竄".to_owned(),
                reading: None,
                readings: None,
                gloss: None,
            }],
        );

        let bundle = test_bundle(vec![verb, no_reading]);
        let opts = ExportImeOptions {
            target: ImeTarget::Google,
            encoding: SkkEncoding::Utf8,
            prefix: String::new(),
            no_comment_prefix: false,
            suggest_only: false,
            output: None,
        };
        let (bytes, warnings) = render_ime_dictionary(
            &bundle,
            &Config::default(),
            &[],
            &opts,
            &ResourceLimits::default(),
        )
        .unwrap();
        assert!(bytes.is_empty());
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn prefix_validation_rejects_forbidden_chars() {
        assert!(validate_prefix(ImeTarget::Skk, SkkEncoding::Utf8, ";").is_err());
        assert!(validate_prefix(ImeTarget::Skk, SkkEncoding::Utf8, ">").is_err());
        assert!(validate_prefix(ImeTarget::Skk, SkkEncoding::Utf8, "a/b").is_err());
        assert!(validate_prefix(ImeTarget::Skk, SkkEncoding::Utf8, "ka").is_err());
        assert!(validate_prefix(ImeTarget::Skk, SkkEncoding::Utf8, "ほ ").is_err());
        assert!(validate_prefix(ImeTarget::Skk, SkkEncoding::Utf8, "ほんじ").is_ok());

        assert!(validate_prefix(ImeTarget::Google, SkkEncoding::Utf8, "#h").is_err());
        assert!(validate_prefix(ImeTarget::Google, SkkEncoding::Utf8, "h#").is_ok());
        assert!(validate_prefix(ImeTarget::Macos, SkkEncoding::Utf8, "a b").is_err());
        assert!(validate_prefix(ImeTarget::Msime, SkkEncoding::Utf8, "a\tb").is_err());
    }
}
