use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

use daachorse::CharwiseDoubleArrayAhoCorasick;

use crate::dictionary::{
    builtin_bundle, expand_rule_patterns, is_hiragana, is_kanji, is_katakana, parse_config_json,
    parse_dictionary_json, resolve_rules,
};
use crate::error::HonjiError;
use crate::fixer;
use crate::markdown::extract_editable_spans_lazy;
use crate::model::{
    BuiltinBundle, ByteSpan, CheckOptions, Config, Diagnostic, DictionaryFile, FixMode, FixResult,
    LoadedRule, ResourceLimits, RuleInfo, Suggestion, TextEdit,
};

const MAX_DIAGNOSTIC_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
struct ExpandedEntry {
    rule_idx: usize,
    pattern: String,
    suggestions: Vec<Suggestion>,
}

#[derive(Debug, Clone, Copy, Default)]
struct ExclusionMeta {
    is_global: bool,
    has_rule_refs: bool,
}

#[derive(Debug, Clone, Default)]
struct CompiledContext {
    preceded_by: Vec<String>,
    not_preceded_by: Vec<String>,
    followed_by: Vec<String>,
    not_followed_by: Vec<String>,
}

#[derive(Debug, Clone)]
struct Candidate {
    orig_span: ByteSpan,
    rule_idx: usize,
    entry_idx: usize,
    allow_autofix: bool,
}

/// Compiled, deterministic orthography checking and fixing engine.
pub struct CompiledEngine {
    config: Config,
    limits: ResourceLimits,
    dictionary_version: String,
    rules: Vec<LoadedRule>,
    rule_contexts: Vec<CompiledContext>,
    rule_exclude_ids: Vec<Vec<usize>>,
    expanded_entries: Vec<ExpandedEntry>,
    rule_ac: Option<CharwiseDoubleArrayAhoCorasick<usize>>,
    excl_metas: Vec<ExclusionMeta>,
    exclusion_ac: Option<CharwiseDoubleArrayAhoCorasick<usize>>,
}

impl CompiledEngine {
    /// Constructs a compiled engine from the built-in bundle, `config`, `extra_dicts`, and `limits`.
    pub fn from_builtin(
        config: Config,
        extra_dicts: Vec<DictionaryFile>,
        limits: ResourceLimits,
    ) -> Result<Self, HonjiError> {
        Self::from_bundle(builtin_bundle(), config, &extra_dicts, limits)
    }

    /// Constructs a compiled engine from optional config JSON and extra dictionary JSON strings.
    pub fn from_builtin_json_dicts(
        config_json: Option<&str>,
        extra_dicts_json: &[String],
        limits: ResourceLimits,
    ) -> Result<Self, HonjiError> {
        let config = match config_json {
            Some(raw) => parse_config_json(raw)?,
            None => Config::default(),
        };

        if extra_dicts_json.len() > limits.max_extra_dictionaries {
            return Err(HonjiError::LimitExceeded {
                kind: "max_extra_dictionaries",
                limit: limits.max_extra_dictionaries,
            });
        }

        let mut total_extra_bytes = 0usize;
        let mut extra_dicts = Vec::with_capacity(extra_dicts_json.len());
        for raw in extra_dicts_json {
            if raw.len() > limits.max_dictionary_bytes {
                return Err(HonjiError::LimitExceeded {
                    kind: "max_dictionary_bytes",
                    limit: limits.max_dictionary_bytes,
                });
            }
            total_extra_bytes = total_extra_bytes.saturating_add(raw.len());
            if total_extra_bytes > limits.max_total_extra_dictionary_bytes {
                return Err(HonjiError::LimitExceeded {
                    kind: "max_total_extra_dictionary_bytes",
                    limit: limits.max_total_extra_dictionary_bytes,
                });
            }
            extra_dicts.push(parse_dictionary_json(raw)?);
        }

        Self::from_builtin(config, extra_dicts, limits)
    }

    /// Constructs a compiled engine from an explicit `BuiltinBundle`.
    pub fn from_bundle(
        bundle: BuiltinBundle,
        config: Config,
        extra_dicts: &[DictionaryFile],
        limits: ResourceLimits,
    ) -> Result<Self, HonjiError> {
        let rules = resolve_rules(&bundle, &config, extra_dicts, &limits)?;

        // 1. Build Rule automaton (MatchKind::Standard via `with_values`).
        let mut seen_patterns: BTreeMap<String, usize> = BTreeMap::new();
        let mut expanded_entries: Vec<ExpandedEntry> = Vec::new();
        let mut rule_patvals: Vec<(String, usize)> = Vec::new();

        for (rule_idx, loaded) in rules.iter().enumerate() {
            for (pattern, suggestions) in expand_rule_patterns(&loaded.rule) {
                if pattern.len() > limits.max_pattern_bytes {
                    return Err(HonjiError::LimitExceeded {
                        kind: "max_pattern_bytes",
                        limit: limits.max_pattern_bytes,
                    });
                }
                if let Some(&prev_idx) = seen_patterns.get(&pattern) {
                    if prev_idx != rule_idx {
                        return Err(HonjiError::ConflictingPattern {
                            pattern,
                            first_id: rules[prev_idx].rule.id.clone(),
                            second_id: loaded.rule.id.clone(),
                        });
                    }
                    continue;
                }
                let entry_idx = expanded_entries.len();
                seen_patterns.insert(pattern.clone(), rule_idx);
                expanded_entries.push(ExpandedEntry {
                    rule_idx,
                    pattern: pattern.clone(),
                    suggestions,
                });
                rule_patvals.push((pattern, entry_idx));
            }
        }

        let rule_ac = if rule_patvals.is_empty() {
            None
        } else {
            Some(
                CharwiseDoubleArrayAhoCorasick::with_values(rule_patvals)
                    .map_err(|e| HonjiError::InvalidDictionary(e.to_string()))?,
            )
        };

        // 2. Build Exclusion automaton (MatchKind::Standard via `with_values`).
        // All exclusion patterns are normalized with kana composition so they match
        // against `MatchingView` identically for both NFC and NFD inputs/configs.
        #[derive(Default)]
        struct ExclBuildMeta {
            is_global: bool,
            rule_indices: Vec<usize>,
        }

        let mut excl_map: BTreeMap<String, ExclBuildMeta> = BTreeMap::new();
        for entry in &bundle.protected.entries {
            if entry.pattern.is_empty() {
                return Err(HonjiError::InvalidDictionary(
                    "protected entry must not have an empty pattern".to_owned(),
                ));
            }
            if entry.pattern.len() > limits.max_pattern_bytes {
                return Err(HonjiError::LimitExceeded {
                    kind: "max_pattern_bytes",
                    limit: limits.max_pattern_bytes,
                });
            }
            let normalized = compose_kana_str(&entry.pattern).into_owned();
            excl_map.entry(normalized).or_default().is_global = true;
        }
        for pat in &config.ignore_patterns {
            if pat.is_empty() {
                return Err(HonjiError::InvalidConfig(
                    "ignore_patterns must not contain empty strings".to_owned(),
                ));
            }
            if pat.len() > limits.max_pattern_bytes {
                return Err(HonjiError::LimitExceeded {
                    kind: "max_pattern_bytes",
                    limit: limits.max_pattern_bytes,
                });
            }
            let normalized = compose_kana_str(pat).into_owned();
            excl_map.entry(normalized).or_default().is_global = true;
        }
        for (rule_idx, loaded) in rules.iter().enumerate() {
            for ex in &loaded.rule.exclude {
                let normalized = compose_kana_str(ex).into_owned();
                excl_map
                    .entry(normalized)
                    .or_default()
                    .rule_indices
                    .push(rule_idx);
            }
        }

        let mut excl_metas = Vec::with_capacity(excl_map.len());
        let mut excl_patvals = Vec::with_capacity(excl_map.len());
        let mut rule_exclude_ids = vec![Vec::new(); rules.len()];
        for (pat, meta) in excl_map {
            let idx = excl_metas.len();
            for &rule_idx in &meta.rule_indices {
                if rule_exclude_ids[rule_idx].last().copied() != Some(idx) {
                    rule_exclude_ids[rule_idx].push(idx);
                }
            }
            excl_metas.push(ExclusionMeta {
                is_global: meta.is_global,
                has_rule_refs: !meta.rule_indices.is_empty(),
            });
            excl_patvals.push((pat, idx));
        }

        let rule_contexts: Vec<CompiledContext> = rules
            .iter()
            .map(|loaded| CompiledContext {
                preceded_by: loaded
                    .rule
                    .preceded_by
                    .iter()
                    .map(|s| compose_kana_str(s).into_owned())
                    .collect(),
                not_preceded_by: loaded
                    .rule
                    .not_preceded_by
                    .iter()
                    .map(|s| compose_kana_str(s).into_owned())
                    .collect(),
                followed_by: loaded
                    .rule
                    .followed_by
                    .iter()
                    .map(|s| compose_kana_str(s).into_owned())
                    .collect(),
                not_followed_by: loaded
                    .rule
                    .not_followed_by
                    .iter()
                    .map(|s| compose_kana_str(s).into_owned())
                    .collect(),
            })
            .collect();

        let exclusion_ac = if excl_patvals.is_empty() {
            None
        } else {
            Some(
                CharwiseDoubleArrayAhoCorasick::with_values(excl_patvals)
                    .map_err(|e| HonjiError::InvalidDictionary(e.to_string()))?,
            )
        };

        Ok(Self {
            config,
            limits,
            dictionary_version: bundle.dictionary_version,
            rules,
            rule_contexts,
            rule_exclude_ids,
            expanded_entries,
            rule_ac,
            excl_metas,
            exclusion_ac,
        })
    }

    /// Checks `text` under `options` and returns sorted, non-overlapping diagnostics.
    pub fn check(&self, text: &str, options: &CheckOptions) -> Result<Vec<Diagnostic>, HonjiError> {
        if text.len() > self.limits.max_input_bytes {
            return Err(HonjiError::LimitExceeded {
                kind: "max_input_bytes",
                limit: self.limits.max_input_bytes,
            });
        }
        if text.is_empty() || self.rule_ac.is_none() {
            return Ok(Vec::new());
        }

        let editable_spans = extract_editable_spans_lazy(text, &self.config, options);
        let Some(rule_ac) = &self.rule_ac else {
            return Ok(Vec::new());
        };

        let mut candidate_count = 0usize;
        let mut valid_candidates: Vec<Candidate> = Vec::new();

        for espan in &editable_spans {
            let raw_slice = &text[espan.span.start..espan.span.end];
            let view = MatchingView::new(raw_slice);
            let view_str = view.as_str();

            // Step 4: Enumerate and merge exclusions within this editable span without
            // duplicating matched spans across rules that share an exclude pattern.
            let mut global_excls: Vec<ByteSpan> = Vec::new();
            let mut excl_matches: HashMap<usize, Vec<ByteSpan>> = HashMap::new();

            if let Some(excl_ac) = &self.exclusion_ac {
                for m in excl_ac.find_overlapping_iter(view_str) {
                    candidate_count += 1;
                    if candidate_count > self.limits.max_candidates {
                        return Err(HonjiError::LimitExceeded {
                            kind: "max_candidates",
                            limit: self.limits.max_candidates,
                        });
                    }
                    let span = ByteSpan::new(m.start(), m.end());
                    let excl_id = m.value();
                    let meta = self.excl_metas[excl_id];
                    if meta.is_global {
                        global_excls.push(span);
                    }
                    if meta.has_rule_refs {
                        excl_matches.entry(excl_id).or_default().push(span);
                    }
                }
            }
            sort_and_merge_spans(&mut global_excls);
            for list in excl_matches.values_mut() {
                sort_and_merge_spans(list);
            }

            // Step 5: Enumerate rule candidates and pre-filter before overlap resolution.
            for m in rule_ac.find_overlapping_iter(view_str) {
                candidate_count += 1;
                if candidate_count > self.limits.max_candidates {
                    return Err(HonjiError::LimitExceeded {
                        kind: "max_candidates",
                        limit: self.limits.max_candidates,
                    });
                }

                let entry_idx = m.value();
                let entry = &self.expanded_entries[entry_idx];
                let loaded = &self.rules[entry.rule_idx];

                if espan.disabled.is_disabled(&loaded.rule.id) {
                    continue;
                }

                let vs = m.start();
                let ve = m.end();
                if spans_overlap(&global_excls, vs, ve) {
                    continue;
                }
                if !excl_matches.is_empty()
                    && self.rule_exclude_ids[entry.rule_idx].iter().any(|excl_id| {
                        excl_matches
                            .get(excl_id)
                            .is_some_and(|list| spans_overlap(list, vs, ve))
                    })
                {
                    continue;
                }

                let (orig_rel_s, orig_rel_e) = view.map_range(vs, ve);
                let orig_s = espan.span.start + orig_rel_s;
                let orig_e = espan.span.start + orig_rel_e;

                // Right-boundary guard against IVS or combining dakuten/handakuten.
                if starts_with_combining_or_ivs(&view_str[ve..])
                    || starts_with_combining_or_ivs(&text[orig_e..])
                {
                    continue;
                }

                // Deterministic context checks strictly bounded to this EditableSpan.
                if !matches_context(&self.rule_contexts[entry.rule_idx], &view_str[..vs], &view_str[ve..]) {
                    continue;
                }

                let allow_autofix =
                    espan.allow_autofix && (!loaded.is_extra || self.config.trust_extra_dictionaries);

                valid_candidates.push(Candidate {
                    orig_span: ByteSpan::new(orig_s, orig_e),
                    rule_idx: entry.rule_idx,
                    entry_idx,
                    allow_autofix,
                });
            }
        }

        // Step 6: Greedy Leftmost-Longest on valid candidates.
        valid_candidates.sort_by(|a, b| {
            (
                a.orig_span.start,
                Reverse(a.orig_span.len()),
                &self.rules[a.rule_idx].rule.id,
            )
                .cmp(&(
                    b.orig_span.start,
                    Reverse(b.orig_span.len()),
                    &self.rules[b.rule_idx].rule.id,
                ))
        });

        let mut diagnostics = Vec::new();
        let mut total_diag_bytes = 0usize;
        let mut last_end = 0usize;
        for cand in valid_candidates {
            if cand.orig_span.start < last_end {
                continue;
            }
            if diagnostics.len() >= self.limits.max_diagnostics {
                return Err(HonjiError::LimitExceeded {
                    kind: "max_diagnostics",
                    limit: self.limits.max_diagnostics,
                });
            }
            let loaded = &self.rules[cand.rule_idx];
            let entry = &self.expanded_entries[cand.entry_idx];
            let diag_bytes = diagnostic_byte_size(
                &loaded.rule.id,
                &entry.pattern,
                &entry.suggestions,
                &loaded.rule.note,
            );
            total_diag_bytes = total_diag_bytes.saturating_add(diag_bytes);
            if total_diag_bytes > MAX_DIAGNOSTIC_OUTPUT_BYTES {
                return Err(HonjiError::LimitExceeded {
                    kind: "max_diagnostic_bytes",
                    limit: MAX_DIAGNOSTIC_OUTPUT_BYTES,
                });
            }
            last_end = cand.orig_span.end;
            diagnostics.push(Diagnostic {
                rule_id: loaded.rule.id.clone(),
                tier: loaded.tier,
                origin: loaded.rule.origin,
                severity: self.config.severity.for_tier(loaded.tier),
                fix: loaded.rule.fix,
                allow_autofix: cand.allow_autofix,
                pattern: entry.pattern.clone(),
                suggestions: entry.suggestions.clone(),
                note: (!loaded.rule.note.is_empty()).then(|| loaded.rule.note.clone()),
                span: cand.orig_span,
            });
        }

        Ok(diagnostics)
    }

    /// Computes non-overlapping, ascending text edits from `diagnostics` under `mode`.
    #[must_use]
    pub fn compute_edits(
        &self,
        text: &str,
        diagnostics: &[Diagnostic],
        mode: FixMode,
    ) -> Vec<TextEdit> {
        fixer::compute_edits(text, diagnostics, mode)
    }

    /// Applies `edits` to `text` in a single `O(N + M + D)` forward-copy pass.
    pub fn apply_edits(text: &str, edits: &[TextEdit]) -> Result<String, HonjiError> {
        fixer::apply_edits(text, edits)
    }

    /// Computes verified, idempotent non-overlapping text edits for `text` under `options` and `mode`.
    ///
    /// Runs the same single-pass apply and re-check verification as [`Self::fix`], returning
    /// `Err(HonjiError::NonIdempotentFix { .. })` if any editable span remains under `mode`.
    pub fn verified_edits(
        &self,
        text: &str,
        options: &CheckOptions,
        mode: FixMode,
    ) -> Result<Vec<TextEdit>, HonjiError> {
        fixer::verified_edits_with_engine(self, text, options, mode)
    }

    /// Runs an idempotent automatic fix pass over `text`.
    pub fn fix(
        &self,
        text: &str,
        options: &CheckOptions,
        mode: FixMode,
    ) -> Result<FixResult, HonjiError> {
        fixer::fix_with_engine(self, text, options, mode)
    }

    /// Returns metadata summaries for all active rules (unexpanded stems for verbs).
    #[must_use]
    pub fn rules(&self) -> Vec<RuleInfo> {
        self.rules
            .iter()
            .map(|loaded| RuleInfo {
                id: loaded.rule.id.clone(),
                tier: loaded.tier,
                origin: loaded.rule.origin,
                fix: loaded.rule.fix,
                pos: loaded.rule.pos,
                pattern: loaded.rule.pattern.clone(),
                suggestions: loaded.rule.suggestions.clone(),
                note: (!loaded.rule.note.is_empty()).then(|| loaded.rule.note.clone()),
                note_status: loaded.rule.note_status,
                sources: loaded.rule.sources.clone(),
            })
            .collect()
    }

    /// Returns the dictionary bundle version string.
    #[must_use]
    pub fn dictionary_version(&self) -> &str {
        &self.dictionary_version
    }

    /// Returns the resolved engine configuration.
    #[must_use]
    pub const fn config(&self) -> &Config {
        &self.config
    }

    /// Returns the configured resource ceilings for this engine.
    #[must_use]
    pub const fn limits(&self) -> ResourceLimits {
        self.limits
    }
}

/// Composes NFD kana + combining dakuten/handakuten (`U+3099`/`U+309A`) into NFC kana.
#[must_use]
pub(crate) fn compose_kana_str(slice: &str) -> Cow<'_, str> {
    if !slice.contains('\u{3099}') && !slice.contains('\u{309A}') {
        return Cow::Borrowed(slice);
    }

    let mut view = String::with_capacity(slice.len());
    let mut iter = slice.char_indices().peekable();
    while let Some((_, ch)) = iter.next() {
        let out_ch = if let Some(&(_, next_ch)) = iter.peek()
            && let Some(composed) = compose_kana_pair(ch, next_ch)
        {
            iter.next();
            composed
        } else {
            ch
        };
        view.push(out_ch);
    }
    Cow::Owned(view)
}

fn diagnostic_byte_size(
    rule_id: &str,
    pattern: &str,
    suggestions: &[Suggestion],
    note: &str,
) -> usize {
    let sugg_bytes: usize = suggestions
        .iter()
        .map(|s| {
            s.text.len()
                + s.reading.as_ref().map_or(0, String::len)
                + s.readings
                    .as_ref()
                    .map_or(0, |v| v.iter().map(String::len).sum())
                + s.gloss.as_ref().map_or(0, String::len)
        })
        .sum();
    rule_id.len() + pattern.len() + note.len() + sugg_bytes
}

enum MatchingView<'a> {
    Borrowed(&'a str),
    Composed { view: String, byte_map: Vec<usize> },
}

impl<'a> MatchingView<'a> {
    fn new(slice: &'a str) -> Self {
        if !slice.contains('\u{3099}') && !slice.contains('\u{309A}') {
            return Self::Borrowed(slice);
        }

        let mut view = String::with_capacity(slice.len());
        let mut byte_map = Vec::with_capacity(slice.len() + 1);
        let mut iter = slice.char_indices().peekable();

        while let Some((orig_start, ch)) = iter.next() {
            let mut orig_end = orig_start + ch.len_utf8();
            let out_ch = if let Some(&(_, next_ch)) = iter.peek()
                && let Some(composed) = compose_kana_pair(ch, next_ch)
            {
                let (_, mark) = iter.next().unwrap();
                orig_end += mark.len_utf8();
                composed
            } else {
                ch
            };

            let v_start = view.len();
            view.push(out_ch);
            byte_map.resize(view.len(), 0);
            byte_map[v_start] = orig_start;
            let _ = orig_end;
        }
        byte_map.push(slice.len());

        Self::Composed { view, byte_map }
    }

    fn as_str(&self) -> &str {
        match self {
            Self::Borrowed(s) => s,
            Self::Composed { view, .. } => view,
        }
    }

    fn map_range(&self, start: usize, end: usize) -> (usize, usize) {
        match self {
            Self::Borrowed(_) => (start, end),
            Self::Composed { byte_map, .. } => (byte_map[start], byte_map[end]),
        }
    }
}

const fn compose_kana_pair(base: char, mark: char) -> Option<char> {
    match mark {
        '\u{3099}' => match base {
            'か' => Some('が'),
            'き' => Some('ぎ'),
            'く' => Some('ぐ'),
            'け' => Some('げ'),
            'こ' => Some('ご'),
            'さ' => Some('ざ'),
            'し' => Some('じ'),
            'す' => Some('ず'),
            'せ' => Some('ぜ'),
            'そ' => Some('ぞ'),
            'た' => Some('だ'),
            'ち' => Some('ぢ'),
            'つ' => Some('づ'),
            'て' => Some('で'),
            'と' => Some('ど'),
            'は' => Some('ば'),
            'ひ' => Some('び'),
            'ふ' => Some('ぶ'),
            'へ' => Some('べ'),
            'ほ' => Some('ぼ'),
            'う' => Some('ゔ'),
            'ゝ' => Some('ゞ'),
            'カ' => Some('ガ'),
            'キ' => Some('ギ'),
            'ク' => Some('グ'),
            'ケ' => Some('ゲ'),
            'コ' => Some('ゴ'),
            'サ' => Some('ザ'),
            'シ' => Some('ジ'),
            'ス' => Some('ズ'),
            'セ' => Some('ゼ'),
            'ソ' => Some('ゾ'),
            'タ' => Some('ダ'),
            'チ' => Some('ヂ'),
            'ツ' => Some('ヅ'),
            'テ' => Some('デ'),
            'ト' => Some('ド'),
            'ハ' => Some('バ'),
            'ヒ' => Some('ビ'),
            'フ' => Some('ブ'),
            'ヘ' => Some('ベ'),
            'ホ' => Some('ボ'),
            'ウ' => Some('ヴ'),
            'ワ' => Some('ヷ'),
            'ヰ' => Some('ヸ'),
            'ヱ' => Some('ヹ'),
            'ヲ' => Some('ヺ'),
            'ヽ' => Some('ヾ'),
            _ => None,
        },
        '\u{309A}' => match base {
            'は' => Some('ぱ'),
            'ひ' => Some('ぴ'),
            'ふ' => Some('ぷ'),
            'へ' => Some('ぺ'),
            'ほ' => Some('ぽ'),
            'ハ' => Some('パ'),
            'ヒ' => Some('ピ'),
            'フ' => Some('プ'),
            'ヘ' => Some('ペ'),
            'ホ' => Some('ポ'),
            _ => None,
        },
        _ => None,
    }
}

fn sort_and_merge_spans(spans: &mut Vec<ByteSpan>) {
    if spans.is_empty() {
        return;
    }
    spans.sort_by_key(|s| (s.start, s.end));
    let mut write = 0usize;
    for i in 1..spans.len() {
        if spans[i].start <= spans[write].end {
            spans[write].end = spans[write].end.max(spans[i].end);
        } else {
            write += 1;
            spans[write] = spans[i];
        }
    }
    spans.truncate(write + 1);
}

fn spans_overlap(sorted_disjoint: &[ByteSpan], start: usize, end: usize) -> bool {
    if sorted_disjoint.is_empty() {
        return false;
    }
    let idx = sorted_disjoint.partition_point(|s| s.end <= start);
    idx < sorted_disjoint.len() && sorted_disjoint[idx].start < end
}

fn starts_with_combining_or_ivs(s: &str) -> bool {
    s.chars().next().is_some_and(|ch| {
        matches!(
            ch,
            '\u{3099}' | '\u{309A}' | '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}'
        )
    })
}

fn matches_context(ctx: &CompiledContext, before: &str, after: &str) -> bool {
    if !ctx.preceded_by.is_empty()
        && !ctx
            .preceded_by
            .iter()
            .any(|cond| matches_before(cond, before))
    {
        return false;
    }
    if ctx
        .not_preceded_by
        .iter()
        .any(|cond| matches_before(cond, before))
    {
        return false;
    }
    if !ctx.followed_by.is_empty()
        && !ctx
            .followed_by
            .iter()
            .any(|cond| matches_after(cond, after))
    {
        return false;
    }
    if ctx
        .not_followed_by
        .iter()
        .any(|cond| matches_after(cond, after))
    {
        return false;
    }
    true
}

fn matches_before(cond: &str, before: &str) -> bool {
    match cond {
        "@bos" => before.is_empty(),
        "@eos" => false,
        "@kanji" => before.chars().next_back().is_some_and(is_kanji),
        "@hiragana" => before.chars().next_back().is_some_and(is_hiragana),
        "@katakana" => before.chars().next_back().is_some_and(is_katakana),
        "@ascii" => before
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric()),
        "@punct" => before.chars().next_back().is_some_and(is_punct),
        "@space" => before.chars().next_back().is_some_and(is_space),
        lit => before.ends_with(lit),
    }
}

fn matches_after(cond: &str, after: &str) -> bool {
    match cond {
        "@eos" => after.is_empty(),
        "@bos" => false,
        "@kanji" => after.chars().next().is_some_and(is_kanji),
        "@hiragana" => after.chars().next().is_some_and(is_hiragana),
        "@katakana" => after.chars().next().is_some_and(is_katakana),
        "@ascii" => after
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric()),
        "@punct" => after.chars().next().is_some_and(is_punct),
        "@space" => after.chars().next().is_some_and(is_space),
        lit => after.starts_with(lit),
    }
}

const fn is_punct(ch: char) -> bool {
    ch.is_ascii_punctuation()
        || matches!(
            ch,
            '、' | '。'
                | '・'
                | '！'
                | '？'
                | '「'
                | '」'
                | '『'
                | '』'
                | '（'
                | '）'
                | '［'
                | '］'
                | '【'
                | '】'
                | '—'
                | '…'
                | '，'
                | '．'
                | '：'
                | '；'
        )
}

const fn is_space(ch: char) -> bool {
    matches!(ch, ' ' | '\u{3000}' | '\t' | '\n' | '\r')
}
