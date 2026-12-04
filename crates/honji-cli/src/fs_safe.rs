use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use honji_core::{FormatMode, HonjiError, ResourceLimits};
use ignore::WalkBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::config::{absolutize_path, canonicalize_or_lexical, discover_workspace_root};
use crate::error::CliError;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Input format selection passed from CLI flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputFormatChoice {
    Auto,
    Markdown,
    Plain,
}

/// Discovered file target ready for checking or fixing.
#[derive(Debug, Clone)]
pub struct DiscoveredTarget {
    pub path: PathBuf,
    pub display_path: String,
    pub canonical_key: PathBuf,
    pub format: FormatMode,
    pub explicit: bool,
}

/// File metadata snapshot captured at read time to detect concurrent edits before rename.
#[derive(Debug, Clone)]
pub struct ReadSnapshot {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    size: u64,
    #[cfg(unix)]
    mtime_sec: i64,
    #[cfg(unix)]
    mtime_nsec: i64,
    #[cfg(not(unix))]
    modified: Option<std::time::SystemTime>,
    permissions: fs::Permissions,
    #[cfg(unix)]
    nlink: u64,
}

impl ReadSnapshot {
    fn from_metadata(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                dev: meta.dev(),
                ino: meta.ino(),
                size: meta.size(),
                mtime_sec: meta.mtime(),
                mtime_nsec: meta.mtime_nsec(),
                permissions: meta.permissions(),
                nlink: meta.nlink(),
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                size: meta.len(),
                modified: meta.modified().ok(),
                permissions: meta.permissions(),
            }
        }
    }

    fn matches(&self, current: &fs::Metadata) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            self.dev == current.dev()
                && self.ino == current.ino()
                && self.size == current.size()
                && self.mtime_sec == current.mtime()
                && self.mtime_nsec == current.mtime_nsec()
        }
        #[cfg(not(unix))]
        {
            self.size == current.len() && self.modified == current.modified().ok()
        }
    }

    #[cfg(unix)]
    fn is_hard_linked(&self) -> bool {
        self.nlink > 1
    }

    #[cfg(not(unix))]
    fn is_hard_linked(&self) -> bool {
        false
    }
}

/// Outcome of reading a target file safely as UTF-8.
pub enum ReadOutcome {
    Text {
        text: String,
        snapshot: ReadSnapshot,
    },
    SkipBinary,
}

/// Discovers and deduplicates target files from CLI `inputs`.
///
/// Directory traversal respects `.gitignore` (unless `no_ignore` is true),
/// always skips `.git/`, never follows symbolic links, skips unknown extensions,
/// and returns a deterministically sorted list.
pub fn discover_targets(
    inputs: &[PathBuf],
    input_format: InputFormatChoice,
    no_ignore: bool,
) -> Result<Vec<DiscoveredTarget>, CliError> {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut targets: Vec<DiscoveredTarget> = Vec::new();

    for input in inputs {
        let meta = fs::symlink_metadata(input).map_err(|source| CliError::Io {
            path: input.clone(),
            source,
        })?;

        if meta.file_type().is_dir() {
            let mut builder = WalkBuilder::new(input);
            builder
                .follow_links(false)
                .hidden(false)
                .ignore(false)
                .git_global(false)
                .git_ignore(!no_ignore)
                .git_exclude(!no_ignore)
                .parents(!no_ignore)
                .require_git(false)
                .filter_entry(|entry| entry.file_name() != ".git")
                .sort_by_file_name(|a, b| a.cmp(b));

            for entry_res in builder.build() {
                let entry = entry_res.map_err(|err| CliError::Io {
                    path: input.clone(),
                    source: std::io::Error::other(err.to_string()),
                })?;

                let Some(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_dir() || ft.is_symlink() || !ft.is_file() {
                    continue;
                }

                let path = entry.path().to_path_buf();
                let Some(detected_fmt) = format_from_extension(&path) else {
                    continue;
                };
                let format = match input_format {
                    InputFormatChoice::Auto => detected_fmt,
                    InputFormatChoice::Markdown => FormatMode::Markdown,
                    InputFormatChoice::Plain => FormatMode::Plain,
                };

                let canon_key = canonicalize_or_lexical(&absolutize_path(&path));
                if seen.insert(canon_key.clone()) {
                    targets.push(DiscoveredTarget {
                        display_path: normalize_display_path(&path),
                        path,
                        canonical_key: canon_key,
                        format,
                        explicit: false,
                    });
                }
            }
        } else {
            if meta.file_type().is_symlink() {
                let target_meta = fs::metadata(input).map_err(|source| CliError::Io {
                    path: input.clone(),
                    source,
                })?;
                if !target_meta.file_type().is_file() {
                    return Err(CliError::UnsafeTarget {
                        path: input.clone(),
                    });
                }
            } else if !meta.file_type().is_file() {
                return Err(CliError::UnsafeTarget {
                    path: input.clone(),
                });
            }

            if !no_ignore && is_git_ignored(input)? {
                continue;
            }

            let format = match input_format {
                InputFormatChoice::Markdown => FormatMode::Markdown,
                InputFormatChoice::Plain => FormatMode::Plain,
                InputFormatChoice::Auto => format_from_extension(input).ok_or_else(|| {
                    CliError::Args(format!(
                        "unknown extension for `{}`; specify --input-format markdown|plain",
                        input.display()
                    ))
                })?,
            };

            let canon_key = canonicalize_or_lexical(&absolutize_path(input));
            if seen.insert(canon_key.clone()) {
                targets.push(DiscoveredTarget {
                    display_path: normalize_display_path(input),
                    path: input.clone(),
                    canonical_key: canon_key,
                    format,
                    explicit: true,
                });
            }
        }
    }

    targets.sort_by(|a, b| {
        a.display_path
            .cmp(&b.display_path)
            .then_with(|| a.canonical_key.cmp(&b.canonical_key))
    });

    Ok(targets)
}

/// Determines input format for stdin based on `--input-format` and optional `--stdin-filename`.
#[must_use]
pub fn resolve_stdin_format(
    input_format: InputFormatChoice,
    stdin_filename: Option<&Path>,
) -> FormatMode {
    match input_format {
        InputFormatChoice::Markdown => FormatMode::Markdown,
        InputFormatChoice::Plain => FormatMode::Plain,
        InputFormatChoice::Auto => stdin_filename
            .and_then(format_from_extension)
            .unwrap_or(FormatMode::Plain),
    }
}

/// Reads a target file into UTF-8 while enforcing size limits and binary/UTF-8 policies.
pub fn read_target_utf8(
    target: &DiscoveredTarget,
    limits: &ResourceLimits,
) -> Result<ReadOutcome, CliError> {
    let meta = fs::metadata(&target.path).map_err(|source| CliError::Io {
        path: target.path.clone(),
        source,
    })?;
    if !meta.file_type().is_file() {
        return Err(CliError::UnsafeTarget {
            path: target.path.clone(),
        });
    }
    if meta.len() > limits.max_input_bytes as u64 {
        return Err(HonjiError::LimitExceeded {
            kind: "max_input_bytes",
            limit: limits.max_input_bytes,
        }
        .into());
    }

    let bytes = fs::read(&target.path).map_err(|source| CliError::Io {
        path: target.path.clone(),
        source,
    })?;
    if bytes.len() > limits.max_input_bytes {
        return Err(HonjiError::LimitExceeded {
            kind: "max_input_bytes",
            limit: limits.max_input_bytes,
        }
        .into());
    }

    if bytes.contains(&0) {
        if target.explicit {
            return Err(CliError::InvalidUtf8 {
                path: target.path.clone(),
                message: "binary file contains NUL byte".to_owned(),
            });
        }
        return Ok(ReadOutcome::SkipBinary);
    }

    let snapshot = ReadSnapshot::from_metadata(&meta);
    let text = String::from_utf8(bytes).map_err(|err| CliError::InvalidUtf8 {
        path: target.path.clone(),
        message: err.utf8_error().to_string(),
    })?;

    Ok(ReadOutcome::Text { text, snapshot })
}

/// Verifies that `path` is a regular, non-symlink, non-hardlinked file strictly inside `workspace_root`.
pub fn verify_writable_target(
    path: &Path,
    workspace_root: &Path,
    snapshot: Option<&ReadSnapshot>,
) -> Result<(), CliError> {
    let meta = fs::symlink_metadata(path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    }
    if is_hard_linked(&meta) || snapshot.is_some_and(ReadSnapshot::is_hard_linked) {
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    }

    let abs = absolutize_path(path);
    let canon = fs::canonicalize(&abs).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !canon.starts_with(workspace_root) {
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    }

    // Ensure no intermediate directory component inside the workspace is a symlink.
    let mut cur = abs.as_path();
    while let Some(parent) = cur.parent() {
        let parent_meta = fs::symlink_metadata(parent).map_err(|source| CliError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
        if parent_meta.file_type().is_symlink() {
            return Err(CliError::UnsafeTarget {
                path: path.to_path_buf(),
            });
        }
        let parent_canon = canonicalize_or_lexical(parent);
        if parent_canon == workspace_root {
            break;
        }
        if !parent_canon.starts_with(workspace_root) {
            return Err(CliError::UnsafeTarget {
                path: path.to_path_buf(),
            });
        }
        cur = parent;
    }

    Ok(())
}

/// Atomically replaces `path` with `content` using an exclusive temporary file in the same
/// directory and a pre-rename `(dev, ino, size, mtime)` verification against `expected`.
///
/// # Atomicity and TOCTOU Guarantees
///
/// - Writes go to a newly created temporary file (`O_CREAT | O_EXCL` via `create_new(true)`)
///   in the same directory as `path`, avoiding partial in-place truncation on interruption.
/// - On POSIX platforms, `rename(2)` atomically swaps the directory entry. A very narrow
///   kernel-level TOCTOU window exists between the pre-rename `symlink_metadata` check and
///   `rename(2)` because POSIX `rename` does not accept an expected-inode precondition.
pub fn atomic_write_checked(
    path: &Path,
    workspace_root: &Path,
    expected: &ReadSnapshot,
    content: &[u8],
) -> Result<(), CliError> {
    verify_writable_target(path, workspace_root, Some(expected))?;

    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let (mut tmp_file, tmp_path) = create_exclusive_temp(parent)?;
    let mut guard = TempFileGuard::new(tmp_path.clone());

    tmp_file.write_all(content).map_err(|source| CliError::Io {
        path: tmp_path.clone(),
        source,
    })?;
    tmp_file.flush().map_err(|source| CliError::Io {
        path: tmp_path.clone(),
        source,
    })?;
    if let Err(source) = tmp_file.sync_all()
        && source.kind() != ErrorKind::InvalidInput
    {
        return Err(CliError::Io {
            path: tmp_path.clone(),
            source,
        });
    }
    tmp_file
        .set_permissions(expected.permissions.clone())
        .map_err(|source| CliError::Io {
            path: tmp_path.clone(),
            source,
        })?;
    drop(tmp_file);

    // Re-verify target metadata immediately before rename to detect concurrent modification.
    let current = fs::symlink_metadata(path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if current.file_type().is_symlink() || !current.file_type().is_file() || is_hard_linked(&current)
    {
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    }
    if !expected.matches(&current) {
        return Err(CliError::ConcurrentModification {
            path: path.to_path_buf(),
        });
    }

    fs::rename(&tmp_path, path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    guard.disarm();

    Ok(())
}

/// Computes a repository/workspace-relative URI path with forward slashes when possible.
#[must_use]
pub fn workspace_relative_uri(path: &Path, workspace_root: &Path, fallback: &str) -> String {
    let abs = canonicalize_or_lexical(&absolutize_path(path));
    if let Ok(rel) = abs.strip_prefix(workspace_root) {
        let s = rel
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(os) => Some(os.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        if !s.is_empty() {
            return s;
        }
    }
    fallback.replace('\\', "/")
}

fn create_exclusive_temp(dir: &Path) -> Result<(File, PathBuf), CliError> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = dir.join(format!(".honji-tmp-{pid}-{seq}"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp_path) {
            Ok(file) => return Ok((file, tmp_path)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(source) => {
                return Err(CliError::Io {
                    path: tmp_path,
                    source,
                });
            }
        }
    }
    Err(CliError::Io {
        path: dir.to_path_buf(),
        source: std::io::Error::new(
            ErrorKind::AlreadyExists,
            "failed to allocate unique temporary file",
        ),
    })
}

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn format_from_extension(path: &Path) -> Option<FormatMode> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown") {
        Some(FormatMode::Markdown)
    } else if ext.eq_ignore_ascii_case("txt") {
        Some(FormatMode::Plain)
    } else {
        None
    }
}

fn normalize_display_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    let stripped = s.strip_prefix("./").unwrap_or(&s);
    if stripped.is_empty() {
        ".".to_owned()
    } else {
        stripped.to_owned()
    }
}

#[cfg(unix)]
fn is_hard_linked(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.nlink() > 1
}

#[cfg(not(unix))]
fn is_hard_linked(_meta: &fs::Metadata) -> bool {
    false
}

fn is_git_ignored(path: &Path) -> Result<bool, CliError> {
    let abs = absolutize_path(path);
    if abs
        .components()
        .any(|c| matches!(c, std::path::Component::Normal(s) if s == ".git"))
    {
        return Ok(true);
    }

    let workspace_root = discover_workspace_root(&abs);
    let Some(parent) = abs.parent() else {
        return Ok(false);
    };
    let Some(file_name) = abs.file_name() else {
        return Ok(false);
    };

    let canon_parent = canonicalize_or_lexical(parent);
    let target_for_ignore = canon_parent.join(file_name);
    if !canon_parent.starts_with(&workspace_root) {
        return Ok(false);
    }

    let mut dirs = Vec::new();
    let mut cur = canon_parent.as_path();
    loop {
        dirs.push(cur.to_path_buf());
        if cur == workspace_root {
            break;
        }
        let Some(p) = cur.parent() else {
            break;
        };
        cur = p;
    }
    dirs.reverse();

    let mut matchers: Vec<Gitignore> = Vec::new();
    let git_exclude = workspace_root.join(".git/info/exclude");
    if git_exclude.is_file() {
        let mut builder = GitignoreBuilder::new(&workspace_root);
        let _ = builder.add(&git_exclude);
        if let Ok(gi) = builder.build() {
            matchers.push(gi);
        }
    }

    for (idx, dir) in dirs.iter().enumerate() {
        if idx > 0 && is_ignored_by_matchers(&matchers, dir, true) {
            return Ok(true);
        }
        let gitignore_path = dir.join(".gitignore");
        if gitignore_path.is_file() {
            let mut builder = GitignoreBuilder::new(dir);
            let _ = builder.add(&gitignore_path);
            if let Ok(gi) = builder.build() {
                matchers.push(gi);
            }
        }
    }

    Ok(is_ignored_by_matchers(&matchers, &target_for_ignore, false))
}

fn is_ignored_by_matchers(matchers: &[Gitignore], target: &Path, is_dir: bool) -> bool {
    let mut ignored = false;
    for matcher in matchers {
        if !target.starts_with(matcher.path()) {
            continue;
        }
        match matcher.matched_path_or_any_parents(target, is_dir) {
            ignore::Match::Ignore(_) => ignored = true,
            ignore::Match::Whitelist(_) => ignored = false,
            ignore::Match::None => {}
        }
    }
    ignored
}
