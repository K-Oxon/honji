use crate::engine::CompiledEngine;
use crate::error::HonjiError;
use crate::model::{ByteSpan, CheckOptions, Diagnostic, FixMode, FixResult, FixSafety, TextEdit};

/// Computes non-overlapping, ascending `TextEdit`s from `diagnostics` under `mode`.
///
/// Only diagnostics with `allow_autofix == true`, a single suggestion, and matching
/// `FixSafety` eligibility (`Safe` for `SafeOnly`; `Safe | Unsafe` for `IncludeUnsafe`)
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
/// in memory under the same `options` and `mode`.
pub(crate) fn fix_with_engine(
    engine: &CompiledEngine,
    text: &str,
    options: &CheckOptions,
    mode: FixMode,
) -> Result<FixResult, HonjiError> {
    let diagnostics = engine.check(text, options)?;
    let edits = compute_edits(text, &diagnostics, mode);
    if edits.is_empty() {
        return Ok(FixResult {
            text: text.to_owned(),
            edits_applied: 0,
            remaining_diagnostics: diagnostics,
        });
    }

    let fixed = apply_edits(text, &edits)?;

    let mut recheck_options = options.clone();
    if !options.exclude_ranges.is_empty() {
        recheck_options.exclude_ranges = shift_exclude_ranges(&options.exclude_ranges, &edits);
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

    Ok(FixResult {
        text: fixed,
        edits_applied: edits.len(),
        remaining_diagnostics,
    })
}

fn shift_exclude_ranges(ranges: &[ByteSpan], edits: &[TextEdit]) -> Vec<ByteSpan> {
    ranges
        .iter()
        .map(|r| {
            let mut delta_start = 0isize;
            let mut delta_end = 0isize;
            for edit in edits {
                let d = edit.replacement.len() as isize - (edit.span.end - edit.span.start) as isize;
                if edit.span.end <= r.start {
                    delta_start += d;
                    delta_end += d;
                } else if edit.span.end <= r.end {
                    delta_end += d;
                }
            }
            let start = (r.start as isize + delta_start).max(0) as usize;
            let end = (r.end as isize + delta_end).max(start as isize) as usize;
            ByteSpan::new(start, end)
        })
        .collect()
}
