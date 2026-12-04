use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::dictionary::{
    expand_rule_patterns, is_forbidden_unicode, is_hiragana, is_kanji, is_katakana,
    is_known_context_token, is_valid_rule_id,
};
use crate::engine::CompiledEngine;
use crate::model::{
    BuiltinBundle, CheckOptions, Config, DictionaryFile, FixSafety, FormatMode, NoteStatus, PosTag,
    Profile, ResourceLimits, Rule, TextEdit, Tier,
};

/// Severity of a dictionary validation issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ValidationSeverity {
    Error,
    Warning,
}

/// Single diagnostic produced by static dictionary validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub severity: ValidationSeverity,
    pub rule_id: Option<String>,
    pub check: String,
    pub message: String,
}

/// Aggregated validation output across a dictionary bundle and optional extra dictionaries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidatorReport {
    pub issues: Vec<ValidationIssue>,
}

impl ValidatorReport {
    /// Returns `true` if at least one `ValidationSeverity::Error` was recorded.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.issues
            .iter()
            .any(|i| i.severity == ValidationSeverity::Error)
    }

    /// Number of error-level issues.
    #[must_use]
    pub fn error_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == ValidationSeverity::Error)
            .count()
    }

    /// Number of warning-level issues.
    #[must_use]
    pub fn warning_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == ValidationSeverity::Warning)
            .count()
    }

    fn error(&mut self, rule_id: Option<&str>, check: &str, message: impl Into<String>) {
        self.issues.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            rule_id: rule_id.map(ToOwned::to_owned),
            check: check.to_owned(),
            message: message.into(),
        });
    }

    fn warning(&mut self, rule_id: Option<&str>, check: &str, message: impl Into<String>) {
        self.issues.push(ValidationIssue {
            severity: ValidationSeverity::Warning,
            rule_id: rule_id.map(ToOwned::to_owned),
            check: check.to_owned(),
            message: message.into(),
        });
    }
}

/// Validates a `BuiltinBundle` and any `extra_dicts` against all static quality checks.
#[must_use]
pub fn validate_bundle(bundle: &BuiltinBundle, extra_dicts: &[DictionaryFile]) -> ValidatorReport {
    let mut report = ValidatorReport::default();

    if bundle.protected.schema_version != 1 {
        report.error(
            None,
            "schema",
            format!(
                "protected dictionary schema_version must be 1, got {}",
                bundle.protected.schema_version
            ),
        );
    }
    if bundle.glyph_fallback.schema_version != 1 {
        report.error(
            None,
            "schema",
            format!(
                "glyph_fallback schema_version must be 1, got {}",
                bundle.glyph_fallback.schema_version
            ),
        );
    }

    let fallback_targets: BTreeSet<char> = bundle
        .glyph_fallback
        .x0208
        .iter()
        .filter(|(k, v)| k != v)
        .map(|(_, v)| *v)
        .collect();

    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut active_rule_ids: HashSet<String> = HashSet::new();
    let mut seen_patterns: HashMap<String, (String, Vec<String>)> = HashMap::new();

    let all_dicts: Vec<(bool, &DictionaryFile)> = bundle
        .dictionaries
        .iter()
        .map(|d| (false, d))
        .chain(extra_dicts.iter().map(|d| (true, d)))
        .collect();

    // Checks 1..=6 and 9 (static per-dictionary and cross-dictionary checks).
    for &(is_extra, dict) in &all_dicts {
        if dict.schema_version != 1 {
            report.error(
                None,
                "schema",
                format!(
                    "dictionary `{}` has unsupported schema_version {}",
                    dict.meta.description, dict.schema_version
                ),
            );
        }

        for dep in &dict.deprecated {
            if !is_valid_rule_id(&dep.id) {
                report.error(
                    Some(&dep.id),
                    "id-format",
                    format!("deprecated rule id `{}` does not match ^[a-z0-9]+(-[a-z0-9]+)*$", dep.id),
                );
            }
            if !seen_ids.insert(dep.id.clone()) {
                report.error(
                    Some(&dep.id),
                    "id-uniqueness",
                    format!("duplicate rule/deprecated id `{}`", dep.id),
                );
            }
        }

        for rule in &dict.rules {
            // Check 2: ID format & uniqueness
            if !is_valid_rule_id(&rule.id) {
                report.error(
                    Some(&rule.id),
                    "id-format",
                    format!("rule id `{}` does not match ^[a-z0-9]+(-[a-z0-9]+)*$", rule.id),
                );
            }
            if !seen_ids.insert(rule.id.clone()) {
                report.error(
                    Some(&rule.id),
                    "id-uniqueness",
                    format!("duplicate rule id `{}`", rule.id),
                );
            }
            active_rule_ids.insert(rule.id.clone());

            // Check 1: Schema & structural constraints
            validate_rule_schema(rule, &mut report);

            // Check 4: Tier 3 single-kanji ban
            if dict.meta.tier == Tier::Tier3 {
                let mut chars = rule.pattern.chars();
                if let (Some(ch), None) = (chars.next(), chars.next())
                    && is_kanji(ch)
                {
                    report.error(
                        Some(&rule.id),
                        "tier3-single-kanji",
                        format!("Tier 3 forbids single-kanji pattern `{}`", rule.pattern),
                    );
                }
            }

            // Check 5: NFC, forbidden Unicode ranges, and reverse glyph fallback warning
            check_unicode_field(&rule.id, "pattern", &rule.pattern, &mut report);
            for s in &rule.suggestions {
                check_unicode_field(&rule.id, "suggestion.text", &s.text, &mut report);
                if !is_extra {
                    for ch in s.text.chars() {
                        if fallback_targets.contains(&ch) {
                            report.warning(
                                Some(&rule.id),
                                "glyph-fallback-reverse",
                                format!(
                                    "built-in suggestion `{}` contains X0208 fallback glyph `{ch}`",
                                    s.text
                                ),
                            );
                        }
                    }
                }
            }
            for ex in &rule.exclude {
                check_unicode_field(&rule.id, "exclude", ex, &mut report);
            }

            // Check 6: 6 conditions for fix = "safe"
            if rule.fix == FixSafety::Safe {
                validate_safe_fix_conditions(rule, &mut report);
            }

            // Check 9: IME reading validation
            validate_ime_readings(rule, &mut report);

            // Check 3: Expanded pattern conflict detection
            for (expanded_pat, expanded_suggs) in expand_rule_patterns(rule) {
                let sugg_texts: Vec<String> =
                    expanded_suggs.iter().map(|s| s.text.clone()).collect();
                if let Some((other_id, other_suggs)) = seen_patterns.get(&expanded_pat) {
                    if other_id != &rule.id {
                        let kind = if other_suggs == &sugg_texts {
                            "duplicate pattern"
                        } else {
                            "conflicting suggestions for pattern"
                        };
                        report.error(
                            Some(&rule.id),
                            "pattern-conflict",
                            format!("{kind} `{expanded_pat}` (also defined by `{other_id}`)"),
                        );
                    }
                } else {
                    seen_patterns.insert(expanded_pat, (rule.id.clone(), sugg_texts));
                }
            }
        }
    }

    // Check 2b: Deprecated `replaced_by` target exists in active rules.
    for &(_, dict) in &all_dicts {
        for dep in &dict.deprecated {
            if let Some(target) = &dep.replaced_by
                && !active_rule_ids.contains(target)
            {
                report.error(
                    Some(&dep.id),
                    "deprecated-target",
                    format!(
                        "deprecated rule `{}` references non-existent replaced_by `{target}`",
                        dep.id
                    ),
                );
            }
        }
    }

    // Check 5b: Protected entries NFC and forbidden Unicode.
    for entry in &bundle.protected.entries {
        if entry.pattern.is_empty() {
            report.error(None, "schema", "protected entry must not have empty pattern");
        }
        check_unicode_field("protected", "pattern", &entry.pattern, &mut report);
    }

    // Checks 7 & 8: Single-step chaining/cycle and tests.hit / tests.pass against CompiledEngine.
    let engine_config = Config {
        profile: Some(Profile::Purist),
        enabled_tiers: Some(vec![Tier::Tier1, Tier::Tier2, Tier::Tier3]),
        trust_extra_dictionaries: true,
        ..Config::default()
    };

    let engine = match CompiledEngine::from_bundle(
        bundle.clone(),
        engine_config,
        extra_dicts,
        ResourceLimits::default(),
    ) {
        Ok(e) => e,
        Err(err) => {
            report.error(
                None,
                "engine-compile",
                format!("failed to compile engine for dynamic checks: {err}"),
            );
            return report;
        }
    };

    let plain_opts = CheckOptions {
        format: FormatMode::Plain,
        ..CheckOptions::default()
    };

    for &(_, dict) in &all_dicts {
        for rule in &dict.rules {
            // Check 7: Single-step chaining / cycle check on suggestion texts.
            for (_, suggs) in expand_rule_patterns(rule) {
                for s in &suggs {
                    match engine.check(&s.text, &plain_opts) {
                        Ok(diags) => {
                            if let Some(first) = diags.first() {
                                report.error(
                                    Some(&rule.id),
                                    "chaining-cycle",
                                    format!(
                                        "suggestion `{}` triggers rule `{}` (`{}`)",
                                        s.text, first.rule_id, first.pattern
                                    ),
                                );
                            }
                        }
                        Err(err) => {
                            report.error(
                                Some(&rule.id),
                                "chaining-cycle",
                                format!("engine check failed on suggestion `{}`: {err}", s.text),
                            );
                        }
                    }
                }
            }

            // Check 8: Execute tests.hit and tests.pass.
            for [input, expected] in &rule.tests.hit {
                match engine.check(input, &plain_opts) {
                    Ok(diags) => {
                        let matching_edits: Vec<TextEdit> = diags
                            .iter()
                            .filter(|d| d.rule_id == rule.id && !d.suggestions.is_empty())
                            .map(|d| TextEdit {
                                span: d.span,
                                replacement: d.suggestions[0].text.clone(),
                                rule_id: d.rule_id.clone(),
                            })
                            .collect();
                        if matching_edits.is_empty() {
                            report.error(
                                Some(&rule.id),
                                "tests-hit",
                                format!("tests.hit input `{input}` did not trigger `{}`", rule.id),
                            );
                            continue;
                        }
                        match CompiledEngine::apply_edits(input, &matching_edits) {
                            Ok(actual) if &actual == expected => {}
                            Ok(actual) => {
                                report.error(
                                    Some(&rule.id),
                                    "tests-hit",
                                    format!(
                                        "tests.hit mismatch for `{input}`: expected `{expected}`, got `{actual}`"
                                    ),
                                );
                            }
                            Err(err) => {
                                report.error(
                                    Some(&rule.id),
                                    "tests-hit",
                                    format!("tests.hit apply_edits failed for `{input}`: {err}"),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        report.error(
                            Some(&rule.id),
                            "tests-hit",
                            format!("tests.hit check failed for `{input}`: {err}"),
                        );
                    }
                }
            }

            for input in &rule.tests.pass {
                match engine.check(input, &plain_opts) {
                    Ok(diags) => {
                        if !diags.is_empty() {
                            let ids: Vec<&str> =
                                diags.iter().map(|d| d.rule_id.as_str()).collect();
                            report.error(
                                Some(&rule.id),
                                "tests-pass",
                                format!(
                                    "tests.pass input `{input}` unexpectedly triggered rule(s) [{}]",
                                    ids.join(", ")
                                ),
                            );
                        }
                    }
                    Err(err) => {
                        report.error(
                            Some(&rule.id),
                            "tests-pass",
                            format!("tests.pass check failed for `{input}`: {err}"),
                        );
                    }
                }
            }
        }
    }

    report
}

fn validate_rule_schema(rule: &Rule, report: &mut ValidatorReport) {
    if rule.pattern.is_empty() {
        report.error(Some(&rule.id), "schema", "pattern must not be empty");
    }
    if rule.suggestions.is_empty() {
        report.error(
            Some(&rule.id),
            "schema",
            "suggestions must contain at least 1 entry",
        );
    }
    if rule.suggestions.len() > 1 && rule.fix != FixSafety::Suggest {
        report.error(
            Some(&rule.id),
            "schema",
            "rules with multiple suggestions must use fix = \"suggest\"",
        );
    }
    if rule.pos == PosTag::Verb && rule.conj.is_none() {
        report.error(
            Some(&rule.id),
            "schema",
            "verb rules must specify `conj`",
        );
    }
    if rule.pos != PosTag::Verb && rule.conj.is_some() {
        report.error(
            Some(&rule.id),
            "schema",
            "non-verb rules must not specify `conj`",
        );
    }
    if rule.note.trim().is_empty() {
        report.error(Some(&rule.id), "schema", "note must not be empty");
    }
    if rule.note.contains(['\t', '\n', '\r']) {
        report.error(
            Some(&rule.id),
            "schema",
            "note must not contain tabs or newlines",
        );
    }
    for src in &rule.sources {
        if src.trim().is_empty() {
            report.error(
                Some(&rule.id),
                "schema",
                "sources must not contain empty or whitespace-only entries",
            );
        }
    }
    if rule.note_status == NoteStatus::Verified
        && rule.sources.iter().all(|s| s.trim().is_empty())
    {
        report.error(
            Some(&rule.id),
            "schema",
            "verified rules must provide at least one source",
        );
    }

    let multi = rule.suggestions.len() > 1;
    for s in &rule.suggestions {
        if s.text.is_empty() {
            report.error(
                Some(&rule.id),
                "schema",
                "suggestion.text must not be empty",
            );
        }
        if s.text == rule.pattern {
            report.error(
                Some(&rule.id),
                "schema",
                format!("suggestion.text `{}` equals pattern", s.text),
            );
        }
        if s.reading.is_some() && s.readings.is_some() {
            report.error(
                Some(&rule.id),
                "schema",
                "`reading` and `readings` are mutually exclusive",
            );
        }
        if multi && s.gloss.as_deref().is_none_or(str::is_empty) {
            report.error(
                Some(&rule.id),
                "schema",
                format!(
                    "suggestion `{}` must specify non-empty `gloss` when multiple suggestions exist",
                    s.text
                ),
            );
        }
    }

    for ctx in rule.preceded_by.iter().chain(rule.not_preceded_by.iter()) {
        if ctx.is_empty() {
            report.error(Some(&rule.id), "schema", "context matcher must not be empty");
        } else if ctx == "@eos" {
            report.error(
                Some(&rule.id),
                "schema",
                "`@eos` is not valid in preceded_by / not_preceded_by",
            );
        } else if ctx.starts_with('@') && !is_known_context_token(ctx) {
            report.error(
                Some(&rule.id),
                "schema",
                format!("unknown context token `{ctx}`"),
            );
        }
    }
    for ctx in rule.followed_by.iter().chain(rule.not_followed_by.iter()) {
        if ctx.is_empty() {
            report.error(Some(&rule.id), "schema", "context matcher must not be empty");
        } else if ctx == "@bos" {
            report.error(
                Some(&rule.id),
                "schema",
                "`@bos` is not valid in followed_by / not_followed_by",
            );
        } else if ctx.starts_with('@') && !is_known_context_token(ctx) {
            report.error(
                Some(&rule.id),
                "schema",
                format!("unknown context token `{ctx}`"),
            );
        }
    }

    for ex in &rule.exclude {
        if ex.is_empty() || ex == &rule.pattern {
            report.error(
                Some(&rule.id),
                "schema",
                format!(
                    "exclude entry `{ex}` must not be empty or equal to pattern `{}`",
                    rule.pattern
                ),
            );
        } else if !ex.contains(&rule.pattern) {
            report.warning(
                Some(&rule.id),
                "redundant-exclude",
                format!(
                    "exclude entry `{ex}` does not contain pattern `{}` as a substring",
                    rule.pattern
                ),
            );
        }
    }
}

fn check_unicode_field(rule_id: &str, field: &str, value: &str, report: &mut ValidatorReport) {
    if !value.nfc().eq(value.chars()) {
        report.error(
            Some(rule_id),
            "unicode-nfc",
            format!("{field} `{value}` is not NFC normalized"),
        );
    }
    for ch in value.chars() {
        if is_forbidden_unicode(ch) {
            report.error(
                Some(rule_id),
                "unicode-range",
                format!(
                    "{field} `{value}` contains forbidden character `{ch}` (U+{:04X})",
                    ch as u32
                ),
            );
        }
    }
}

fn validate_safe_fix_conditions(rule: &Rule, report: &mut ValidatorReport) {
    if rule.suggestions.len() != 1 {
        report.error(
            Some(&rule.id),
            "safe-fix",
            "safe rule must have exactly 1 suggestion",
        );
    }
    if rule.tests.hit.len() < 2 {
        report.error(
            Some(&rule.id),
            "safe-fix",
            format!(
                "safe rule requires at least 2 tests.hit entries (found {})",
                rule.tests.hit.len()
            ),
        );
    }
    if rule.tests.pass.len() < 2 {
        report.error(
            Some(&rule.id),
            "safe-fix",
            format!(
                "safe rule requires at least 2 tests.pass entries (found {})",
                rule.tests.pass.len()
            ),
        );
    }
    if rule.note_status != NoteStatus::Verified {
        report.error(
            Some(&rule.id),
            "safe-fix",
            "safe rule must have note_status = \"verified\"",
        );
    }
    if !rule.sources.iter().any(|s| !s.trim().is_empty()) {
        report.error(
            Some(&rule.id),
            "safe-fix",
            "safe rule must list at least one primary source",
        );
    }

    let char_count = rule.pattern.chars().count();
    let has_kanji = rule.pattern.chars().any(is_kanji);
    let starts_with_kana = rule
        .pattern
        .chars()
        .next()
        .is_some_and(|c| is_hiragana(c) || is_katakana(c));
    let ends_with_kana = rule
        .pattern
        .chars()
        .next_back()
        .is_some_and(|c| is_hiragana(c) || is_katakana(c));
    let has_before_guard = rule
        .preceded_by
        .iter()
        .chain(rule.not_preceded_by.iter())
        .any(|c| !c.is_empty() && c != "@eos" && (!c.starts_with('@') || is_known_context_token(c)));
    let has_after_guard = rule
        .followed_by
        .iter()
        .chain(rule.not_followed_by.iter())
        .any(|c| !c.is_empty() && c != "@bos" && (!c.starts_with('@') || is_known_context_token(c)));
    let has_exclude_guard = rule
        .exclude
        .iter()
        .any(|ex| !ex.is_empty() && ex != &rule.pattern && ex.contains(&rule.pattern));
    let has_guard = has_before_guard || has_after_guard || has_exclude_guard;

    if char_count < 2 || !has_kanji || ((starts_with_kana || ends_with_kana) && !has_guard) {
        report.error(
            Some(&rule.id),
            "safe-fix",
            format!(
                "safe rule pattern `{}` must be a compound (>=2 chars with kanji) and kana-endpoint patterns require an effective context guard or exclude",
                rule.pattern
            ),
        );
    }
}

fn validate_ime_readings(rule: &Rule, report: &mut ValidatorReport) {
    for s in &rule.suggestions {
        for reading in s.resolved_readings() {
            if reading.is_empty() {
                report.error(
                    Some(&rule.id),
                    "ime-reading",
                    format!("suggestion `{}` has an empty reading", s.text),
                );
                continue;
            }
            if reading.chars().count() > 64 {
                report.error(
                    Some(&rule.id),
                    "ime-reading",
                    format!("reading `{reading}` exceeds 64 characters"),
                );
            }
            if !reading.chars().all(|c| is_hiragana(c) || c == 'ー') {
                report.error(
                    Some(&rule.id),
                    "ime-reading",
                    format!("reading `{reading}` must contain only hiragana or `ー`"),
                );
            }
        }
    }
}

