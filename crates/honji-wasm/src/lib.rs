//! WebAssembly bindings for `honji-core`.

use std::sync::OnceLock;

use honji_core::{
    ByteSpan, CheckOptions, CompiledEngine, Diagnostic, FixMode, FixSafety, FormatMode, HonjiError,
    LineIndex, MarkdownFlavor, NoteStatus, Origin, PosTag, ResourceLimits, Suggestion, Tier,
};
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

/// Input options passed from JavaScript to `check`, `fixes`, and `fix`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WasmCheckOptions {
    #[serde(default)]
    format: FormatMode,
    #[serde(default)]
    flavor: MarkdownFlavor,
    #[serde(default)]
    exclude_ranges: Vec<WasmUtf16Range>,
    #[serde(default)]
    allow_heading_autofix: Option<bool>,
}

/// Half-open 0-indexed UTF-16 code unit range `[startOffset, endOffset)`.
#[derive(Debug, Deserialize)]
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
    pub fn check(&self, text: &str, options_val: JsValue) -> Result<JsValue, JsValue> {
        let line_index = LineIndex::new(text);
        let options = parse_check_options(options_val, &line_index)?;
        let diagnostics = self.engine.check(text, &options).map_err(honji_err_to_js)?;
        let wasm_diagnostics = to_wasm_diagnostics(diagnostics, &line_index);
        to_js_value(&wasm_diagnostics)
    }

    /// Computes non-overlapping UTF-16 text edits without mutating the input string.
    pub fn fixes(
        &self,
        text: &str,
        options_val: JsValue,
        unsafe_fixes: Option<bool>,
    ) -> Result<JsValue, JsValue> {
        let line_index = LineIndex::new(text);
        let options = parse_check_options(options_val, &line_index)?;
        let diagnostics = self.engine.check(text, &options).map_err(honji_err_to_js)?;
        let mode = resolve_fix_mode(unsafe_fixes);
        let edits = self.engine.compute_edits(text, &diagnostics, mode);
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

    /// Applies an idempotent fix pass and returns `{ text, editsApplied, remainingDiagnostics }`.
    pub fn fix(
        &self,
        text: &str,
        options_val: JsValue,
        unsafe_fixes: Option<bool>,
    ) -> Result<JsValue, JsValue> {
        let line_index = LineIndex::new(text);
        let options = parse_check_options(options_val, &line_index)?;
        let mode = resolve_fix_mode(unsafe_fixes);
        let result = self
            .engine
            .fix(text, &options, mode)
            .map_err(honji_err_to_js)?;

        let fixed_index = LineIndex::new(&result.text);
        let remaining_diagnostics =
            to_wasm_diagnostics(result.remaining_diagnostics, &fixed_index);
        let wasm_result = WasmFixResult {
            text: result.text,
            edits_applied: result.edits_applied,
            remaining_diagnostics,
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

fn parse_check_options(
    options_val: JsValue,
    line_index: &LineIndex,
) -> Result<CheckOptions, JsValue> {
    let wasm_opts: WasmCheckOptions = if options_val.is_undefined() || options_val.is_null() {
        WasmCheckOptions::default()
    } else {
        serde_wasm_bindgen::from_value(options_val)
            .map_err(|err| JsError::new(&format!("invalid check options: {err}")))?
    };

    let mut exclude_ranges = Vec::with_capacity(wasm_opts.exclude_ranges.len());
    for range in wasm_opts.exclude_ranges {
        if range.start_offset > range.end_offset {
            return Err(JsError::new(&format!(
                "invalid exclude range [{}, {}): startOffset exceeds endOffset",
                range.start_offset, range.end_offset
            ))
            .into());
        }
        let start = line_index
            .utf16_offset_to_byte(range.start_offset)
            .ok_or_else(|| {
                JsError::new(&format!(
                    "exclude range startOffset {} is out of bounds or splits a surrogate pair",
                    range.start_offset
                ))
            })?;
        let end = line_index
            .utf16_offset_to_byte(range.end_offset)
            .ok_or_else(|| {
                JsError::new(&format!(
                    "exclude range endOffset {} is out of bounds or splits a surrogate pair",
                    range.end_offset
                ))
            })?;
        exclude_ranges.push(ByteSpan::new(start, end));
    }

    Ok(CheckOptions {
        format: wasm_opts.format,
        flavor: wasm_opts.flavor,
        exclude_ranges,
        allow_heading_autofix: wasm_opts.allow_heading_autofix,
    })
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
