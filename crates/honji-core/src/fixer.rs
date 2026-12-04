use crate::engine::{CompiledEngine, compose_kana_str};
use crate::error::HonjiError;
use crate::model::{ByteSpan, CheckOptions, Diagnostic, FixMode, FixResult, FixSafety, TextEdit};

/// Computes non-overlapping, ascending `TextEdit`s from `diagnostics` under `mode`.
///
/// Only diagnostics with `allow_autofix == true`, a single suggestion, matching
/// `FixSafety` eligibility (`Safe` for `SafeOnly`; `Safe | Unsafe` for `IncludeUnsafe`),
/// valid UTF-8 boundaries, and matching underlying text (allowing NFD/NFC kana equivalence)
/// are converted into edits.
#[must_use]
pub fn compute_edits(text: &str, diagnostics: &[Diagnostic], mode: FixMode) -> Vec<TextEdit> {
    let mut eligible: Vec<&Diagnostic> = diagnostics
        .iter()
        .filter(|d| {
            d.allow_autofix
                && d.suggestions.len() == 1
                && match mode {
                    FixMode::SafeOnly => d.fix == FixSafety::Safe,
                    FixMode::IncludeUnsafe => {
                        matches!(d.fix, FixSafety::Safe | FixSafety::Unsafe)
                    }
                }
                && d.span.start < d.span.end
                && d.span.end <= text.len()
                && text.is_char_boundary(d.span.start)
                && text.is_char_boundary(d.span.end)
                && span_matches_pattern(&text[d.span.start..d.span.end], &d.pattern)
        })
        .collect();

    eligible.sort_by_key(|d| (d.span.start, d.span.end));

    let mut edits = Vec::with_capacity(eligible.len());
    let mut last_end = 0usize;
    for d in eligible {
        if d.span.start < last_end {
            continue;
        }
        last_end = d.span.end;
        edits.push(TextEdit {
            span: d.span,
            replacement: d.suggestions[0].text.clone(),
            rule_id: d.rule_id.clone(),
        });
    }
    edits
}

fn span_matches_pattern(slice: &str, pattern: &str) -> bool {
    slice == pattern || compose_kana_str(slice).as_ref() == compose_kana_str(pattern).as_ref()
}

/// Applies `edits` to `text` in a single `O(N + M + D)` forward-copy pass.
///
/// Rejects out-of-bounds, unsorted, overlapping, or non-char-boundary edits with
/// `HonjiError::InvalidEditRange`. Bytes outside edited spans are never altered.
pub fn apply_edits(text: &str, edits: &[TextEdit]) -> Result<String, HonjiError> {
    let mut prev_end = 0usize;
    let mut output_len = text.len();

    for edit in edits {
        let start = edit.span.start;
        let end = edit.span.end;
        if start < prev_end
            || start > end
            || end > text.len()
            || !text.is_char_boundary(start)
            || !text.is_char_boundary(end)
        {
            return Err(HonjiError::InvalidEditRange { start, end });
        }
        let removed = end - start;
        output_len = output_len
            .checked_sub(removed)
            .and_then(|n| n.checked_add(edit.replacement.len()))
            .ok_or(HonjiError::InvalidEditRange { start, end })?;
        prev_end = end;
    }

    let mut out = String::with_capacity(output_len);
    let mut cursor = 0usize;
    for edit in edits {
        out.push_str(&text[cursor..edit.span.start]);
        out.push_str(&edit.replacement);
        cursor = edit.span.end;
    }
    out.push_str(&text[cursor..]);
    Ok(out)
}

/// Runs a single fix pass and verifies idempotency by re-checking the output
/// in memory under the same `options` (with shifted `exclude_ranges`) and `mode`.
pub(crate) fn fix_with_engine(
    engine: &CompiledEngine,
    text: &str,
    options: &CheckOptions,
    mode: FixMode,
) -> Result<FixResult, HonjiError> {
    let pass = run_verified_fix_pass(engine, text, options, mode)?;
    Ok(FixResult {
        text: pass.text,
        edits_applied: pass.edits.len(),
        remaining_diagnostics: pass.remaining_diagnostics,
        exclude_ranges: pass.exclude_ranges,
    })
}

/// Computes edits and runs the same single-pass apply + re-check idempotency
/// verification as [`fix_with_engine`].
pub(crate) fn verified_edits_with_engine(
    engine: &CompiledEngine,
    text: &str,
    options: &CheckOptions,
    mode: FixMode,
) -> Result<Vec<TextEdit>, HonjiError> {
    Ok(run_verified_fix_pass(engine, text, options, mode)?.edits)
}

struct VerifiedFixPass {
    edits: Vec<TextEdit>,
    text: String,
    remaining_diagnostics: Vec<Diagnostic>,
    exclude_ranges: Vec<ByteSpan>,
}

fn run_verified_fix_pass(
    engine: &CompiledEngine,
    text: &str,
    options: &CheckOptions,
    mode: FixMode,
) -> Result<VerifiedFixPass, HonjiError> {
    let diagnostics = engine.check(text, options)?;
    let edits = compute_edits(text, &diagnostics, mode);
    if edits.is_empty() {
        let normalized_excludes = normalize_exclude_ranges(text, &options.exclude_ranges);
        return Ok(VerifiedFixPass {
            edits,
            text: text.to_owned(),
            remaining_diagnostics: diagnostics,
            exclude_ranges: normalized_excludes,
        });
    }

    let fixed = apply_edits(text, &edits)?;

    let mut recheck_options = options.clone();
    if !options.exclude_ranges.is_empty() {
        recheck_options.exclude_ranges =
            shift_exclude_ranges(text, &options.exclude_ranges, &edits);
    }

    let remaining_diagnostics = engine.check(&fixed, &recheck_options)?;
    let remaining_edits = compute_edits(&fixed, &remaining_diagnostics, mode);
    if let Some(first) = remaining_edits.first() {
        return Err(HonjiError::NonIdempotentFix {
            details: format!(
                "rule `{}` would still trigger at [{}..{}) after applying {} edit(s)",
                first.rule_id,
                first.span.start,
                first.span.end,
                edits.len()
            ),
        });
    }

    Ok(VerifiedFixPass {
        edits,
        text: fixed,
        remaining_diagnostics,
        exclude_ranges: recheck_options.exclude_ranges,
    })
}

fn normalize_exclude_ranges(text: &str, ranges: &[ByteSpan]) -> Vec<ByteSpan> {
    ranges
        .iter()
        .filter_map(|r| normalize_single_range(text, *r))
        .collect()
}

fn normalize_single_range(text: &str, range: ByteSpan) -> Option<ByteSpan> {
    let mut start = range.start.min(text.len());
    let mut end = range.end.min(text.len());
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    (start < end).then_some(ByteSpan::new(start, end))
}

fn shift_exclude_ranges(text: &str, ranges: &[ByteSpan], edits: &[TextEdit]) -> Vec<ByteSpan> {
    if ranges.is_empty() {
        return Vec::new();
    }
    if edits.is_empty() {
        return normalize_exclude_ranges(text, ranges);
    }

    let mut prefix_deltas = Vec::with_capacity(edits.len() + 1);
    prefix_deltas.push(0i128);
    let mut running = 0i128;
    for edit in edits {
        running += edit.replacement.len() as i128 - (edit.span.end - edit.span.start) as i128;
        prefix_deltas.push(running);
    }

    ranges
        .iter()
        .filter_map(|&r| {
            let norm = normalize_single_range(text, r)?;
            let k_start = edits.partition_point(|e| e.span.end <= norm.start);
            let k_end = edits.partition_point(|e| e.span.end <= norm.end);
            let new_start = (norm.start as i128 + prefix_deltas[k_start]).max(0) as usize;
            let new_end =
                (norm.end as i128 + prefix_deltas[k_end]).max(new_start as i128) as usize;
            (new_start < new_end).then_some(ByteSpan::new(new_start, new_end))
        })
        .collect()
}
