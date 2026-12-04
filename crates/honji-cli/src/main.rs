mod config;
mod error;
mod formatter;
mod fs_safe;
mod ime;
mod lsp;

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand, ValueEnum};
use honji_core::{
    BuiltinBundle, CheckOptions, CompiledEngine, Config, DictionaryFile, FixMode, GlyphProfile,
    HonjiError, MarkdownFlavor, Profile, ResourceLimits, RuleInfo, Severity, Tier, builtin_bundle,
    validate_bundle,
};
use ignore::gitignore::Gitignore;

use crate::config::{
    LoadedConfig, apply_cli_overrides, build_exclude_matcher,
    discover_workspace_root_with_boundary, load_config_for_target, load_config_with_boundary,
    nearest_existing_dir, parse_dictionary_file, read_bounded_utf8_file, resolve_virtual_path,
};
use crate::error::CliError;
use crate::formatter::{
    CheckSummary, DiagnosticEntry, ErrorRecord, OutputFormat, build_diagnostic_entries,
    escape_github_error, format_diagnostics, format_pretty_to_stderr, format_unified_diff,
    sort_entries,
};
use crate::fs_safe::{
    InputFormatChoice, ReadOutcome, atomic_write_checked, discover_targets, read_target_utf8,
    resolve_stdin_format, verify_writable_target, workspace_relative_uri,
};

#[derive(Parser)]
#[command(
    name = "honji",
    version = honji_core::TOOL_VERSION,
    about = "Deterministic Japanese orthography linter, fixer, IME exporter, and LSP server"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Check files or stdin for orthography issues and optionally apply fixes
    Check(CheckArgs),
    /// Inspect built-in orthography rules
    Rules(RulesArgs),
    /// Validate built-in and optional extra dictionaries
    Dict(DictArgs),
    /// Export Japanese IME dictionaries
    Export(ExportArgs),
    /// Start native Language Server Protocol server over stdio
    Lsp(LspArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliProfile {
    Conservative,
    Standard,
    Purist,
}

impl From<CliProfile> for Profile {
    fn from(value: CliProfile) -> Self {
        match value {
            CliProfile::Conservative => Self::Conservative,
            CliProfile::Standard => Self::Standard,
            CliProfile::Purist => Self::Purist,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliTier {
    Tier1,
    Tier2,
    Tier3,
}

impl From<CliTier> for Tier {
    fn from(value: CliTier) -> Self {
        match value {
            CliTier::Tier1 => Self::Tier1,
            CliTier::Tier2 => Self::Tier2,
            CliTier::Tier3 => Self::Tier3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliGlyphProfile {
    Standard,
    X0208,
}

impl From<CliGlyphProfile> for GlyphProfile {
    fn from(value: CliGlyphProfile) -> Self {
        match value {
            CliGlyphProfile::Standard => Self::Standard,
            CliGlyphProfile::X0208 => Self::X0208,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliMarkdownFlavor {
    #[value(name = "commonmark")]
    Commonmark,
    #[value(name = "gfm")]
    Gfm,
    #[value(name = "obsidian")]
    Obsidian,
}

impl From<CliMarkdownFlavor> for MarkdownFlavor {
    fn from(value: CliMarkdownFlavor) -> Self {
        match value {
            CliMarkdownFlavor::Commonmark => Self::CommonMark,
            CliMarkdownFlavor::Gfm => Self::Gfm,
            CliMarkdownFlavor::Obsidian => Self::Obsidian,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliInputFormat {
    Auto,
    Markdown,
    Plain,
}

impl From<CliInputFormat> for InputFormatChoice {
    fn from(value: CliInputFormat) -> Self {
        match value {
            CliInputFormat::Auto => Self::Auto,
            CliInputFormat::Markdown => Self::Markdown,
            CliInputFormat::Plain => Self::Plain,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliSeverity {
    Error,
    Warning,
    Info,
    Hint,
}

impl From<CliSeverity> for Severity {
    fn from(value: CliSeverity) -> Self {
        match value {
            CliSeverity::Error => Self::Error,
            CliSeverity::Warning => Self::Warning,
            CliSeverity::Info => Self::Info,
            CliSeverity::Hint => Self::Hint,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum RulesListFormat {
    Table,
    Json,
}

#[derive(Args)]
struct CheckArgs {
    /// Files or directories to inspect (defaults to '.'; use '-' for stdin)
    #[arg(value_name = "PATHS")]
    paths: Vec<PathBuf>,

    /// Automatically apply eligible fixes to target files (or stdout for '-')
    #[arg(long)]
    fix: bool,

    /// Print unified diff of applicable fixes without modifying files
    #[arg(long)]
    diff: bool,

    /// Include rules marked fix = "unsafe" when applying fixes or computing diffs
    #[arg(long)]
    unsafe_fixes: bool,

    /// Allow automatic fixes from extra_dictionaries configured in honji.toml
    #[arg(long)]
    trust_extra_dictionaries: bool,

    /// Explicit configuration file path (disables honji.toml auto-discovery)
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Strictness preset profile overriding config
    #[arg(long, value_enum)]
    profile: Option<CliProfile>,

    /// Comma-separated enabled tiers overriding config profile/enabled_tiers
    #[arg(long = "tier", value_enum, value_delimiter = ',')]
    tier: Option<Vec<CliTier>>,

    /// Output glyph profile overriding config
    #[arg(long, value_enum)]
    glyph_profile: Option<CliGlyphProfile>,

    /// Diagnostic output format
    #[arg(long, value_enum, default_value_t = OutputFormat::Pretty)]
    format: OutputFormat,

    /// Input document format detection mode
    #[arg(long, value_enum, default_value_t = CliInputFormat::Auto)]
    input_format: CliInputFormat,

    /// Markdown syntax flavor overriding config
    #[arg(long, value_enum)]
    flavor: Option<CliMarkdownFlavor>,

    /// Virtual file path for stdin '-' format detection and config discovery
    #[arg(long, value_name = "PATH")]
    stdin_filename: Option<PathBuf>,

    /// Do not ignore files matched by .gitignore
    #[arg(long)]
    no_ignore: bool,

    /// Minimum severity that triggers exit code 1
    #[arg(long, value_enum, default_value_t = CliSeverity::Hint)]
    fail_on: CliSeverity,

    /// Display resolved configuration, origins, and active rule count for PATH and exit
    #[arg(long, value_name = "PATH")]
    show_settings: Option<PathBuf>,
}

#[derive(Args)]
struct RulesArgs {
    #[command(subcommand)]
    command: RulesCommands,
}

#[derive(Subcommand)]
enum RulesCommands {
    /// List active built-in rules
    List(RulesListArgs),
    /// Show detailed documentation for a specific rule ID
    Explain(RulesExplainArgs),
}

#[derive(Args)]
struct RulesListArgs {
    /// Comma-separated tiers to display
    #[arg(long = "tier", value_enum, value_delimiter = ',')]
    tier: Option<Vec<CliTier>>,

    /// Preset profile to filter rules
    #[arg(long, value_enum)]
    profile: Option<CliProfile>,

    /// Output format
    #[arg(long, value_enum, default_value_t = RulesListFormat::Table)]
    format: RulesListFormat,
}

#[derive(Args)]
struct RulesExplainArgs {
    /// Rule identifier to explain
    rule_id: String,
}

#[derive(Args)]
struct DictArgs {
    #[command(subcommand)]
    command: DictCommands,
}

#[derive(Subcommand)]
enum DictCommands {
    /// Validate built-in dictionaries and optional external TOML/JSON dictionaries
    Validate(DictValidateArgs),
}

#[derive(Args)]
struct DictValidateArgs {
    /// Optional external dictionary files to validate alongside the built-in bundle
    #[arg(value_name = "DICT_PATHS")]
    dict_paths: Vec<PathBuf>,
}

#[derive(Args)]
struct ExportArgs {
    #[command(subcommand)]
    command: ExportCommands,
}

#[derive(Subcommand)]
enum ExportCommands {
    /// Export active orthography rules to a Japanese IME dictionary format
    Ime(ExportImeArgs),
}

#[derive(Args)]
struct ExportImeArgs {
    /// Target Japanese IME format
    #[arg(long, value_enum)]
    target: ime::ImeTarget,

    /// Comma-separated tiers to export (defaults to conservative/tier1)
    #[arg(long = "tier", value_enum, value_delimiter = ',')]
    tier: Option<Vec<CliTier>>,

    /// Preset profile overriding default tier selection
    #[arg(long, value_enum)]
    profile: Option<CliProfile>,

    /// Output glyph profile
    #[arg(long, value_enum)]
    glyph_profile: Option<CliGlyphProfile>,

    /// Character encoding for SKK dictionaries
    #[arg(long, value_enum, default_value_t = ime::SkkEncoding::Utf8)]
    encoding: ime::SkkEncoding,

    /// Prefix prepended to exported readings
    #[arg(long, default_value = "")]
    prefix: String,

    /// Omit '[honji] ' prefix from exported comment fields
    #[arg(long)]
    no_comment_prefix: bool,

    /// Emit 'サジェストのみ' as the part of speech (Google / Mozc)
    #[arg(long)]
    suggest_only: bool,

    /// Optional configuration file path
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Write output atomically to PATH instead of stdout
    #[arg(long, value_name = "PATH")]
    output: Option<PathBuf>,
}

#[derive(Args)]
struct LspArgs {
    /// Allow source.fixAll / quickfix from extra_dictionaries discovered in honji.toml
    #[arg(long, default_value_t = false)]
    trust_extra_dictionaries: bool,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => err.exit(),
    };

    let github_stderr = matches!(&cli.command, Commands::Check(a) if a.format == OutputFormat::Github);

    match dispatch(cli) {
        Ok(code) => code,
        Err(err) => {
            print_stderr_error(&err, github_stderr);
            ExitCode::from(2)
        }
    }
}

fn dispatch(cli: Cli) -> Result<ExitCode, CliError> {
    let limits = ResourceLimits::default();
    match cli.command {
        Commands::Check(args) => run_check(args, &limits),
        Commands::Rules(args) => match args.command {
            RulesCommands::List(list_args) => run_rules_list(list_args, &limits),
            RulesCommands::Explain(explain_args) => run_rules_explain(&explain_args.rule_id),
        },
        Commands::Dict(args) => match args.command {
            DictCommands::Validate(val_args) => run_dict_validate(&val_args, &limits),
        },
        Commands::Export(args) => match args.command {
            ExportCommands::Ime(ime_args) => run_export_ime_cmd(ime_args, &limits),
        },
        Commands::Lsp(lsp_args) => lsp::run_lsp(lsp_args.trust_extra_dictionaries),
    }
}

fn validate_check_args(args: &CheckArgs) -> Result<bool, CliError> {
    if args.fix && args.diff {
        return Err(CliError::Args(
            "--fix and --diff cannot be used together".to_owned(),
        ));
    }
    if (args.unsafe_fixes || args.trust_extra_dictionaries) && !args.fix && !args.diff {
        return Err(CliError::Args(
            "--unsafe-fixes and --trust-extra-dictionaries require --fix or --diff".to_owned(),
        ));
    }
    if args.show_settings.is_some() && (args.fix || args.diff) {
        return Err(CliError::Args(
            "--show-settings cannot be combined with --fix or --diff".to_owned(),
        ));
    }
    if let Some(tiers) = &args.tier
        && tiers.is_empty()
    {
        return Err(CliError::Args(
            "--tier must specify at least one tier".to_owned(),
        ));
    }

    let has_stdin = args.paths.iter().any(|p| p == Path::new("-"));
    if has_stdin && args.paths.len() > 1 {
        return Err(CliError::Args(
            "stdin '-' cannot be mixed with file or directory paths".to_owned(),
        ));
    }

    if (args.diff || (args.fix && has_stdin))
        && matches!(
            args.format,
            OutputFormat::Json | OutputFormat::Sarif | OutputFormat::Github
        )
    {
        return Err(CliError::Args(
            "--format json, sarif, and github cannot be used with --diff or --fix -".to_owned(),
        ));
    }

    Ok(has_stdin)
}

fn run_check(args: CheckArgs, limits: &ResourceLimits) -> Result<ExitCode, CliError> {
    let has_stdin = validate_check_args(&args)?;

    if let Some(show_path) = &args.show_settings {
        return run_show_settings(show_path, &args, limits);
    }

    let overrides = CliOverrides::from_check_args(&args);
    let fix_mode = if args.unsafe_fixes {
        FixMode::IncludeUnsafe
    } else {
        FixMode::SafeOnly
    };
    let fail_on: Severity = args.fail_on.into();
    let github_stderr = args.format == OutputFormat::Github;
    let include_source_excerpt = args.format == OutputFormat::Pretty;

    if has_stdin {
        return run_check_stdin(&args, &overrides, fix_mode, fail_on, limits);
    }

    let bundle = builtin_bundle();
    let dictionary_version = bundle.dictionary_version.clone();
    let mut seen_warnings: HashSet<String> = HashSet::new();

    // Always validate explicit `--config` upfront, even when 0 target files are discovered.
    let mut cache = if let Some(cfg_path) = &args.config {
        let loaded = load_config_with_boundary(
            Path::new("."),
            None,
            Some(cfg_path),
            args.trust_extra_dictionaries,
            limits,
        )?;
        for w in &loaded.warnings {
            if seen_warnings.insert(w.clone()) {
                print_stderr_warning(w, github_stderr);
            }
        }
        EngineCache::new_explicit(bundle, loaded, overrides, *limits)?
    } else {
        EngineCache::new(bundle, args.trust_extra_dictionaries, overrides, *limits)
    };

    let inputs = if args.paths.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        args.paths.clone()
    };

    let discovery = discover_targets(&inputs, args.input_format.into(), args.no_ignore);
    let targets = discovery.targets;

    let mut all_entries: Vec<DiagnosticEntry> = Vec::new();
    let mut all_errors: Vec<ErrorRecord> = Vec::new();
    let mut rule_catalog: HashMap<String, RuleInfo> = HashMap::new();
    let mut summary = CheckSummary::default();
    let mut diff_chunks: Vec<String> = Vec::new();

    for failure in &discovery.failures {
        record_file_error(
            &mut all_errors,
            &mut summary,
            Some(&failure.display_path),
            &failure.error,
            github_stderr,
        );
    }

    let total_targets = targets.len();
    let skip_loop_for_discovery_failure = args.fix && !discovery.failures.is_empty();
    if skip_loop_for_discovery_failure {
        report_partial_fix_failure(0, summary.errors_count, total_targets);
    }

    if !skip_loop_for_discovery_failure {
        for (idx, target) in targets.iter().enumerate() {
            let ctx = match cache.get_or_load(
                &target.path,
                target.search_root.as_deref(),
                &mut seen_warnings,
                github_stderr,
            ) {
                Ok(ctx) => ctx,
                Err(err) => {
                    record_file_error(
                        &mut all_errors,
                        &mut summary,
                        Some(&target.display_path),
                        &err,
                        github_stderr,
                    );
                    if args.fix {
                        let unprocessed = total_targets.saturating_sub(idx + 1);
                        report_partial_fix_failure(
                            summary.files_modified,
                            summary.errors_count,
                            unprocessed,
                        );
                        break;
                    }
                    continue;
                }
            };

            if ctx.is_excluded(&target.canonical_key) {
                continue;
            }

            let outcome = match read_target_utf8(target, limits) {
                Ok(o) => o,
                Err(err) => {
                    record_file_error(
                        &mut all_errors,
                        &mut summary,
                        Some(&target.display_path),
                        &err,
                        github_stderr,
                    );
                    if args.fix {
                        let unprocessed = total_targets.saturating_sub(idx + 1);
                        report_partial_fix_failure(
                            summary.files_modified,
                            summary.errors_count,
                            unprocessed,
                        );
                        break;
                    }
                    continue;
                }
            };

            let (text, snapshot) = match outcome {
                ReadOutcome::SkipBinary => continue,
                ReadOutcome::Text { text, snapshot } => (text, snapshot),
            };

            summary.files_scanned += 1;
            for (k, v) in &ctx.rule_catalog {
                rule_catalog.entry(k.clone()).or_insert_with(|| v.clone());
            }

            let check_opts = CheckOptions {
                format: target.format,
                flavor: ctx.config.flavor,
                exclude_ranges: Vec::new(),
                allow_heading_autofix: ctx.config.heading_autofix,
            };

            let sarif_uri =
                workspace_relative_uri(&target.path, &ctx.workspace_root, &target.display_path);

            if args.fix {
                if let Err(err) =
                    verify_writable_target(&target.path, &ctx.workspace_root, Some(&snapshot))
                {
                    record_file_error(
                        &mut all_errors,
                        &mut summary,
                        Some(&target.display_path),
                        &err,
                        github_stderr,
                    );
                    let unprocessed = total_targets.saturating_sub(idx + 1);
                    report_partial_fix_failure(
                        summary.files_modified,
                        summary.errors_count,
                        unprocessed,
                    );
                    break;
                }

                match ctx.engine.fix(&text, &check_opts, fix_mode) {
                    Ok(fix_res) => {
                        if fix_res.edits_applied > 0 {
                            if let Err(err) = atomic_write_checked(
                                &target.path,
                                &ctx.workspace_root,
                                &snapshot,
                                fix_res.text.as_bytes(),
                            ) {
                                record_file_error(
                                    &mut all_errors,
                                    &mut summary,
                                    Some(&target.display_path),
                                    &err,
                                    github_stderr,
                                );
                                let unprocessed = total_targets.saturating_sub(idx + 1);
                                report_partial_fix_failure(
                                    summary.files_modified,
                                    summary.errors_count,
                                    unprocessed,
                                );
                                break;
                            }
                            summary.files_modified += 1;
                            summary.fixes_applied += fix_res.edits_applied;
                        }

                        let entries = build_diagnostic_entries(
                            &target.display_path,
                            &sarif_uri,
                            &fix_res.text,
                            &fix_res.remaining_diagnostics,
                            &ctx.verified_rule_ids,
                            include_source_excerpt,
                        );
                        all_entries.extend(entries);
                    }
                    Err(err) => {
                        let cli_err = CliError::Core(err);
                        record_file_error(
                            &mut all_errors,
                            &mut summary,
                            Some(&target.display_path),
                            &cli_err,
                            github_stderr,
                        );
                        let unprocessed = total_targets.saturating_sub(idx + 1);
                        report_partial_fix_failure(
                            summary.files_modified,
                            summary.errors_count,
                            unprocessed,
                        );
                        break;
                    }
                }
            } else if args.diff {
                match ctx.engine.fix(&text, &check_opts, fix_mode) {
                    Ok(fix_res) => {
                        if fix_res.edits_applied > 0 && fix_res.text != text {
                            diff_chunks.push(format_unified_diff(
                                &sarif_uri,
                                &text,
                                &fix_res.text,
                            ));
                        }
                    }
                    Err(err) => {
                        let cli_err = CliError::Core(err);
                        record_file_error(
                            &mut all_errors,
                            &mut summary,
                            Some(&target.display_path),
                            &cli_err,
                            github_stderr,
                        );
                    }
                }
            } else {
                match ctx.engine.check(&text, &check_opts) {
                    Ok(diags) => {
                        let entries = build_diagnostic_entries(
                            &target.display_path,
                            &sarif_uri,
                            &text,
                            &diags,
                            &ctx.verified_rule_ids,
                            include_source_excerpt,
                        );
                        all_entries.extend(entries);
                    }
                    Err(err) => {
                        let cli_err = CliError::Core(err);
                        record_file_error(
                            &mut all_errors,
                            &mut summary,
                            Some(&target.display_path),
                            &cli_err,
                            github_stderr,
                        );
                    }
                }
            }
        }
    }

    sort_entries(&mut all_entries);
    summary.diagnostics_count = all_entries.len();

    if args.diff {
        if summary.errors_count > 0 {
            return Ok(ExitCode::from(2));
        }
        if !diff_chunks.is_empty() {
            let mut stdout = std::io::stdout().lock();
            for chunk in &diff_chunks {
                write!(stdout, "{chunk}").map_err(|source| CliError::Io {
                    path: PathBuf::from("<stdout>"),
                    source,
                })?;
            }
            stdout.flush().map_err(|source| CliError::Io {
                path: PathBuf::from("<stdout>"),
                source,
            })?;
            return Ok(ExitCode::from(1));
        }
        return Ok(ExitCode::from(0));
    }

    if args.format == OutputFormat::Sarif && summary.errors_count > 0 {
        return Ok(ExitCode::from(2));
    }

    let rendered = format_diagnostics(
        args.format,
        &all_entries,
        &all_errors,
        &summary,
        &dictionary_version,
        &rule_catalog,
        args.fix,
    )?;

    if !rendered.is_empty() {
        let mut stdout = std::io::stdout().lock();
        stdout
            .write_all(rendered.as_bytes())
            .map_err(|source| CliError::Io {
                path: PathBuf::from("<stdout>"),
                source,
            })?;
        stdout.flush().map_err(|source| CliError::Io {
            path: PathBuf::from("<stdout>"),
            source,
        })?;
    }

    if summary.errors_count > 0 {
        return Ok(ExitCode::from(2));
    }

    let has_failing_diag = all_entries
        .iter()
        .any(|e| e.diagnostic.severity >= fail_on);
    Ok(ExitCode::from(u8::from(has_failing_diag)))
}

fn run_check_stdin(
    args: &CheckArgs,
    overrides: &CliOverrides,
    fix_mode: FixMode,
    fail_on: Severity,
    limits: &ResourceLimits,
) -> Result<ExitCode, CliError> {
    let mut buf = Vec::new();
    std::io::stdin()
        .take((limits.max_input_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|source| CliError::Io {
            path: PathBuf::from("-"),
            source,
        })?;
    if buf.len() > limits.max_input_bytes {
        return Err(HonjiError::LimitExceeded {
            kind: "max_input_bytes",
            limit: limits.max_input_bytes,
        }
        .into());
    }
    let text = String::from_utf8(buf).map_err(|err| CliError::InvalidUtf8 {
        path: PathBuf::from("-"),
        message: err.utf8_error().to_string(),
    })?;

    let target_for_cfg = args
        .stdin_filename
        .as_deref()
        .unwrap_or_else(|| Path::new("."));
    let cwd_boundary = std::env::current_dir().ok();
    let mut loaded = load_config_with_boundary(
        target_for_cfg,
        cwd_boundary.as_deref(),
        args.config.as_deref(),
        args.trust_extra_dictionaries,
        limits,
    )?;
    let github_stderr = args.format == OutputFormat::Github;
    let include_source_excerpt = args.format == OutputFormat::Pretty;

    for w in &loaded.warnings {
        print_stderr_warning(w, github_stderr);
    }
    overrides.apply(&mut loaded.config);

    let config_base_dir = loaded
        .config_path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| loaded.workspace_root.clone());
    let exclude_matcher = build_exclude_matcher(&config_base_dir, &loaded.config.exclude_paths)?;

    let bundle = builtin_bundle();
    let dictionary_version = bundle.dictionary_version.clone();
    let engine = CompiledEngine::from_bundle(
        bundle,
        loaded.config.clone(),
        &loaded.extra_dicts,
        *limits,
    )?;

    let (verified_rule_ids, rule_catalog) = build_rule_maps(&engine);
    let stdin_excluded = args.stdin_filename.as_deref().is_some_and(|p| {
        let resolved = resolve_virtual_path(p);
        exclude_matcher.as_ref().is_some_and(|m| {
            resolved.starts_with(m.path())
                && m.matched_path_or_any_parents(&resolved, false).is_ignore()
        })
    });

    if stdin_excluded {
        if args.fix {
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(text.as_bytes())
                .map_err(|source| CliError::Io {
                    path: PathBuf::from("<stdout>"),
                    source,
                })?;
            stdout.flush().map_err(|source| CliError::Io {
                path: PathBuf::from("<stdout>"),
                source,
            })?;
            return Ok(ExitCode::from(0));
        }
        if args.diff {
            return Ok(ExitCode::from(0));
        }
        let summary = CheckSummary::default();
        let rendered = format_diagnostics(
            args.format,
            &[],
            &[],
            &summary,
            &dictionary_version,
            &rule_catalog,
            false,
        )?;
        if !rendered.is_empty() {
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(rendered.as_bytes())
                .map_err(|source| CliError::Io {
                    path: PathBuf::from("<stdout>"),
                    source,
                })?;
            stdout.flush().map_err(|source| CliError::Io {
                path: PathBuf::from("<stdout>"),
                source,
            })?;
        }
        return Ok(ExitCode::from(0));
    }

    let input_format = resolve_stdin_format(args.input_format.into(), args.stdin_filename.as_deref());
    let display_path = args
        .stdin_filename
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "-".to_owned());
    let sarif_uri = args
        .stdin_filename
        .as_deref()
        .map(|p| workspace_relative_uri(p, &loaded.workspace_root, &display_path))
        .unwrap_or_else(|| "stdin".to_owned());

    let check_opts = CheckOptions {
        format: input_format,
        flavor: loaded.config.flavor,
        exclude_ranges: Vec::new(),
        allow_heading_autofix: loaded.config.heading_autofix,
    };

    if args.fix {
        let fix_res = engine.fix(&text, &check_opts, fix_mode)?;
        {
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(fix_res.text.as_bytes())
                .map_err(|source| CliError::Io {
                    path: PathBuf::from("<stdout>"),
                    source,
                })?;
            stdout.flush().map_err(|source| CliError::Io {
                path: PathBuf::from("<stdout>"),
                source,
            })?;
        }

        let mut entries = build_diagnostic_entries(
            &display_path,
            &sarif_uri,
            &fix_res.text,
            &fix_res.remaining_diagnostics,
            &verified_rule_ids,
            include_source_excerpt,
        );
        sort_entries(&mut entries);
        let summary = CheckSummary {
            files_scanned: 1,
            files_modified: usize::from(fix_res.edits_applied > 0),
            fixes_applied: fix_res.edits_applied,
            diagnostics_count: entries.len(),
            errors_count: 0,
        };
        if !entries.is_empty() {
            let stderr_text = match args.format {
                OutputFormat::Efm => format_diagnostics(
                    OutputFormat::Efm,
                    &entries,
                    &[],
                    &summary,
                    &dictionary_version,
                    &rule_catalog,
                    true,
                )?,
                _ => format_pretty_to_stderr(&entries, &summary),
            };
            eprint!("{stderr_text}");
        }
        let has_failing = entries.iter().any(|e| e.diagnostic.severity >= fail_on);
        return Ok(ExitCode::from(u8::from(has_failing)));
    }

    if args.diff {
        let fix_res = engine.fix(&text, &check_opts, fix_mode)?;
        if fix_res.edits_applied > 0 && fix_res.text != text {
            let diff = format_unified_diff(&display_path, &text, &fix_res.text);
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(diff.as_bytes())
                .map_err(|source| CliError::Io {
                    path: PathBuf::from("<stdout>"),
                    source,
                })?;
            stdout.flush().map_err(|source| CliError::Io {
                path: PathBuf::from("<stdout>"),
                source,
            })?;
            return Ok(ExitCode::from(1));
        }
        return Ok(ExitCode::from(0));
    }

    let diags = engine.check(&text, &check_opts)?;
    let mut entries = build_diagnostic_entries(
        &display_path,
        &sarif_uri,
        &text,
        &diags,
        &verified_rule_ids,
        include_source_excerpt,
    );
    sort_entries(&mut entries);
    let summary = CheckSummary {
        files_scanned: 1,
        files_modified: 0,
        fixes_applied: 0,
        diagnostics_count: entries.len(),
        errors_count: 0,
    };

    let rendered = format_diagnostics(
        args.format,
        &entries,
        &[],
        &summary,
        &dictionary_version,
        &rule_catalog,
        false,
    )?;
    if !rendered.is_empty() {
        let mut stdout = std::io::stdout().lock();
        stdout
            .write_all(rendered.as_bytes())
            .map_err(|source| CliError::Io {
                path: PathBuf::from("<stdout>"),
                source,
            })?;
        stdout.flush().map_err(|source| CliError::Io {
            path: PathBuf::from("<stdout>"),
            source,
        })?;
    }

    let has_failing = entries.iter().any(|e| e.diagnostic.severity >= fail_on);
    Ok(ExitCode::from(u8::from(has_failing)))
}

fn run_show_settings(
    show_path: &Path,
    args: &CheckArgs,
    limits: &ResourceLimits,
) -> Result<ExitCode, CliError> {
    let loaded = load_config_for_target(
        show_path,
        args.config.as_deref(),
        args.trust_extra_dictionaries,
        limits,
    )?;
    for w in &loaded.warnings {
        eprintln!("warning: {w}");
    }

    let file_cfg = loaded.config.clone();
    let mut effective = file_cfg.clone();
    let overrides = CliOverrides::from_check_args(args);
    overrides.apply(&mut effective);

    let engine = CompiledEngine::from_bundle(
        builtin_bundle(),
        effective.clone(),
        &loaded.extra_dicts,
        *limits,
    )?;

    let has_file = loaded.config_path.is_some();
    let origin_of = |cli_set: bool, file_differs_from_default: bool| -> &'static str {
        if cli_set {
            "cli"
        } else if has_file && file_differs_from_default {
            "config"
        } else if has_file {
            "config/default"
        } else {
            "default"
        }
    };

    let default_cfg = Config::default();
    let config_display = loaded
        .config_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<none (built-in defaults)>".to_owned());

    let profile_display = effective
        .profile
        .map(|p| p.as_str())
        .unwrap_or("conservative (default)");
    let profile_origin = if overrides.profile.is_some() {
        "cli"
    } else if file_cfg.profile.is_some() {
        "config"
    } else {
        "default"
    };

    let tiers_display = match &effective.enabled_tiers {
        Some(ts) => ts
            .iter()
            .map(|t| t.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        None => "<from profile>".to_owned(),
    };
    let tiers_origin = if overrides.tiers.is_some() {
        "cli"
    } else if file_cfg.enabled_tiers.is_some() {
        "config"
    } else {
        "default"
    };

    let glyph_origin = origin_of(
        overrides.glyph_profile.is_some(),
        file_cfg.glyph_profile != default_cfg.glyph_profile,
    );
    let flavor_origin = origin_of(
        overrides.flavor.is_some(),
        file_cfg.flavor != default_cfg.flavor,
    );
    let trust_origin = if args.trust_extra_dictionaries {
        "cli"
    } else {
        "default"
    };

    println!("target: {}", show_path.display());
    println!("workspace_root: {}", loaded.workspace_root.display());
    println!("config_file: {config_display}");
    println!("active_rules: {}", engine.rules().len());
    println!(
        "extra_dictionaries: {} ({})",
        loaded.extra_dicts.len(),
        if effective.extra_dictionaries.is_empty() {
            "<none>".to_owned()
        } else {
            effective.extra_dictionaries.join(", ")
        }
    );
    println!(
        "trust_extra_dictionaries: {} (origin: {trust_origin})",
        effective.trust_extra_dictionaries
    );
    println!("profile: {profile_display} (origin: {profile_origin})");
    println!("enabled_tiers: {tiers_display} (origin: {tiers_origin})");
    println!(
        "glyph_profile: {} (origin: {glyph_origin})",
        effective.glyph_profile.as_str()
    );
    println!("flavor: {:?} (origin: {flavor_origin})", effective.flavor);
    println!("quote_policy: {:?}", effective.quote_policy);
    println!(
        "heading_autofix: {}",
        effective
            .heading_autofix
            .map_or_else(|| "auto".to_owned(), |v| v.to_string())
    );
    println!("disabled_rules: {:?}", effective.disabled_rules);
    println!("ignore_patterns: {:?}", effective.ignore_patterns);
    println!("exclude_paths: {:?}", effective.exclude_paths);
    println!(
        "severity: tier1={}, tier2={}, tier3={}",
        effective.severity.tier1.as_str(),
        effective.severity.tier2.as_str(),
        effective.severity.tier3.as_str()
    );

    Ok(ExitCode::from(0))
}

fn run_rules_list(args: RulesListArgs, limits: &ResourceLimits) -> Result<ExitCode, CliError> {
    if let Some(tiers) = &args.tier
        && tiers.is_empty()
    {
        return Err(CliError::Args(
            "--tier must specify at least one tier".to_owned(),
        ));
    }

    let mut config = Config::default();
    let profile = args.profile.map(Into::into);
    let tiers: Option<Vec<Tier>> = args
        .tier
        .map(|ts| ts.into_iter().map(Into::into).collect());
    apply_cli_overrides(&mut config, profile, tiers.as_deref(), None, None);

    let engine = CompiledEngine::from_bundle(builtin_bundle(), config, &[], *limits)?;
    let rules = engine.rules();

    match args.format {
        RulesListFormat::Json => {
            let out = serde_json::to_string_pretty(&rules)
                .map_err(|e| CliError::Args(format!("failed to serialize rules JSON: {e}")))?;
            println!("{out}");
        }
        RulesListFormat::Table => {
            println!(
                "{:<24} {:<6} {:<18} {:<8} {:<8} {:<12} SUGGESTIONS",
                "ID", "TIER", "ORIGIN", "FIX", "POS", "PATTERN"
            );
            for rule in &rules {
                let suggs = rule
                    .suggestions
                    .iter()
                    .map(|s| s.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" / ");
                println!(
                    "{:<24} {:<6} {:<18} {:<8} {:<8} {:<12} {}",
                    rule.id,
                    rule.tier.as_str(),
                    rule.origin.as_str(),
                    rule.fix.as_str(),
                    rule.pos.as_str(),
                    rule.pattern,
                    suggs
                );
            }
        }
    }

    Ok(ExitCode::from(0))
}

fn run_rules_explain(rule_id: &str) -> Result<ExitCode, CliError> {
    let bundle = builtin_bundle();

    for dict in &bundle.dictionaries {
        if let Some(rule) = dict.rules.iter().find(|r| r.id == rule_id) {
            println!("ID: {}", rule.id);
            println!("Tier: {}", dict.meta.tier.as_str());
            println!("Origin: {}", rule.origin.as_str());
            println!("Fix: {}", rule.fix.as_str());
            println!("POS: {}", rule.pos.as_str());
            if let Some(conj) = &rule.conj {
                println!("Conjugation: {conj:?}");
            }
            println!("Pattern: {}", rule.pattern);
            println!("Suggestions:");
            for s in &rule.suggestions {
                let readings = s.resolved_readings().join(", ");
                let mut line = format!("  - {}", s.text);
                if !readings.is_empty() {
                    line.push_str(&format!(" [{readings}]"));
                }
                if let Some(gloss) = &s.gloss {
                    line.push_str(&format!(" ({gloss})"));
                }
                println!("{line}");
            }
            if !rule.preceded_by.is_empty() {
                println!("Preceded by: {}", rule.preceded_by.join(", "));
            }
            if !rule.not_preceded_by.is_empty() {
                println!("Not preceded by: {}", rule.not_preceded_by.join(", "));
            }
            if !rule.followed_by.is_empty() {
                println!("Followed by: {}", rule.followed_by.join(", "));
            }
            if !rule.not_followed_by.is_empty() {
                println!("Not followed by: {}", rule.not_followed_by.join(", "));
            }
            if !rule.exclude.is_empty() {
                println!("Exclude: {}", rule.exclude.join(", "));
            }
            println!("Note status: {:?}", rule.note_status);
            println!("Note: {}", rule.note);
            if !rule.sources.is_empty() {
                println!("Sources:");
                for src in &rule.sources {
                    println!("  - {src}");
                }
            }
            if !rule.tests.hit.is_empty() {
                println!("Hit tests:");
                for [input, expected] in &rule.tests.hit {
                    println!("  - `{input}` -> `{expected}`");
                }
            }
            if !rule.tests.pass.is_empty() {
                println!("Pass tests:");
                for input in &rule.tests.pass {
                    println!("  - `{input}`");
                }
            }
            return Ok(ExitCode::from(0));
        }

        if let Some(dep) = dict.deprecated.iter().find(|d| d.id == rule_id) {
            println!("ID: {}", dep.id);
            println!("Status: deprecated");
            println!("Deprecated since: {}", dep.deprecated_since);
            if let Some(rep) = &dep.replaced_by {
                println!("Replaced by: {rep}");
            }
            println!("Reason: {}", dep.reason);
            return Ok(ExitCode::from(0));
        }
    }

    Err(CliError::Args(format!("unknown rule ID `{rule_id}`")))
}

fn run_dict_validate(
    args: &DictValidateArgs,
    limits: &ResourceLimits,
) -> Result<ExitCode, CliError> {
    let bundle = builtin_bundle();
    let mut extra_dicts: Vec<DictionaryFile> = Vec::new();

    for path in &args.dict_paths {
        let meta = std::fs::metadata(path).map_err(|source| CliError::Io {
            path: path.clone(),
            source,
        })?;
        if !meta.file_type().is_file() {
            return Err(CliError::Args(format!(
                "dictionary path `{}` is not a regular file",
                path.display()
            )));
        }
        let raw = read_bounded_utf8_file(path, limits.max_dictionary_bytes, "max_dictionary_bytes")?;
        let dict = parse_dictionary_file(path, &raw)?;
        extra_dicts.push(dict);
    }

    let report = validate_bundle(&bundle, &extra_dicts);
    for issue in &report.issues {
        let sev = match issue.severity {
            honji_core::ValidationSeverity::Error => "error",
            honji_core::ValidationSeverity::Warning => "warning",
        };
        let rule_part = issue
            .rule_id
            .as_deref()
            .map(|id| format!("[{id}] "))
            .unwrap_or_default();
        eprintln!("{sev}({}): {rule_part}{}", issue.check, issue.message);
    }

    println!(
        "validated {} built-in dictionary(ies) and {} external dictionary(ies): {} error(s), {} warning(s)",
        bundle.dictionaries.len(),
        extra_dicts.len(),
        report.error_count(),
        report.warning_count()
    );

    if report.has_errors() {
        Ok(ExitCode::from(1))
    } else {
        Ok(ExitCode::from(0))
    }
}

fn run_export_ime_cmd(args: ExportImeArgs, limits: &ResourceLimits) -> Result<ExitCode, CliError> {
    if let Some(tiers) = &args.tier
        && tiers.is_empty()
    {
        return Err(CliError::Args(
            "--tier must specify at least one tier".to_owned(),
        ));
    }

    let (mut config, extra_dicts) = if let Some(cfg_path) = &args.config {
        let loaded = load_config_for_target(Path::new("."), Some(cfg_path), false, limits)?;
        for w in &loaded.warnings {
            eprintln!("warning: {w}");
        }
        (loaded.config, loaded.extra_dicts)
    } else {
        (Config::default(), Vec::new())
    };

    let profile = args.profile.map(Into::into);
    let tiers: Option<Vec<Tier>> = args
        .tier
        .map(|ts| ts.into_iter().map(Into::into).collect());
    let glyph_profile = args.glyph_profile.map(Into::into);
    apply_cli_overrides(&mut config, profile, tiers.as_deref(), glyph_profile, None);

    let opts = ime::ExportImeOptions {
        target: args.target,
        encoding: args.encoding,
        prefix: args.prefix,
        no_comment_prefix: args.no_comment_prefix,
        suggest_only: args.suggest_only,
        output: args.output,
    };

    let warnings = ime::run_export_ime(&builtin_bundle(), &config, &extra_dicts, &opts, limits)?;
    for w in warnings {
        eprintln!("warning: {w}");
    }

    Ok(ExitCode::from(0))
}

#[derive(Clone)]
struct CliOverrides {
    profile: Option<Profile>,
    tiers: Option<Vec<Tier>>,
    glyph_profile: Option<GlyphProfile>,
    flavor: Option<MarkdownFlavor>,
}

impl CliOverrides {
    fn from_check_args(args: &CheckArgs) -> Self {
        Self {
            profile: args.profile.map(Into::into),
            tiers: args
                .tier
                .as_ref()
                .map(|ts| ts.iter().copied().map(Into::into).collect()),
            glyph_profile: args.glyph_profile.map(Into::into),
            flavor: args.flavor.map(Into::into),
        }
    }

    fn apply(&self, config: &mut Config) {
        apply_cli_overrides(
            config,
            self.profile,
            self.tiers.as_deref(),
            self.glyph_profile,
            self.flavor,
        );
    }
}

struct CachedContext {
    config: Config,
    workspace_root: PathBuf,
    engine: Arc<CompiledEngine>,
    exclude_matcher: Option<Gitignore>,
    verified_rule_ids: HashSet<String>,
    rule_catalog: HashMap<String, RuleInfo>,
}

impl CachedContext {
    fn is_excluded(&self, canonical_file: &Path) -> bool {
        let Some(matcher) = &self.exclude_matcher else {
            return false;
        };
        if !canonical_file.starts_with(matcher.path()) {
            return false;
        }
        matcher
            .matched_path_or_any_parents(canonical_file, false)
            .is_ignore()
    }
}

struct ExplicitBundle {
    config: Config,
    config_path: Option<PathBuf>,
    engine: Arc<CompiledEngine>,
    exclude_matcher: Option<Gitignore>,
    verified_rule_ids: HashSet<String>,
    rule_catalog: HashMap<String, RuleInfo>,
}

struct EngineCache {
    bundle: BuiltinBundle,
    explicit: Option<ExplicitBundle>,
    trust_extra_dictionaries: bool,
    overrides: CliOverrides,
    limits: ResourceLimits,
    loaded_by_dir: HashMap<(PathBuf, Option<PathBuf>), LoadedConfig>,
    contexts: HashMap<(Option<PathBuf>, PathBuf), CachedContext>,
}

impl EngineCache {
    fn new(
        bundle: BuiltinBundle,
        trust_extra_dictionaries: bool,
        overrides: CliOverrides,
        limits: ResourceLimits,
    ) -> Self {
        Self {
            bundle,
            explicit: None,
            trust_extra_dictionaries,
            overrides,
            limits,
            loaded_by_dir: HashMap::new(),
            contexts: HashMap::new(),
        }
    }

    fn new_explicit(
        bundle: BuiltinBundle,
        loaded: LoadedConfig,
        overrides: CliOverrides,
        limits: ResourceLimits,
    ) -> Result<Self, CliError> {
        let mut config = loaded.config;
        overrides.apply(&mut config);
        let config_base_dir = loaded
            .config_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| loaded.workspace_root.clone());
        let exclude_matcher = build_exclude_matcher(&config_base_dir, &config.exclude_paths)?;
        let engine = Arc::new(CompiledEngine::from_bundle(
            bundle.clone(),
            config.clone(),
            &loaded.extra_dicts,
            limits,
        )?);
        let (verified_rule_ids, rule_catalog) = build_rule_maps(&engine);

        Ok(Self {
            bundle,
            explicit: Some(ExplicitBundle {
                config,
                config_path: loaded.config_path,
                engine,
                exclude_matcher,
                verified_rule_ids,
                rule_catalog,
            }),
            trust_extra_dictionaries: false,
            overrides,
            limits,
            loaded_by_dir: HashMap::new(),
            contexts: HashMap::new(),
        })
    }

    fn get_or_load(
        &mut self,
        target_path: &Path,
        search_root: Option<&Path>,
        seen_warnings: &mut HashSet<String>,
        github_stderr: bool,
    ) -> Result<&CachedContext, CliError> {
        if let Some(exp) = &self.explicit {
            let workspace_root = discover_workspace_root_with_boundary(target_path, search_root);
            let ctx_key = (exp.config_path.clone(), workspace_root.clone());
            if !self.contexts.contains_key(&ctx_key) {
                self.contexts.insert(
                    ctx_key.clone(),
                    CachedContext {
                        config: exp.config.clone(),
                        workspace_root,
                        engine: Arc::clone(&exp.engine),
                        exclude_matcher: exp.exclude_matcher.clone(),
                        verified_rule_ids: exp.verified_rule_ids.clone(),
                        rule_catalog: exp.rule_catalog.clone(),
                    },
                );
            }
            return Ok(&self.contexts[&ctx_key]);
        }

        let dir_key = (
            nearest_existing_dir(target_path),
            search_root.map(Path::to_path_buf),
        );

        if !self.loaded_by_dir.contains_key(&dir_key) {
            let loaded = load_config_with_boundary(
                target_path,
                search_root,
                None,
                self.trust_extra_dictionaries,
                &self.limits,
            )?;
            for w in &loaded.warnings {
                if seen_warnings.insert(w.clone()) {
                    print_stderr_warning(w, github_stderr);
                }
            }
            self.loaded_by_dir.insert(dir_key.clone(), loaded);
        }

        let loaded = &self.loaded_by_dir[&dir_key];
        let ctx_key = (loaded.config_path.clone(), loaded.workspace_root.clone());

        if !self.contexts.contains_key(&ctx_key) {
            let mut config = loaded.config.clone();
            self.overrides.apply(&mut config);

            let config_base_dir = loaded
                .config_path
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .unwrap_or_else(|| loaded.workspace_root.clone());
            let exclude_matcher = build_exclude_matcher(&config_base_dir, &config.exclude_paths)?;

            let engine = Arc::new(CompiledEngine::from_bundle(
                self.bundle.clone(),
                config.clone(),
                &loaded.extra_dicts,
                self.limits,
            )?);
            let (verified_rule_ids, rule_catalog) = build_rule_maps(&engine);

            self.contexts.insert(
                ctx_key.clone(),
                CachedContext {
                    config,
                    workspace_root: loaded.workspace_root.clone(),
                    engine,
                    exclude_matcher,
                    verified_rule_ids,
                    rule_catalog,
                },
            );
        }

        Ok(&self.contexts[&ctx_key])
    }
}

fn build_rule_maps(engine: &CompiledEngine) -> (HashSet<String>, HashMap<String, RuleInfo>) {
    let mut verified = HashSet::new();
    let mut catalog = HashMap::new();
    for info in engine.rules() {
        if info.note_status == honji_core::NoteStatus::Verified {
            verified.insert(info.id.clone());
        }
        catalog.insert(info.id.clone(), info);
    }
    (verified, catalog)
}

fn print_stderr_error(err: &CliError, github_stderr: bool) {
    let msg = err.to_string();
    if github_stderr {
        eprintln!("error: {}", escape_github_error(&msg));
    } else {
        eprintln!("error: {msg}");
    }
}

fn print_stderr_warning(warning: &str, github_stderr: bool) {
    if github_stderr {
        eprintln!("warning: {}", escape_github_error(warning));
    } else {
        eprintln!("warning: {warning}");
    }
}

fn record_file_error(
    errors: &mut Vec<ErrorRecord>,
    summary: &mut CheckSummary,
    path: Option<&str>,
    err: &CliError,
    github_stderr: bool,
) {
    print_stderr_error(err, github_stderr);
    summary.errors_count += 1;
    errors.push(ErrorRecord {
        path: path.map(ToOwned::to_owned),
        code: Some(error_code_name(err).to_owned()),
        message: err.to_string(),
    });
}

fn report_partial_fix_failure(updated: usize, failed: usize, unprocessed: usize) {
    eprintln!(
        "fix aborted: updated {updated} file(s), failed {failed} file(s), unprocessed {unprocessed} file(s)"
    );
}

const fn error_code_name(err: &CliError) -> &'static str {
    match err {
        CliError::Core(_) => "core_error",
        CliError::Args(_) => "invalid_args",
        CliError::Config { .. } => "config_error",
        CliError::TrustBoundary(_) => "trust_boundary",
        CliError::Io { .. } => "io_error",
        CliError::ConcurrentModification { .. } => "concurrent_modification",
        CliError::UnsafeTarget { .. } => "unsafe_target",
        CliError::InvalidUtf8 { .. } => "invalid_utf8",
        CliError::ImeExport(_) => "ime_export",
        CliError::Lsp(_) => "lsp_error",
    }
}
