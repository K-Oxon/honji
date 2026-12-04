use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use honji_core::{
    BuiltinBundle, Config, DictionaryFile, GlyphProfile, HonjiError, LineIndex, MarkdownFlavor,
    Profile, ResourceLimits, Tier, builtin_bundle,
};
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::error::CliError;

/// Resolved configuration, extra dictionaries, provenance, and warnings for a target.
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub config: Config,
    pub extra_dicts: Vec<DictionaryFile>,
    pub config_path: Option<PathBuf>,
    pub workspace_root: PathBuf,
    pub warnings: Vec<String>,
}

/// Discovers the workspace boundary for `start`.
///
/// Inside a Git repository (including worktrees where `.git` is a file), returns
/// the canonical worktree root directory. Outside Git, returns the canonical
/// starting directory (or nearest existing ancestor directory for file/virtual paths).
#[must_use]
pub fn discover_workspace_root(start: &Path) -> PathBuf {
    let abs = absolutize_path(start);
    let search_dir = nearest_existing_dir(&abs);
    let canon_dir = canonicalize_or_lexical(&search_dir);

    for ancestor in canon_dir.ancestors() {
        let git_marker = ancestor.join(".git");
        if fs::symlink_metadata(&git_marker).is_ok() {
            return ancestor.to_path_buf();
        }
    }

    canon_dir
}

/// Loads and validates `honji.toml` (or explicit `--config`) and any `extra_dictionaries`
/// for `target_path`, enforcing workspace trust boundaries and resource limits.
pub fn load_config_for_target(
    target_path: &Path,
    explicit_config: Option<&Path>,
    trust_extra_dictionaries: bool,
    limits: &ResourceLimits,
) -> Result<LoadedConfig, CliError> {
    let workspace_root = discover_workspace_root(target_path);

    let (config_path, mut config, is_auto_discovered) = match explicit_config {
        Some(path) => {
            let abs = absolutize_path(path);
            let meta = fs::symlink_metadata(&abs).map_err(|source| CliError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            if meta.file_type().is_symlink() {
                let target_meta = fs::metadata(&abs).map_err(|source| CliError::Io {
                    path: path.to_path_buf(),
                    source,
                })?;
                if !target_meta.file_type().is_file() {
                    return Err(CliError::Config {
                        path: path.to_path_buf(),
                        message: "configuration path must point to a regular file".to_owned(),
                    });
                }
            } else if !meta.file_type().is_file() {
                return Err(CliError::Config {
                    path: path.to_path_buf(),
                    message: "configuration path must be a regular file".to_owned(),
                });
            }
            let raw = read_bounded_utf8_file(&abs, limits.max_dictionary_bytes, "max_dictionary_bytes")?;
            let cfg = parse_config_str(&abs, &raw)?;
            (Some(canonicalize_or_lexical(&abs)), cfg, false)
        }
        None => {
            let abs_target = absolutize_path(target_path);
            let start_dir = canonicalize_or_lexical(&nearest_existing_dir(&abs_target));
            let mut found: Option<PathBuf> = None;

            if start_dir.starts_with(&workspace_root) {
                for dir in start_dir.ancestors() {
                    if !dir.starts_with(&workspace_root) {
                        break;
                    }
                    let candidate = dir.join("honji.toml");
                    match fs::symlink_metadata(&candidate) {
                        Ok(meta) => {
                            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                                return Err(CliError::TrustBoundary(format!(
                                    "auto-discovered configuration `{}` must be a regular non-symlink file",
                                    candidate.display()
                                )));
                            }
                            found = Some(candidate);
                            break;
                        }
                        Err(e) if e.kind() == ErrorKind::NotFound => {}
                        Err(source) => {
                            return Err(CliError::Io {
                                path: candidate,
                                source,
                            });
                        }
                    }
                    if dir == workspace_root {
                        break;
                    }
                }
            }

            match found {
                Some(cfg_path) => {
                    let raw = read_bounded_utf8_file(
                        &cfg_path,
                        limits.max_dictionary_bytes,
                        "max_dictionary_bytes",
                    )?;
                    let cfg = parse_config_str(&cfg_path, &raw)?;
                    (Some(cfg_path), cfg, true)
                }
                None => (None, Config::default(), false),
            }
        }
    };

    // Trust for extra dictionaries must only come from the caller / CLI, never from config files.
    config.trust_extra_dictionaries = trust_extra_dictionaries;

    if config.extra_dictionaries.len() > limits.max_extra_dictionaries {
        return Err(HonjiError::LimitExceeded {
            kind: "max_extra_dictionaries",
            limit: limits.max_extra_dictionaries,
        }
        .into());
    }

    let config_base_dir = config_path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| workspace_root.clone());

    let mut extra_dicts = Vec::with_capacity(config.extra_dictionaries.len());
    let mut total_extra_bytes = 0usize;

    for raw_rel in &config.extra_dictionaries {
        let dict_path = if is_auto_discovered {
            resolve_confined_extra_dict(&config_base_dir, &workspace_root, raw_rel)?
        } else {
            resolve_explicit_extra_dict(&config_base_dir, raw_rel)?
        };

        let raw = read_bounded_utf8_file(
            &dict_path,
            limits.max_dictionary_bytes,
            "max_dictionary_bytes",
        )?;
        total_extra_bytes = total_extra_bytes.saturating_add(raw.len());
        if total_extra_bytes > limits.max_total_extra_dictionary_bytes {
            return Err(HonjiError::LimitExceeded {
                kind: "max_total_extra_dictionary_bytes",
                limit: limits.max_total_extra_dictionary_bytes,
            }
            .into());
        }

        let dict = parse_dictionary_file(&dict_path, &raw)?;
        extra_dicts.push(dict);
    }

    // Validate exclude_paths globs eagerly so invalid globs fail fast with exit 2.
    let _ = build_exclude_matcher(&config_base_dir, &config.exclude_paths)?;

    let bundle = builtin_bundle();
    let warnings = validate_disabled_rules(&bundle, &extra_dicts, &config, config_path.as_deref())?;

    Ok(LoadedConfig {
        config,
        extra_dicts,
        config_path,
        workspace_root,
        warnings,
    })
}

/// Applies CLI override flags onto a loaded `Config`.
///
/// Precedence: `CLI flags > honji.toml > built-in defaults`.
pub fn apply_cli_overrides(
    config: &mut Config,
    profile: Option<Profile>,
    tiers: Option<&[Tier]>,
    glyph_profile: Option<GlyphProfile>,
    flavor: Option<MarkdownFlavor>,
) {
    if let Some(p) = profile {
        config.profile = Some(p);
        if tiers.is_none() {
            config.enabled_tiers = None;
        }
    }
    if let Some(t) = tiers {
        config.enabled_tiers = Some(t.to_vec());
    }
    if let Some(g) = glyph_profile {
        config.glyph_profile = g;
    }
    if let Some(f) = flavor {
        config.flavor = f;
    }
}

/// Reads a UTF-8 text file while enforcing a byte size limit and rejecting NUL/invalid UTF-8.
pub fn read_bounded_utf8_file(
    path: &Path,
    max_bytes: usize,
    limit_kind: &'static str,
) -> Result<String, CliError> {
    let meta = fs::metadata(path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if meta.len() > max_bytes as u64 {
        return Err(HonjiError::LimitExceeded {
            kind: limit_kind,
            limit: max_bytes,
        }
        .into());
    }
    let bytes = fs::read(path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if bytes.len() > max_bytes {
        return Err(HonjiError::LimitExceeded {
            kind: limit_kind,
            limit: max_bytes,
        }
        .into());
    }
    String::from_utf8(bytes).map_err(|err| CliError::InvalidUtf8 {
        path: path.to_path_buf(),
        message: err.utf8_error().to_string(),
    })
}

/// Parses a dictionary TOML or JSON file without leaking raw file contents on parse failure.
pub fn parse_dictionary_file(path: &Path, raw: &str) -> Result<DictionaryFile, CliError> {
    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));

    let dict: DictionaryFile = if is_json {
        honji_core::parse_dictionary_json(raw)?
    } else {
        let parsed: DictionaryFile = toml::from_str(raw).map_err(|err| CliError::Config {
            path: path.to_path_buf(),
            message: format!("invalid dictionary TOML {}", format_toml_error(raw, &err)),
        })?;
        if parsed.schema_version != 1 {
            return Err(CliError::Config {
                path: path.to_path_buf(),
                message: format!(
                    "unsupported dictionary schema_version {}; expected 1",
                    parsed.schema_version
                ),
            });
        }
        parsed
    };

    Ok(dict)
}

/// Builds a `Gitignore`-compatible matcher for `exclude_paths` anchored at `base_dir`.
pub fn build_exclude_matcher(
    base_dir: &Path,
    exclude_paths: &[String],
) -> Result<Option<Gitignore>, CliError> {
    if exclude_paths.is_empty() {
        return Ok(None);
    }
    let mut builder = GitignoreBuilder::new(base_dir);
    for pat in exclude_paths {
        if pat.trim().is_empty() {
            return Err(CliError::Config {
                path: base_dir.join("honji.toml"),
                message: "exclude_paths must not contain empty patterns".to_owned(),
            });
        }
        builder.add_line(None, pat).map_err(|err| CliError::Config {
            path: base_dir.join("honji.toml"),
            message: format!("invalid exclude_paths glob `{pat}`: {err}"),
        })?;
    }
    let matcher = builder.build().map_err(|err| CliError::Config {
        path: base_dir.join("honji.toml"),
        message: format!("failed to compile exclude_paths: {err}"),
    })?;
    Ok(Some(matcher))
}

fn parse_config_str(path: &Path, raw: &str) -> Result<Config, CliError> {
    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));

    let config: Config = if is_json {
        serde_json::from_str(raw).map_err(|err| CliError::Config {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?
    } else {
        toml::from_str(raw).map_err(|err| CliError::Config {
            path: path.to_path_buf(),
            message: format_toml_error(raw, &err),
        })?
    };

    if let Some(version) = config.schema_version
        && version != 1
    {
        return Err(CliError::Config {
            path: path.to_path_buf(),
            message: format!("unsupported schema_version {version}; expected 1"),
        });
    }

    Ok(config)
}

fn format_toml_error(raw: &str, err: &toml::de::Error) -> String {
    match err.span() {
        Some(span) => {
            let (line, col) = LineIndex::new(raw).char_pos(span.start);
            format!("at line {line}, column {col}: {}", err.message())
        }
        None => err.message().to_owned(),
    }
}

fn resolve_confined_extra_dict(
    base_dir: &Path,
    workspace_root: &Path,
    raw_rel: &str,
) -> Result<PathBuf, CliError> {
    if raw_rel.is_empty() {
        return Err(CliError::TrustBoundary(
            "extra_dictionaries must not contain empty paths".to_owned(),
        ));
    }

    let rel = Path::new(raw_rel);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
    {
        return Err(CliError::TrustBoundary(format!(
            "extra_dictionaries entry `{raw_rel}` must be a relative path within the workspace"
        )));
    }

    let joined = base_dir.join(rel);
    let normalized = lexical_normalize(&joined);
    if !normalized.starts_with(workspace_root) {
        return Err(CliError::TrustBoundary(format!(
            "extra_dictionaries entry `{raw_rel}` escapes workspace boundary `{}`",
            workspace_root.display()
        )));
    }

    let rel_from_ws = normalized
        .strip_prefix(workspace_root)
        .map_err(|_| CliError::TrustBoundary(format!("path `{raw_rel}` escapes workspace root")))?;
    if rel_from_ws.as_os_str().is_empty() {
        return Err(CliError::TrustBoundary(format!(
            "extra_dictionaries entry `{raw_rel}` must refer to a file"
        )));
    }

    let mut cur = workspace_root.to_path_buf();
    let components: Vec<_> = rel_from_ws.components().collect();
    for (idx, comp) in components.iter().enumerate() {
        cur.push(comp.as_os_str());
        let meta = fs::symlink_metadata(&cur).map_err(|source| CliError::Io {
            path: cur.clone(),
            source,
        })?;
        if meta.file_type().is_symlink() {
            return Err(CliError::TrustBoundary(format!(
                "extra_dictionaries path `{}` traverses a symbolic link",
                cur.display()
            )));
        }
        let is_last = idx + 1 == components.len();
        if is_last && !meta.file_type().is_file() {
            return Err(CliError::TrustBoundary(format!(
                "extra_dictionaries entry `{}` must be a regular file",
                cur.display()
            )));
        }
    }

    let canon = fs::canonicalize(&cur).map_err(|source| CliError::Io {
        path: cur.clone(),
        source,
    })?;
    if !canon.starts_with(workspace_root) {
        return Err(CliError::TrustBoundary(format!(
            "extra_dictionaries entry `{raw_rel}` resolves outside workspace boundary"
        )));
    }

    Ok(canon)
}

fn resolve_explicit_extra_dict(base_dir: &Path, raw_rel: &str) -> Result<PathBuf, CliError> {
    if raw_rel.is_empty() {
        return Err(CliError::TrustBoundary(
            "extra_dictionaries must not contain empty paths".to_owned(),
        ));
    }

    let candidate = lexical_normalize(&base_dir.join(raw_rel));
    let meta = fs::symlink_metadata(&candidate).map_err(|source| CliError::Io {
        path: candidate.clone(),
        source,
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(CliError::TrustBoundary(format!(
            "extra_dictionaries entry `{}` must be a regular non-symlink file",
            candidate.display()
        )));
    }

    Ok(candidate)
}

fn validate_disabled_rules(
    bundle: &BuiltinBundle,
    extra_dicts: &[DictionaryFile],
    config: &Config,
    config_path: Option<&Path>,
) -> Result<Vec<String>, CliError> {
    let mut active_ids: HashSet<&str> = HashSet::new();
    let mut deprecated_map: HashMap<&str, Option<&str>> = HashMap::new();

    for dict in bundle.dictionaries.iter().chain(extra_dicts.iter()) {
        for rule in &dict.rules {
            active_ids.insert(rule.id.as_str());
        }
        for dep in &dict.deprecated {
            deprecated_map.insert(dep.id.as_str(), dep.replaced_by.as_deref());
        }
    }

    let mut warnings = Vec::new();
    let cfg_display = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("honji.toml"));

    for id in &config.disabled_rules {
        if active_ids.contains(id.as_str()) {
            continue;
        }
        if let Some(replaced_by) = deprecated_map.get(id.as_str()) {
            match replaced_by {
                Some(replacement) => warnings.push(format!(
                    "{}: `disabled_rules` references deprecated rule `{id}`; migrate to `{replacement}`",
                    cfg_display.display()
                )),
                None => warnings.push(format!(
                    "{}: `disabled_rules` references deprecated rule `{id}` (removed)",
                    cfg_display.display()
                )),
            }
        } else {
            return Err(CliError::Config {
                path: cfg_display,
                message: format!("unknown rule ID `{id}` in `disabled_rules`"),
            });
        }
    }

    Ok(warnings)
}

pub(crate) fn absolutize_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        lexical_normalize(path)
    } else {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        lexical_normalize(&cwd.join(path))
    }
}

pub(crate) fn canonicalize_or_lexical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| lexical_normalize(path))
}

pub(crate) fn nearest_existing_dir(abs_path: &Path) -> PathBuf {
    if let Ok(meta) = fs::symlink_metadata(abs_path) {
        if meta.file_type().is_dir() {
            return abs_path.to_path_buf();
        }
        if let Some(parent) = abs_path.parent() {
            return nearest_existing_dir(parent);
        }
    }
    for ancestor in abs_path.ancestors().skip(1) {
        if let Ok(meta) = fs::symlink_metadata(ancestor)
            && meta.file_type().is_dir()
        {
            return ancestor.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub(crate) fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}
