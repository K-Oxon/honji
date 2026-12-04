//! WebAssembly bindings for `honji-core`.

use std::sync::OnceLock;

use honji_core::{
    ByteSpan, CheckOptions, CompiledEngine, Diagnostic, FixMode, FixSafety, FormatMode, HonjiError,
    LineIndex, MarkdownFlavor, NoteStatus, Origin, PosTag, ResourceLimits, Suggestion, Tier,
};
use js_sys::JsString;
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

/// Input options passed from JavaScript to `check`, `fixes`, and `fix`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WasmCheckOptions {
    #[serde(default)]
    format: FormatMode,
    #[serde(default)]
    flavor: Option<MarkdownFlavor>,
    #[serde(default)]
    exclude_ranges: Vec<WasmUtf16Range>,
    #[serde(default)]
    allow_heading_autofix: Option<bool>,
}

/// Half-open 0-indexed UTF-16 code unit range `[startOffset, endOffset)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WasmUtf16Range {
    start_offset: usize,
    end_offset: usize,
}

/// Diagnostic object serialized to JavaScript with 0-indexed UTF-16 coordinates.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WasmDiagnostic {
    rule_id: String,
    tier: Tier,
    origin: Origin,
    fix: FixSafety,
    pattern: String,
    suggestions: Vec<Suggestion>,
    note: Option<String>,
    start_offset: usize,
    end_offset: usize,
    start_line: usize,
    start_column: usize,
    end_line: usize,
    end_column: usize,
}

/// Single non-overlapping text replacement edit in 0-indexed UTF-16 offsets.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WasmTextEdit {
    start_offset: usize,
    end_offset: usize,
    replacement: String,
    rule_id: String,
}

/// Outcome returned by `HonjiLinter.fix`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WasmFixResult {
    text: String,
    edits_applied: usize,
    remaining_diagnostics: Vec<WasmDiagnostic>,
    exclude_ranges: Vec<WasmUtf16Range>,
}

/// Rule metadata returned by `HonjiLinter.rules`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WasmRuleInfo {
    id: String,
    tier: Tier,
    origin: Origin,
    fix: FixSafety,
    pos: PosTag,
    pattern: String,
    suggestions: Vec<Suggestion>,
    note: Option<String>,
    note_status: NoteStatus,
    sources: Vec<String>,
}

/// Version metadata returned by `HonjiLinter.version`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WasmVersion {
    tool_version: String,
    dictionary_version: String,
}

/// Stateful Japanese orthography linter compiled from built-in and optional extra JSON dictionaries.
#[wasm_bindgen]
pub struct HonjiLinter {
    engine: CompiledEngine,
}

#[wasm_bindgen]
impl HonjiLinter {
    /// Builds a linter instance from optional JSON configuration and extra JSON dictionaries.
    #[wasm_bindgen(constructor)]
    pub fn new(
        config_json: Option<String>,
        extra_dicts_json: JsValue,
    ) -> Result<HonjiLinter, JsValue> {
        let extra_dicts = parse_extra_dicts(extra_dicts_json)?;
        let engine = CompiledEngine::from_builtin_json_dicts(
            config_json.as_deref(),
            &extra_dicts,
            ResourceLimits::default(),
        )
        .map_err(honji_err_to_js)?;

        Ok(Self { engine })
    }

    /// Runs orthography diagnostics on `text` and returns `HonjiDiagnostic[]`.
    pub fn check(&self, text: &JsValue, options_val: JsValue) -> Result<JsValue, JsValue> {
        let text = decode_js_utf16_input(text, self.engine.limits().max_input_bytes)?;
        let wasm_opts = parse_wasm_check_options(options_val)?;
        let line_index = (!wasm_opts.exclude_ranges.is_empty()).then(|| LineIndex::new(&text));
        let options = resolve_check_options(
            wasm_opts,
            line_index.as_ref(),
            self.engine.config().flavor,
        )?;
        let diagnostics = self
            .engine
            .check(&text, &options)
            .map_err(honji_err_to_js)?;
        if diagnostics.is_empty() {
            return to_js_value(&Vec::<WasmDiagnostic>::new());
        }
        let line_index = line_index.unwrap_or_else(|| LineIndex::new(&text));
        let wasm_diagnostics = to_wasm_diagnostics(diagnostics, &line_index);
        to_js_value(&wasm_diagnostics)
    }

    /// Computes verified, idempotent non-overlapping UTF-16 text edits without mutating the input string.
    pub fn fixes(
        &self,
        text: &JsValue,
        options_val: JsValue,
        unsafe_fixes: Option<bool>,
    ) -> Result<JsValue, JsValue> {
        let text = decode_js_utf16_input(text, self.engine.limits().max_input_bytes)?;
        let wasm_opts = parse_wasm_check_options(options_val)?;
        let line_index = (!wasm_opts.exclude_ranges.is_empty()).then(|| LineIndex::new(&text));
        let options = resolve_check_options(
            wasm_opts,
            line_index.as_ref(),
            self.engine.config().flavor,
        )?;
        let mode = resolve_fix_mode(unsafe_fixes);
        let edits = self
            .engine
            .verified_edits(&text, &options, mode)
            .map_err(honji_err_to_js)?;
        if edits.is_empty() {
            return to_js_value(&Vec::<WasmTextEdit>::new());
        }
        let line_index = line_index.unwrap_or_else(|| LineIndex::new(&text));
        let wasm_edits: Vec<WasmTextEdit> = edits
            .into_iter()
            .map(|edit| {
                let range = line_index.utf16_range(edit.span);
                WasmTextEdit {
                    start_offset: range.start_offset,
                    end_offset: range.end_offset,
                    replacement: edit.replacement,
                    rule_id: edit.rule_id,
                }
            })
            .collect();
        to_js_value(&wasm_edits)
    }

    /// Applies an idempotent fix pass and returns `{ text, editsApplied, remainingDiagnostics, excludeRanges }`.
    pub fn fix(
        &self,
        text: &JsValue,
        options_val: JsValue,
        unsafe_fixes: Option<bool>,
    ) -> Result<JsValue, JsValue> {
        let text = decode_js_utf16_input(text, self.engine.limits().max_input_bytes)?;
        let wasm_opts = parse_wasm_check_options(options_val)?;
        let line_index = (!wasm_opts.exclude_ranges.is_empty()).then(|| LineIndex::new(&text));
        let options = resolve_check_options(
            wasm_opts,
            line_index.as_ref(),
            self.engine.config().flavor,
        )?;
        let mode = resolve_fix_mode(unsafe_fixes);
        let result = self
            .engine
            .fix(&text, &options, mode)
            .map_err(honji_err_to_js)?;

        let (remaining_diagnostics, exclude_ranges) =
            if result.remaining_diagnostics.is_empty() && result.exclude_ranges.is_empty() {
                (Vec::new(), Vec::new())
            } else {
                let fixed_index = LineIndex::new(&result.text);
                let diags = to_wasm_diagnostics(result.remaining_diagnostics, &fixed_index);
                let excludes = result
                    .exclude_ranges
                    .into_iter()
                    .map(|span| {
                        let range = fixed_index.utf16_range(span);
                        WasmUtf16Range {
                            start_offset: range.start_offset,
                            end_offset: range.end_offset,
                        }
                    })
                    .collect();
                (diags, excludes)
            };
        let wasm_result = WasmFixResult {
            text: result.text,
            edits_applied: result.edits_applied,
            remaining_diagnostics,
            exclude_ranges,
        };
        to_js_value(&wasm_result)
    }

    /// Lists all compiled rules enabled in this linter instance.
    pub fn rules(&self) -> Result<JsValue, JsValue> {
        let wasm_rules: Vec<WasmRuleInfo> = self
            .engine
            .rules()
            .into_iter()
            .map(|rule| WasmRuleInfo {
                id: rule.id,
                tier: rule.tier,
                origin: rule.origin,
                fix: rule.fix,
                pos: rule.pos,
                pattern: rule.pattern,
                suggestions: rule.suggestions,
                note: rule.note,
                note_status: rule.note_status,
                sources: rule.sources,
            })
            .collect();
        to_js_value(&wasm_rules)
    }

    /// Returns `{ toolVersion, dictionaryVersion }` for the embedded engine and dictionary bundle.
    pub fn version() -> Result<JsValue, JsValue> {
        static DICT_VERSION: OnceLock<String> = OnceLock::new();
        let dictionary_version = if let Some(cached) = DICT_VERSION.get() {
            cached.clone()
        } else {
            let engine = CompiledEngine::from_builtin_json_dicts(
                None,
                &[],
                ResourceLimits::default(),
            )
            .map_err(honji_err_to_js)?;
            let version = engine.dictionary_version().to_owned();
            let _ = DICT_VERSION.set(version.clone());
            version
        };

        to_js_value(&WasmVersion {
            tool_version: honji_core::TOOL_VERSION.to_owned(),
            dictionary_version,
        })
    }
}

fn parse_extra_dicts(extra_dicts_json: JsValue) -> Result<Vec<String>, JsValue> {
    if extra_dicts_json.is_undefined() || extra_dicts_json.is_null() {
        return Ok(Vec::new());
    }
    let parsed: Option<Vec<String>> = serde_wasm_bindgen::from_value(extra_dicts_json)
        .map_err(|err| JsError::new(&format!("invalid extraDictsJson: {err}")))?;
    Ok(parsed.unwrap_or_default())
}

fn decode_js_utf16_input(text: &JsValue, max_input_bytes: usize) -> Result<String, JsValue> {
    if !text.is_string() {
        return Err(JsError::new("expected string input").into());
    }
    let js_str: &JsString = text.unchecked_ref();
    let utf16_len = js_str.length() as usize;
    if utf16_len > max_input_bytes {
        return Err(honji_err_to_js(HonjiError::LimitExceeded {
            kind: "max_input_bytes",
            limit: max_input_bytes,
        }));
    }

    let decoded = text
        .as_string()
        .ok_or_else(|| JsError::new("expected string input"))?;

    check_decoded_surrogates(&decoded, |idx| js_str.char_code_at(idx as u32) as u16)
        .map_err(honji_err_to_js)?;

    if decoded.len() > max_input_bytes {
        return Err(honji_err_to_js(HonjiError::LimitExceeded {
            kind: "max_input_bytes",
            limit: max_input_bytes,
        }));
    }
    Ok(decoded)
}

fn check_decoded_surrogates<F>(decoded: &str, mut code_unit_at: F) -> Result<(), HonjiError>
where
    F: FnMut(usize) -> u16,
{
    if !decoded.contains('\u{FFFD}') {
        return Ok(());
    }
    let mut u16_idx = 0usize;
    for ch in decoded.chars() {
        if ch == '\u{FFFD}' && code_unit_at(u16_idx) != 0xFFFD {
            return Err(HonjiError::InvalidUtf16 { index: u16_idx });
        }
        u16_idx += ch.len_utf16();
    }
    Ok(())
}

fn parse_wasm_check_options(options_val: JsValue) -> Result<WasmCheckOptions, JsValue> {
    if options_val.is_undefined() || options_val.is_null() {
        Ok(WasmCheckOptions::default())
    } else {
        serde_wasm_bindgen::from_value(options_val)
            .map_err(|err| JsError::new(&format!("invalid check options: {err}")).into())
    }
}

fn resolve_check_options(
    wasm_opts: WasmCheckOptions,
    line_index: Option<&LineIndex>,
    default_flavor: MarkdownFlavor,
) -> Result<CheckOptions, JsValue> {
    let mut exclude_ranges = Vec::with_capacity(wasm_opts.exclude_ranges.len());
    if !wasm_opts.exclude_ranges.is_empty() {
        let li = line_index.expect("line_index must be built when exclude_ranges is non-empty");
        for range in wasm_opts.exclude_ranges {
            if range.start_offset > range.end_offset {
                return Err(JsError::new(&format!(
                    "invalid exclude range [{}, {}): startOffset exceeds endOffset",
                    range.start_offset, range.end_offset
                ))
                .into());
            }
            let start = li.utf16_offset_to_byte(range.start_offset).ok_or_else(|| {
                JsError::new(&format!(
                    "exclude range startOffset {} is out of bounds or splits a surrogate pair",
                    range.start_offset
                ))
            })?;
            let end = li.utf16_offset_to_byte(range.end_offset).ok_or_else(|| {
                JsError::new(&format!(
                    "exclude range endOffset {} is out of bounds or splits a surrogate pair",
                    range.end_offset
                ))
            })?;
            exclude_ranges.push(ByteSpan::new(start, end));
        }
    }

    Ok(CheckOptions {
        format: wasm_opts.format,
        flavor: resolve_options_flavor(wasm_opts.flavor, default_flavor),
        exclude_ranges,
        allow_heading_autofix: wasm_opts.allow_heading_autofix,
    })
}

const fn resolve_options_flavor(
    opt_flavor: Option<MarkdownFlavor>,
    engine_flavor: MarkdownFlavor,
) -> MarkdownFlavor {
    match opt_flavor {
        Some(f) => f,
        None => engine_flavor,
    }
}

fn to_wasm_diagnostics(diagnostics: Vec<Diagnostic>, line_index: &LineIndex) -> Vec<WasmDiagnostic> {
    diagnostics
        .into_iter()
        .map(|diag| {
            let range = line_index.utf16_range(diag.span);
            WasmDiagnostic {
                rule_id: diag.rule_id,
                tier: diag.tier,
                origin: diag.origin,
                fix: diag.fix,
                pattern: diag.pattern,
                suggestions: diag.suggestions,
                note: diag.note,
                start_offset: range.start_offset,
                end_offset: range.end_offset,
                start_line: range.start_line,
                start_column: range.start_column,
                end_line: range.end_line,
                end_column: range.end_column,
            }
        })
        .collect()
}

const fn resolve_fix_mode(unsafe_fixes: Option<bool>) -> FixMode {
    match unsafe_fixes {
        Some(true) => FixMode::IncludeUnsafe,
        _ => FixMode::SafeOnly,
    }
}

fn honji_err_to_js(err: HonjiError) -> JsValue {
    JsError::new(&err.to_string()).into()
}

fn to_js_value<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    value
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|err| JsError::new(&format!("WASM serialization failed: {err}")).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use honji_core::{Config, Profile};

    fn decode_lossy_utf16_like_text_encoder(units: &[u16]) -> String {
        char::decode_utf16(units.iter().copied())
            .map(|r| r.unwrap_or('\u{FFFD}'))
            .collect()
    }

    #[test]
    fn unpaired_surrogate_detection_matches_conformance_indices() {
        // "\uD800A" -> [0xD800, 0x0041]
        let units1 = [0xD800u16, 0x0041];
        let s1 = decode_lossy_utf16_like_text_encoder(&units1);
        assert_eq!(
            check_decoded_surrogates(&s1, |i| units1[i]),
            Err(HonjiError::InvalidUtf16 { index: 0 })
        );

        // "A\uDC00" -> [0x0041, 0xDC00]
        let units2 = [0x0041u16, 0xDC00];
        let s2 = decode_lossy_utf16_like_text_encoder(&units2);
        assert_eq!(
            check_decoded_surrogates(&s2, |i| units2[i]),
            Err(HonjiError::InvalidUtf16 { index: 1 })
        );

        // Non-BMP char (2 UTF-16 units) followed by unpaired surrogate -> index 2
        let units3 = [0xD83Du16, 0xDE00, 0xD800];
        let s3 = decode_lossy_utf16_like_text_encoder(&units3);
        assert_eq!(
            check_decoded_surrogates(&s3, |i| units3[i]),
            Err(HonjiError::InvalidUtf16 { index: 2 })
        );

        // Genuine literal U+FFFD is accepted
        let units4 = [0xFFFDu16, 0x0041];
        let s4 = decode_lossy_utf16_like_text_encoder(&units4);
        assert_eq!(check_decoded_surrogates(&s4, |i| units4[i]), Ok(()));
    }

    #[test]
    fn omitted_option_flavor_inherits_engine_config_flavor() {
        assert_eq!(
            resolve_options_flavor(None, MarkdownFlavor::Obsidian),
            MarkdownFlavor::Obsidian
        );
        assert_eq!(
            resolve_options_flavor(Some(MarkdownFlavor::Gfm), MarkdownFlavor::Obsidian),
            MarkdownFlavor::Gfm
        );
    }

    #[test]
    fn verified_edits_rejects_non_idempotent_chain_like_fix() {
        let engine = CompiledEngine::from_builtin(
            Config {
                profile: Some(Profile::Purist),
                ..Config::default()
            },
            Vec::new(),
            ResourceLimits::default(),
        )
        .unwrap();
        let err = engine
            .verified_edits("合弁花弁", &CheckOptions::default(), FixMode::SafeOnly)
            .unwrap_err();
        assert!(matches!(err, HonjiError::NonIdempotentFix { .. }));
    }
}
