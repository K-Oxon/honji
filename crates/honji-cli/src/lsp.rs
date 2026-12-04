use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use honji_core::{
    CheckOptions, CompiledEngine, Config, Diagnostic as CoreDiagnostic, DictionaryFile, FixMode,
    FixSafety, FormatMode, LineIndex, NoteStatus, ResourceLimits, RuleInfo, Severity, Suggestion,
    TOOL_VERSION, builtin_bundle,
};
use ignore::gitignore::Gitignore;
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidChangeWatchedFiles, DidCloseTextDocument, DidOpenTextDocument,
    DidSaveTextDocument, Exit, Notification as LspNotification, PublishDiagnostics, ShowMessage,
};
use lsp_types::request::{
    CodeActionRequest, HoverRequest, RegisterCapability, Request as LspRequest,
};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOptions, CodeActionOrCommand, CodeActionParams,
    CodeActionProviderCapability, CodeActionResponse, Diagnostic as LspDiagnostic,
    DiagnosticSeverity, DidChangeTextDocumentParams, DidChangeWatchedFilesParams,
    DidChangeWatchedFilesRegistrationOptions, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, DidSaveTextDocumentParams, DocumentChanges, FileSystemWatcher,
    GlobPattern, Hover, HoverContents, HoverParams, HoverProviderCapability, InitializeParams,
    InitializeResult, MarkupContent, MarkupKind, MessageType, NumberOrString, OneOf,
    OptionalVersionedTextDocumentIdentifier, Position, PositionEncodingKind,
    PublishDiagnosticsParams, Range, Registration, RegistrationParams, ServerCapabilities,
    ServerInfo, ShowMessageParams, TextDocumentEdit, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextDocumentSyncOptions, TextDocumentSyncSaveOptions,
    TextEdit as LspTextEdit, Uri, WatchKind, WorkDoneProgressOptions, WorkspaceEdit,
};
use serde::{Deserialize, Serialize};

use crate::config::{
    LoadedConfig, build_exclude_matcher, canonicalize_or_lexical, load_config_with_boundary,
    resolve_virtual_path,
};
use crate::error::CliError;

const DEBOUNCE_DELAY: Duration = Duration::from_millis(180);
const WATCHER_REGISTRATION_ID: &str = "honji-config-watcher";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiagnosticData {
    version: i32,
    uri: String,
    rule_id: String,
    pattern: String,
    suggestions: Vec<Suggestion>,
    fix: FixSafety,
    allow_autofix: bool,
}

#[derive(Clone)]
struct CachedEngine {
    engine: Arc<CompiledEngine>,
    rules_by_id: HashMap<String, RuleInfo>,
    extra_rule_ids: HashSet<String>,
    extra_dicts: Vec<DictionaryFile>,
    exclude_matcher: Option<Gitignore>,
    config_path: Option<PathBuf>,
    watched_paths: Vec<PathBuf>,
}

impl CachedEngine {
    fn from_loaded(loaded: LoadedConfig) -> Result<Self, CliError> {
        let watched_paths = collect_watched_paths(&loaded);
        let config_path = loaded.config_path;
        let config_base_dir = config_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| loaded.workspace_root.clone());
        let exclude_matcher =
            build_exclude_matcher(&config_base_dir, &loaded.config.exclude_paths)?;
        let extra_rule_ids: HashSet<String> = loaded
            .extra_dicts
            .iter()
            .flat_map(|d| d.rules.iter().map(|r| r.id.clone()))
            .collect();
        let extra_dicts = loaded.extra_dicts;
        let engine = CompiledEngine::from_bundle(
            builtin_bundle(),
            loaded.config,
            &extra_dicts,
            ResourceLimits::default(),
        )?;
        let rules_by_id = engine
            .rules()
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        Ok(Self {
            engine: Arc::new(engine),
            rules_by_id,
            extra_rule_ids,
            extra_dicts,
            exclude_matcher,
            config_path,
            watched_paths,
        })
    }

    fn builtin_default() -> Result<Self, CliError> {
        let engine = CompiledEngine::from_builtin(
            Config::default(),
            Vec::new(),
            ResourceLimits::default(),
        )?;
        let rules_by_id = engine
            .rules()
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        Ok(Self {
            engine: Arc::new(engine),
            rules_by_id,
            extra_rule_ids: HashSet::new(),
            extra_dicts: Vec::new(),
            exclude_matcher: None,
            config_path: None,
            watched_paths: Vec::new(),
        })
    }

    fn matches_loaded(&self, loaded: &LoadedConfig) -> bool {
        self.config_path == loaded.config_path
            && *self.engine.config() == loaded.config
            && self.extra_dicts == loaded.extra_dicts
    }

    fn is_uri_excluded(&self, uri: &Uri) -> bool {
        let Some(matcher) = &self.exclude_matcher else {
            return false;
        };
        let Some(path) = uri_to_file_path(uri) else {
            return false;
        };
        let resolved = resolve_virtual_path(&path);
        if !resolved.starts_with(matcher.path()) {
            return false;
        }
        matcher
            .matched_path_or_any_parents(&resolved, false)
            .is_ignore()
    }
}

struct DocumentState {
    uri: Uri,
    language_id: String,
    version: i32,
    text: String,
    diagnostics_version: Option<i32>,
    last_diagnostics: Vec<CoreDiagnostic>,
    last_line_index: Option<LineIndex>,
    cached_engine: Option<Arc<CachedEngine>>,
}

struct ServerState {
    trust_extra_dictionaries: bool,
    supports_versioned_doc_changes: bool,
    extra_language_modes: HashMap<String, FormatMode>,
    workspace_roots: Vec<PathBuf>,
    docs: HashMap<Uri, DocumentState>,
    pending_checks: BTreeMap<Uri, (i32, Instant)>,
    default_engine: Arc<CachedEngine>,
}

/// Runs the native synchronous LSP server over standard input/output.
///
/// Returns `ExitCode::from(0)` after a clean `shutdown` + `exit` sequence, or
/// `ExitCode::from(1)` if `exit` is received without a prior `shutdown` request.
pub fn run_lsp(trust_extra_dictionaries: bool) -> Result<ExitCode, CliError> {
    let (connection, io_threads) = Connection::stdio();

    let (init_id, init_params_val) = connection
        .initialize_start()
        .map_err(|e| CliError::Lsp(e.to_string()))?;
    let init_params: InitializeParams = serde_json::from_value(init_params_val)
        .map_err(|e| CliError::Lsp(format!("invalid initialize params: {e}")))?;

    let supports_dynamic_watched_files = init_params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|w| w.did_change_watched_files.as_ref())
        .and_then(|c| c.dynamic_registration)
        .unwrap_or(false);

    let supports_versioned_doc_changes = init_params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|w| w.workspace_edit.as_ref())
        .and_then(|w| w.document_changes)
        .unwrap_or(false);

    let extra_language_modes = parse_extra_languages(init_params.initialization_options.as_ref());
    let workspace_roots = collect_workspace_roots(&init_params);

    let capabilities = ServerCapabilities {
        position_encoding: Some(PositionEncodingKind::UTF16),
        text_document_sync: Some(TextDocumentSyncCapability::Options(
            TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::FULL),
                save: Some(TextDocumentSyncSaveOptions::Supported(true)),
                ..TextDocumentSyncOptions::default()
            },
        )),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        code_action_provider: Some(CodeActionProviderCapability::Options(CodeActionOptions {
            code_action_kinds: Some(vec![
                CodeActionKind::QUICKFIX,
                CodeActionKind::from("source.fixAll.honji"),
            ]),
            work_done_progress_options: WorkDoneProgressOptions::default(),
            resolve_provider: Some(false),
        })),
        ..ServerCapabilities::default()
    };

    let init_result = InitializeResult {
        capabilities,
        server_info: Some(ServerInfo {
            name: "honji".to_owned(),
            version: Some(TOOL_VERSION.to_owned()),
        }),
    };

    let init_result_val =
        serde_json::to_value(init_result).map_err(|e| CliError::Lsp(e.to_string()))?;
    connection
        .initialize_finish(init_id, init_result_val)
        .map_err(|e| CliError::Lsp(e.to_string()))?;

    if supports_dynamic_watched_files {
        register_config_watcher(&connection);
    }

    let mut state = ServerState {
        trust_extra_dictionaries,
        supports_versioned_doc_changes,
        extra_language_modes,
        workspace_roots,
        docs: HashMap::new(),
        pending_checks: BTreeMap::new(),
        default_engine: Arc::new(CachedEngine::builtin_default()?),
    };

    let clean_exit = run_event_loop(&connection, &mut state)?;

    drop(connection);
    io_threads
        .join()
        .map_err(|e| CliError::Lsp(format!("LSP I/O thread error: {e}")))?;
    Ok(if clean_exit {
        ExitCode::from(0)
    } else {
        ExitCode::from(1)
    })
}

fn run_event_loop(connection: &Connection, state: &mut ServerState) -> Result<bool, CliError> {
    loop {
        let next_pending_due = state.pending_checks.values().map(|(_, due)| *due).min();

        let msg = match next_pending_due {
            Some(due) => {
                let timeout = due.saturating_duration_since(Instant::now());
                match connection.receiver.recv_timeout(timeout) {
                    Ok(msg) => Some(msg),
                    Err(err) if err.is_timeout() => None,
                    Err(_) => return Ok(true),
                }
            }
            None => match connection.receiver.recv() {
                Ok(msg) => Some(msg),
                Err(_) => return Ok(true),
            },
        };

        if let Some(msg) = msg {
            match msg {
                Message::Request(req) => {
                    if connection
                        .handle_shutdown(&req)
                        .map_err(|e| CliError::Lsp(e.to_string()))?
                    {
                        return Ok(true);
                    }
                    handle_request(connection, state, req);
                }
                Message::Notification(notif) => {
                    if notif.method == Exit::METHOD {
                        return Ok(false);
                    }
                    handle_notification(connection, state, notif);
                }
                Message::Response(_) => {}
            }
        }

        flush_due_checks(connection, state);
    }
}

fn handle_notification(connection: &Connection, state: &mut ServerState, notif: Notification) {
    match notif.method.as_str() {
        DidOpenTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value::<DidOpenTextDocumentParams>(notif.params) {
                let uri = params.text_document.uri;
                let language_id = params.text_document.language_id;
                let version = params.text_document.version;
                let text = params.text_document.text;

                state.pending_checks.remove(&uri);
                let engine = resolve_engine_for_uri(connection, state, &uri, None);
                state.docs.insert(
                    uri.clone(),
                    DocumentState {
                        uri: uri.clone(),
                        language_id,
                        version,
                        text,
                        diagnostics_version: None,
                        last_diagnostics: Vec::new(),
                        last_line_index: None,
                        cached_engine: Some(engine),
                    },
                );
                run_and_publish_diagnostics(connection, state, &uri);
            }
        }
        DidChangeTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value::<DidChangeTextDocumentParams>(notif.params)
            {
                let uri = params.text_document.uri;
                let version = params.text_document.version;
                if let Some(change) = params.content_changes.into_iter().last()
                    && let Some(doc) = state.docs.get_mut(&uri)
                {
                    if version <= doc.version {
                        return;
                    }
                    doc.text = change.text;
                    doc.version = version;
                    state
                        .pending_checks
                        .insert(uri, (version, Instant::now() + DEBOUNCE_DELAY));
                }
            }
        }
        DidSaveTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value::<DidSaveTextDocumentParams>(notif.params) {
                let uri = params.text_document.uri;
                if let Some(text) = params.text
                    && let Some(doc) = state.docs.get_mut(&uri)
                {
                    doc.text = text;
                }
                state.pending_checks.remove(&uri);
                maybe_reload_engine_on_save(connection, state, &uri);
                run_and_publish_diagnostics(connection, state, &uri);
            }
        }
        DidCloseTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value::<DidCloseTextDocumentParams>(notif.params) {
                let uri = params.text_document.uri;
                state.pending_checks.remove(&uri);
                state.docs.remove(&uri);
                publish_diagnostics(connection, uri, Vec::new(), None);
            }
        }
        DidChangeWatchedFiles::METHOD => {
            if let Ok(params) = serde_json::from_value::<DidChangeWatchedFilesParams>(notif.params)
            {
                handle_watched_files_changed(connection, state, params);
            }
        }
        _ => {}
    }
}

fn handle_request(connection: &Connection, state: &mut ServerState, req: Request) {
    match req.method.as_str() {
        CodeActionRequest::METHOD => {
            let result = match serde_json::from_value::<CodeActionParams>(req.params) {
                Ok(params) => {
                    let actions = build_code_actions(connection, state, params);
                    serde_json::to_value(actions)
                        .map(|val| Response::new_ok(req.id.clone(), val))
                        .unwrap_or_else(|e| {
                            Response::new_err(
                                req.id.clone(),
                                ErrorCode::InternalError as i32,
                                e.to_string(),
                            )
                        })
                }
                Err(e) => Response::new_err(
                    req.id.clone(),
                    ErrorCode::InvalidParams as i32,
                    e.to_string(),
                ),
            };
            let _ = connection.sender.send(result.into());
        }
        HoverRequest::METHOD => {
            let result = match serde_json::from_value::<HoverParams>(req.params) {
                Ok(params) => {
                    let hover = build_hover(connection, state, params);
                    serde_json::to_value(hover)
                        .map(|val| Response::new_ok(req.id.clone(), val))
                        .unwrap_or_else(|e| {
                            Response::new_err(
                                req.id.clone(),
                                ErrorCode::InternalError as i32,
                                e.to_string(),
                            )
                        })
                }
                Err(e) => Response::new_err(
                    req.id.clone(),
                    ErrorCode::InvalidParams as i32,
                    e.to_string(),
                ),
            };
            let _ = connection.sender.send(result.into());
        }
        _ => {
            let resp = Response::new_err(
                req.id,
                ErrorCode::MethodNotFound as i32,
                format!("unsupported request method: {}", req.method),
            );
            let _ = connection.sender.send(resp.into());
        }
    }
}

fn flush_due_checks(connection: &Connection, state: &mut ServerState) {
    let now = Instant::now();
    let due_uris: Vec<(Uri, i32)> = state
        .pending_checks
        .iter()
        .filter(|(_, (_, due))| *due <= now)
        .map(|(uri, (ver, _))| (uri.clone(), *ver))
        .collect();

    for (uri, target_ver) in due_uris {
        state.pending_checks.remove(&uri);
        if state
            .docs
            .get(&uri)
            .is_some_and(|doc| doc.version == target_ver)
        {
            run_and_publish_diagnostics(connection, state, &uri);
        }
    }
}

fn ensure_diagnostics_current(connection: &Connection, state: &mut ServerState, uri: &Uri) {
    let needs_check = state
        .docs
        .get(uri)
        .is_some_and(|doc| doc.diagnostics_version != Some(doc.version));
    if needs_check {
        state.pending_checks.remove(uri);
        run_and_publish_diagnostics(connection, state, uri);
    }
}

fn run_and_publish_diagnostics(connection: &Connection, state: &mut ServerState, uri: &Uri) {
    let Some(doc) = state.docs.get_mut(uri) else {
        return;
    };

    let Some(format_mode) = resolve_format_mode(&doc.language_id, &state.extra_language_modes)
    else {
        doc.diagnostics_version = Some(doc.version);
        doc.last_diagnostics.clear();
        doc.last_line_index = None;
        let version = doc.version;
        publish_diagnostics(connection, uri.clone(), Vec::new(), Some(version));
        return;
    };

    let cached_engine = doc
        .cached_engine
        .clone()
        .unwrap_or_else(|| Arc::clone(&state.default_engine));

    if cached_engine.is_uri_excluded(uri) {
        doc.diagnostics_version = Some(doc.version);
        doc.last_diagnostics.clear();
        doc.last_line_index = None;
        let version = doc.version;
        publish_diagnostics(connection, uri.clone(), Vec::new(), Some(version));
        return;
    }

    let options = CheckOptions {
        format: format_mode,
        flavor: cached_engine.engine.config().flavor,
        exclude_ranges: Vec::new(),
        allow_heading_autofix: cached_engine.engine.config().heading_autofix,
    };

    match cached_engine.engine.check(&doc.text, &options) {
        Ok(core_diags) => {
            let line_index = LineIndex::new(&doc.text);
            let lsp_diags: Vec<LspDiagnostic> = core_diags
                .iter()
                .map(|d| to_lsp_diagnostic(d, &line_index, uri, doc.version))
                .collect();
            let version = doc.version;
            doc.diagnostics_version = Some(version);
            doc.last_diagnostics = core_diags;
            doc.last_line_index = Some(line_index);
            publish_diagnostics(connection, uri.clone(), lsp_diags, Some(version));
        }
        Err(err) => {
            send_show_message(
                connection,
                MessageType::WARNING,
                format!("honji check skipped for {}: {err}", uri.as_str()),
            );
            let version = doc.version;
            doc.diagnostics_version = Some(version);
            doc.last_diagnostics.clear();
            doc.last_line_index = None;
            publish_diagnostics(connection, uri.clone(), Vec::new(), Some(version));
        }
    }
}

fn to_lsp_diagnostic(
    diag: &CoreDiagnostic,
    line_index: &LineIndex,
    uri: &Uri,
    version: i32,
) -> LspDiagnostic {
    let range = byte_span_to_lsp_range(line_index, diag.span);
    let severity = match diag.severity {
        Severity::Error => DiagnosticSeverity::ERROR,
        Severity::Warning => DiagnosticSeverity::WARNING,
        Severity::Info => DiagnosticSeverity::INFORMATION,
        Severity::Hint => DiagnosticSeverity::HINT,
    };
    let sugg_list: Vec<&str> = diag.suggestions.iter().map(|s| s.text.as_str()).collect();
    let message = format!(
        "「{}」→ {}（{}）",
        diag.pattern,
        sugg_list.join(" / "),
        diag.rule_id
    );
    let data = serde_json::to_value(DiagnosticData {
        version,
        uri: uri.as_str().to_owned(),
        rule_id: diag.rule_id.clone(),
        pattern: diag.pattern.clone(),
        suggestions: diag.suggestions.clone(),
        fix: diag.fix,
        allow_autofix: diag.allow_autofix,
    })
    .ok();

    LspDiagnostic {
        range,
        severity: Some(severity),
        code: Some(NumberOrString::String(diag.rule_id.clone())),
        code_description: None,
        source: Some("honji".to_owned()),
        message,
        related_information: None,
        tags: None,
        data,
    }
}

fn build_code_actions(
    connection: &Connection,
    state: &mut ServerState,
    params: CodeActionParams,
) -> CodeActionResponse {
    let uri = params.text_document.uri.clone();
    ensure_diagnostics_current(connection, state, &uri);

    let Some(doc) = state.docs.get(&uri) else {
        return Vec::new();
    };
    let Some(format_mode) = resolve_format_mode(&doc.language_id, &state.extra_language_modes)
    else {
        return Vec::new();
    };
    let Some(line_index) = doc.last_line_index.as_ref() else {
        return Vec::new();
    };
    let cached_engine = doc
        .cached_engine
        .as_ref()
        .unwrap_or(&state.default_engine);
    if cached_engine.is_uri_excluded(&uri) {
        return Vec::new();
    }

    let mut actions: CodeActionResponse = Vec::new();

    // 1. QuickFix actions resolved strictly from current server-side `doc.last_diagnostics`.
    if code_action_kind_allowed(&params.context.only, &CodeActionKind::QUICKFIX) {
        let honji_context_diags: Vec<&LspDiagnostic> = params
            .context
            .diagnostics
            .iter()
            .filter(|d| d.source.as_deref() == Some("honji"))
            .collect();

        for core_diag in &doc.last_diagnostics {
            let diag_range = byte_span_to_lsp_range(line_index, core_diag.span);
            if !ranges_overlap(diag_range, params.range) {
                continue;
            }
            if !honji_context_diags.is_empty()
                && !honji_context_diags.iter().any(|ctx_d| {
                    ranges_overlap(diag_range, ctx_d.range)
                        && ctx_d.code.as_ref().is_none_or(|c| {
                            matches!(c, NumberOrString::String(id) if id == &core_diag.rule_id)
                        })
                })
            {
                continue;
            }

            let orig_diag = to_lsp_diagnostic(core_diag, line_index, &uri, doc.version);
            let is_untrusted_extra = cached_engine.extra_rule_ids.contains(&core_diag.rule_id)
                && !state.trust_extra_dictionaries;

            if !is_untrusted_extra {
                let is_single_safe = core_diag.fix == FixSafety::Safe
                    && core_diag.suggestions.len() == 1
                    && core_diag.allow_autofix;

                for suggestion in &core_diag.suggestions {
                    let title = match suggestion.gloss.as_deref().filter(|g| !g.is_empty()) {
                        Some(gloss) => {
                            format!("「{}」に書き戻す（語義: {}）", suggestion.text, gloss)
                        }
                        None => format!("「{}」に書き戻す", suggestion.text),
                    };
                    let edit = make_workspace_edit(
                        &doc.uri,
                        doc.version,
                        state.supports_versioned_doc_changes,
                        vec![LspTextEdit::new(diag_range, suggestion.text.clone())],
                    );
                    actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                        title,
                        kind: Some(CodeActionKind::QUICKFIX),
                        diagnostics: Some(vec![orig_diag.clone()]),
                        edit: Some(edit),
                        is_preferred: is_single_safe.then_some(true),
                        ..CodeAction::default()
                    }));
                }
            }

            if format_mode == FormatMode::Markdown
                && let Some(disable_edit) = build_disable_next_line_edit(
                    &doc.text,
                    line_index,
                    diag_range.start.line,
                    &core_diag.rule_id,
                )
            {
                let edit = make_workspace_edit(
                    &doc.uri,
                    doc.version,
                    state.supports_versioned_doc_changes,
                    vec![disable_edit],
                );
                actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                    title: format!("この行でルール `{}` を無効化", core_diag.rule_id),
                    kind: Some(CodeActionKind::QUICKFIX),
                    diagnostics: Some(vec![orig_diag]),
                    edit: Some(edit),
                    ..CodeAction::default()
                }));
            }
        }
    }

    // 2. `source.fixAll.honji` applying verified `FixMode::SafeOnly` edits (idempotent-checked).
    let fix_all_kind = CodeActionKind::from("source.fixAll.honji");
    if code_action_kind_allowed(&params.context.only, &fix_all_kind) {
        let options = CheckOptions {
            format: format_mode,
            flavor: cached_engine.engine.config().flavor,
            exclude_ranges: Vec::new(),
            allow_heading_autofix: cached_engine.engine.config().heading_autofix,
        };
        match cached_engine
            .engine
            .verified_edits(&doc.text, &options, FixMode::SafeOnly)
        {
            Ok(safe_edits) if !safe_edits.is_empty() => {
                let lsp_edits: Vec<LspTextEdit> = safe_edits
                    .into_iter()
                    .map(|e| {
                        LspTextEdit::new(byte_span_to_lsp_range(line_index, e.span), e.replacement)
                    })
                    .collect();
                let edit = make_workspace_edit(
                    &doc.uri,
                    doc.version,
                    state.supports_versioned_doc_changes,
                    lsp_edits,
                );
                actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                    title: "honji: 安全な修正を一括適用".to_owned(),
                    kind: Some(fix_all_kind),
                    edit: Some(edit),
                    ..CodeAction::default()
                }));
            }
            Ok(_) => {}
            Err(err) => {
                send_show_message(
                    connection,
                    MessageType::WARNING,
                    format!("honji fixAll skipped for {}: {err}", uri.as_str()),
                );
            }
        }
    }

    actions
}

fn build_hover(
    connection: &Connection,
    state: &mut ServerState,
    params: HoverParams,
) -> Option<Hover> {
    let uri = params.text_document_position_params.text_document.uri;
    let pos = params.text_document_position_params.position;
    ensure_diagnostics_current(connection, state, &uri);

    let doc = state.docs.get(&uri)?;
    let line_index = doc.last_line_index.as_ref()?;
    let cached_engine = doc
        .cached_engine
        .as_ref()
        .unwrap_or(&state.default_engine);
    if cached_engine.is_uri_excluded(&uri) {
        return None;
    }

    for diag in &doc.last_diagnostics {
        let range = byte_span_to_lsp_range(line_index, diag.span);
        if position_in_range(pos, range) {
            let rule_info = cached_engine.rules_by_id.get(&diag.rule_id);
            let markdown = format_hover_markdown(diag, rule_info);
            return Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: markdown,
                }),
                range: Some(range),
            });
        }
    }

    None
}

fn format_hover_markdown(diag: &CoreDiagnostic, rule_info: Option<&RuleInfo>) -> String {
    let mut out = format!(
        "**honji** (`{}` · {} · {})\n\n",
        diag.rule_id,
        diag.tier.as_str(),
        diag.origin.as_str()
    );
    out.push_str(&format!("- 検出: `{}`\n", diag.pattern));
    out.push_str("- 候補: ");
    for (idx, s) in diag.suggestions.iter().enumerate() {
        if idx > 0 {
            out.push_str(" / ");
        }
        out.push('`');
        out.push_str(&s.text);
        out.push('`');
        let readings = s.resolved_readings();
        let mut details = Vec::new();
        if !readings.is_empty() {
            details.push(readings.join("・"));
        }
        if let Some(gloss) = s.gloss.as_deref().filter(|g| !g.is_empty()) {
            details.push(gloss.to_owned());
        }
        if !details.is_empty() {
            out.push('（');
            out.push_str(&details.join(": "));
            out.push('）');
        }
    }

    if let Some(info) = rule_info
        && info.note_status == NoteStatus::Verified
    {
        if let Some(note) = info.note.as_deref().filter(|n| !n.is_empty()) {
            out.push_str("\n\n");
            out.push_str(note);
        }
        if !info.sources.is_empty() {
            out.push_str("\n\n出典: ");
            out.push_str(&info.sources.join(" / "));
        }
    }

    out
}

fn collect_workspace_roots(init_params: &InitializeParams) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(folders) = &init_params.workspace_folders {
        for folder in folders {
            if let Some(p) = uri_to_file_path(&folder.uri) {
                roots.push(canonicalize_or_lexical(&p));
            }
        }
    }
    #[allow(deprecated)]
    if let Some(root_uri) = &init_params.root_uri
        && let Some(p) = uri_to_file_path(root_uri)
    {
        let canon = canonicalize_or_lexical(&p);
        if !roots.contains(&canon) {
            roots.push(canon);
        }
    }
    roots.sort_by_key(|a| std::cmp::Reverse(a.as_os_str().len()));
    roots
}

fn workspace_boundary_for<'a>(state: &'a ServerState, path: &Path) -> Option<&'a Path> {
    let resolved = canonicalize_or_lexical(&resolve_virtual_path(path));
    state
        .workspace_roots
        .iter()
        .find(|root| resolved.starts_with(root))
        .map(PathBuf::as_path)
}

fn resolve_engine_for_uri(
    connection: &Connection,
    state: &ServerState,
    uri: &Uri,
    previous: Option<Arc<CachedEngine>>,
) -> Arc<CachedEngine> {
    let Some(path) = uri_to_file_path(uri) else {
        return previous.unwrap_or_else(|| Arc::clone(&state.default_engine));
    };

    match load_config_with_boundary(
        &path,
        workspace_boundary_for(state, &path),
        None,
        state.trust_extra_dictionaries,
        &ResourceLimits::default(),
    ) {
        Ok(loaded) => {
            let warnings = loaded.warnings.clone();
            match CachedEngine::from_loaded(loaded) {
                Ok(cached) => {
                    if !warnings.is_empty() {
                        send_show_message(
                            connection,
                            MessageType::WARNING,
                            warnings.join("\n"),
                        );
                    }
                    Arc::new(cached)
                }
                Err(err) => {
                    send_show_message(
                        connection,
                        MessageType::ERROR,
                        format!("honji failed to compile configuration for {}: {err}", path.display()),
                    );
                    previous.unwrap_or_else(|| Arc::clone(&state.default_engine))
                }
            }
        }
        Err(err) => {
            send_show_message(
                connection,
                MessageType::ERROR,
                format!("honji configuration error for {}: {err}", path.display()),
            );
            previous.unwrap_or_else(|| Arc::clone(&state.default_engine))
        }
    }
}

fn maybe_reload_engine_on_save(connection: &Connection, state: &mut ServerState, uri: &Uri) {
    let Some(path) = uri_to_file_path(uri) else {
        return;
    };
    let Some(doc) = state.docs.get(uri) else {
        return;
    };
    let prev = doc.cached_engine.clone();

    match load_config_with_boundary(
        &path,
        workspace_boundary_for(state, &path),
        None,
        state.trust_extra_dictionaries,
        &ResourceLimits::default(),
    ) {
        Ok(loaded) => {
            if prev.as_ref().is_some_and(|c| c.matches_loaded(&loaded)) {
                return;
            }
            let warnings = loaded.warnings.clone();
            match CachedEngine::from_loaded(loaded) {
                Ok(cached) => {
                    if !warnings.is_empty() {
                        send_show_message(
                            connection,
                            MessageType::WARNING,
                            warnings.join("\n"),
                        );
                    }
                    if let Some(doc) = state.docs.get_mut(uri) {
                        doc.cached_engine = Some(Arc::new(cached));
                        doc.diagnostics_version = None;
                    }
                }
                Err(err) => {
                    send_show_message(
                        connection,
                        MessageType::ERROR,
                        format!(
                            "honji failed to compile configuration for {}: {err}",
                            path.display()
                        ),
                    );
                }
            }
        }
        Err(err) => {
            send_show_message(
                connection,
                MessageType::ERROR,
                format!("honji configuration error for {}: {err}", path.display()),
            );
        }
    }
}

fn handle_watched_files_changed(
    connection: &Connection,
    state: &mut ServerState,
    params: DidChangeWatchedFilesParams,
) {
    let changed_paths: Vec<PathBuf> = params
        .changes
        .iter()
        .filter_map(|ev| uri_to_file_path(&ev.uri))
        .collect();

    if changed_paths.is_empty() {
        return;
    }

    let uris_to_refresh: Vec<Uri> = state
        .docs
        .iter()
        .filter_map(|(uri, doc)| {
            let matches_watched = doc.cached_engine.as_ref().is_some_and(|cached| {
                changed_paths.iter().any(|cp| {
                    cp.file_name().is_some_and(|n| n == "honji.toml")
                        || cached.watched_paths.iter().any(|wp| wp == cp)
                })
            });
            matches_watched.then(|| uri.clone())
        })
        .collect();

    for uri in uris_to_refresh {
        let prev = state
            .docs
            .get(&uri)
            .and_then(|doc| doc.cached_engine.clone());
        let new_engine = resolve_engine_for_uri(connection, state, &uri, prev);
        if let Some(doc) = state.docs.get_mut(&uri) {
            doc.cached_engine = Some(new_engine);
            doc.diagnostics_version = None;
        }
        run_and_publish_diagnostics(connection, state, &uri);
    }
}

fn register_config_watcher(connection: &Connection) {
    let reg_options = DidChangeWatchedFilesRegistrationOptions {
        watchers: vec![
            FileSystemWatcher {
                glob_pattern: GlobPattern::String("**/honji.toml".to_owned()),
                kind: Some(WatchKind::Create | WatchKind::Change | WatchKind::Delete),
            },
            FileSystemWatcher {
                glob_pattern: GlobPattern::String("**/*.{toml,json}".to_owned()),
                kind: Some(WatchKind::Create | WatchKind::Change | WatchKind::Delete),
            },
        ],
    };

    let Ok(register_options) = serde_json::to_value(reg_options) else {
        return;
    };

    let params = RegistrationParams {
        registrations: vec![Registration {
            id: WATCHER_REGISTRATION_ID.to_owned(),
            method: DidChangeWatchedFiles::METHOD.to_owned(),
            register_options: Some(register_options),
        }],
    };

    let Ok(params_val) = serde_json::to_value(params) else {
        return;
    };

    let req = Request {
        id: RequestId::from(1),
        method: RegisterCapability::METHOD.to_owned(),
        params: params_val,
    };
    let _ = connection.sender.send(req.into());
}

fn publish_diagnostics(
    connection: &Connection,
    uri: Uri,
    diagnostics: Vec<LspDiagnostic>,
    version: Option<i32>,
) {
    let params = PublishDiagnosticsParams::new(uri, diagnostics, version);
    if let Ok(params_val) = serde_json::to_value(params) {
        let notif = Notification {
            method: PublishDiagnostics::METHOD.to_owned(),
            params: params_val,
        };
        let _ = connection.sender.send(notif.into());
    }
}

fn send_show_message(connection: &Connection, typ: MessageType, message: String) {
    let params = ShowMessageParams { typ, message };
    if let Ok(params_val) = serde_json::to_value(params) {
        let notif = Notification {
            method: ShowMessage::METHOD.to_owned(),
            params: params_val,
        };
        let _ = connection.sender.send(notif.into());
    }
}

fn collect_watched_paths(loaded: &LoadedConfig) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(cfg_path) = &loaded.config_path {
        paths.push(cfg_path.clone());
    }
    let base_dir = loaded
        .config_path
        .as_ref()
        .and_then(|p| p.parent())
        .unwrap_or(&loaded.workspace_root);
    for rel in &loaded.config.extra_dictionaries {
        paths.push(base_dir.join(rel));
    }
    paths
}

fn parse_extra_languages(init_opts: Option<&serde_json::Value>) -> HashMap<String, FormatMode> {
    let mut map = HashMap::new();
    let Some(obj) = init_opts.and_then(|v| v.as_object()) else {
        return map;
    };
    if let Some(langs) = obj.get("languages").and_then(|v| v.as_object()) {
        for (lang_id, mode_val) in langs {
            if let Some(mode_str) = mode_val.as_str() {
                match mode_str {
                    "markdown" => {
                        map.insert(lang_id.to_ascii_lowercase(), FormatMode::Markdown);
                    }
                    "plain" | "plaintext" => {
                        map.insert(lang_id.to_ascii_lowercase(), FormatMode::Plain);
                    }
                    _ => {}
                }
            }
        }
    }
    map
}

fn resolve_format_mode(
    language_id: &str,
    extra_modes: &HashMap<String, FormatMode>,
) -> Option<FormatMode> {
    let lower = language_id.to_ascii_lowercase();
    match lower.as_str() {
        "markdown" => Some(FormatMode::Markdown),
        "plaintext" => Some(FormatMode::Plain),
        _ => extra_modes.get(&lower).copied(),
    }
}

fn uri_to_file_path(uri: &Uri) -> Option<PathBuf> {
    let scheme = uri.scheme()?;
    if !scheme.as_str().eq_ignore_ascii_case("file") {
        return None;
    }
    if let Some(auth) = uri.authority() {
        let host = auth.host().as_str();
        if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
            return None;
        }
    }
    let decoded = uri.path().as_estr().decode().into_string().ok()?;
    if decoded.is_empty() {
        return None;
    }
    #[cfg(windows)]
    {
        let bytes = decoded.as_bytes();
        if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
            return Some(PathBuf::from(&decoded[1..]));
        }
    }
    Some(PathBuf::from(decoded.into_owned()))
}

fn byte_span_to_lsp_range(line_index: &LineIndex, span: honji_core::ByteSpan) -> Range {
    let r = line_index.utf16_range(span);
    Range::new(
        Position::new(r.start_line as u32, r.start_column as u32),
        Position::new(r.end_line as u32, r.end_column as u32),
    )
}

fn make_workspace_edit(
    uri: &Uri,
    version: i32,
    supports_document_changes: bool,
    edits: Vec<LspTextEdit>,
) -> WorkspaceEdit {
    if supports_document_changes {
        WorkspaceEdit {
            changes: None,
            document_changes: Some(DocumentChanges::Edits(vec![TextDocumentEdit {
                text_document: OptionalVersionedTextDocumentIdentifier {
                    uri: uri.clone(),
                    version: Some(version),
                },
                edits: edits.into_iter().map(OneOf::Left).collect(),
            }])),
            change_annotations: None,
        }
    } else {
        #[allow(clippy::mutable_key_type)]
        let mut changes = HashMap::new();
        changes.insert(uri.clone(), edits);
        WorkspaceEdit {
            changes: Some(changes),
            document_changes: None,
            change_annotations: None,
        }
    }
}

fn build_disable_next_line_edit(
    text: &str,
    line_index: &LineIndex,
    line: u32,
    rule_id: &str,
) -> Option<LspTextEdit> {
    let line_span = line_index.line_content_span(line as usize)?;
    let line_str = &text[line_span.start..line_span.end];
    let indent: String = line_str
        .chars()
        .take_while(|&c| c == ' ' || c == '\t')
        .collect();
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let insert_pos = Position::new(line, 0);
    Some(LspTextEdit::new(
        Range::new(insert_pos, insert_pos),
        format!("{indent}<!-- honji-disable-next-line {rule_id} -->{eol}"),
    ))
}

fn code_action_kind_allowed(only: &Option<Vec<CodeActionKind>>, target: &CodeActionKind) -> bool {
    let Some(allowed) = only else {
        return true;
    };
    allowed.iter().any(|k| {
        k == target
            || target
                .as_str()
                .strip_prefix(k.as_str())
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

fn ranges_overlap(a: Range, b: Range) -> bool {
    a.start <= b.end && b.start <= a.end
}

fn position_in_range(pos: Position, range: Range) -> bool {
    pos >= range.start && pos < range.end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_action_kind_matching_supports_prefixes() {
        let fix_all = CodeActionKind::from("source.fixAll.honji");
        assert!(code_action_kind_allowed(
            &Some(vec![CodeActionKind::SOURCE_FIX_ALL]),
            &fix_all
        ));
        assert!(code_action_kind_allowed(
            &Some(vec![CodeActionKind::SOURCE]),
            &fix_all
        ));
        assert!(!code_action_kind_allowed(
            &Some(vec![CodeActionKind::QUICKFIX]),
            &fix_all
        ));
    }

    #[test]
    fn uri_to_file_path_parses_file_scheme_and_rejects_untitled() {
        let file_uri: Uri = "file:///tmp/test%20doc.md".parse().unwrap();
        assert_eq!(
            uri_to_file_path(&file_uri),
            Some(PathBuf::from("/tmp/test doc.md"))
        );

        let untitled: Uri = "untitled:Untitled-1".parse().unwrap();
        assert_eq!(uri_to_file_path(&untitled), None);
    }

    #[test]
    fn disable_next_line_preserves_indentation_and_eol() {
        let text = "  - き損\r\n";
        let idx = LineIndex::new(text);
        let edit = build_disable_next_line_edit(text, &idx, 0, "kison").unwrap();
        assert_eq!(edit.range.start, Position::new(0, 0));
        assert_eq!(edit.new_text, "  <!-- honji-disable-next-line kison -->\r\n");
    }
}
