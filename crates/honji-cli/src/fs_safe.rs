use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use honji_core::{FormatMode, HonjiError, ResourceLimits};
use ignore::WalkBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::config::{
    absolutize_os_path, canonicalize_or_lexical, discover_workspace_root, resolve_virtual_path,
};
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
    pub search_root: Option<PathBuf>,
}

/// Per-target error encountered during input discovery.
#[derive(Debug)]
pub struct DiscoveryFailure {
    pub display_path: String,
    pub error: CliError,
}

/// Combined targets and partial discovery failures.
#[derive(Debug, Default)]
pub struct DiscoveryResult {
    pub targets: Vec<DiscoveredTarget>,
    pub failures: Vec<DiscoveryFailure>,
}

#[cfg(windows)]
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowsFileInfo {
    volume_serial: u32,
    file_index: u64,
    size: u64,
    last_write_time: u64,
    file_attributes: u32,
    nlink: u32,
}

/// File metadata snapshot captured from the opened file handle at read time to detect
/// concurrent edits (including `chmod` / metadata changes) before rename.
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
    #[cfg(unix)]
    ctime_sec: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
    #[cfg(unix)]
    mode: u32,
    #[cfg(unix)]
    uid: u32,
    #[cfg(unix)]
    gid: u32,
    #[cfg(unix)]
    nlink: u64,
    #[cfg(windows)]
    win_info: WindowsFileInfo,
    #[cfg(all(not(unix), not(windows)))]
    modified: Option<std::time::SystemTime>,
    permissions: fs::Permissions,
}

impl ReadSnapshot {
    fn from_handle(file: &File, meta: &fs::Metadata) -> Result<Self, std::io::Error> {
        #[cfg(unix)]
        {
            let _ = file;
            use std::os::unix::fs::MetadataExt;
            Ok(Self {
                dev: meta.dev(),
                ino: meta.ino(),
                size: meta.size(),
                mtime_sec: meta.mtime(),
                mtime_nsec: meta.mtime_nsec(),
                ctime_sec: meta.ctime(),
                ctime_nsec: meta.ctime_nsec(),
                mode: meta.mode(),
                uid: meta.uid(),
                gid: meta.gid(),
                nlink: meta.nlink(),
                permissions: meta.permissions(),
            })
        }
        #[cfg(windows)]
        {
            let win_info = query_windows_file_info(file)?;
            Ok(Self {
                size: win_info.size,
                win_info,
                permissions: meta.permissions(),
            })
        }
        #[cfg(all(not(unix), not(windows)))]
        {
            let _ = file;
            Ok(Self {
                size: meta.len(),
                modified: meta.modified().ok(),
                permissions: meta.permissions(),
            })
        }
    }

    #[cfg(unix)]
    fn matches_metadata(&self, current: &fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        self.dev == current.dev()
            && self.ino == current.ino()
            && self.size == current.size()
            && self.mtime_sec == current.mtime()
            && self.mtime_nsec == current.mtime_nsec()
            && self.ctime_sec == current.ctime()
            && self.ctime_nsec == current.ctime_nsec()
            && self.mode == current.mode()
            && self.uid == current.uid()
            && self.gid == current.gid()
            && self.nlink == current.nlink()
    }

    #[cfg(windows)]
    fn matches_windows(&self, current: &WindowsFileInfo) -> bool {
        self.win_info == *current
    }

    #[cfg(all(not(unix), not(windows)))]
    fn matches_metadata(&self, current: &fs::Metadata) -> bool {
        self.size == current.len() && self.modified == current.modified().ok()
    }

    fn is_hard_linked(&self) -> bool {
        #[cfg(unix)]
        {
            self.nlink > 1
        }
        #[cfg(windows)]
        {
            self.win_info.nlink > 1
        }
        #[cfg(all(not(unix), not(windows)))]
        {
            true
        }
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

/// Discovers and deduplicates target files from CLI `inputs`, recording per-input I/O or
/// validation failures without aborting discovery of remaining inputs.
///
/// Directory traversal respects `.gitignore` (unless `no_ignore` is true),
/// always skips `.git/`, never follows symbolic links, skips unknown extensions,
/// ensures explicit file arguments always retain `explicit = true` regardless of argument order,
/// and returns a deterministically sorted target list.
pub fn discover_targets(
    inputs: &[PathBuf],
    input_format: InputFormatChoice,
    no_ignore: bool,
) -> DiscoveryResult {
    let mut index_by_key: HashMap<PathBuf, usize> = HashMap::new();
    let mut targets: Vec<DiscoveredTarget> = Vec::new();
    let mut failures: Vec<DiscoveryFailure> = Vec::new();

    for input in inputs {
        let meta = match fs::symlink_metadata(input) {
            Ok(m) => m,
            Err(source) => {
                failures.push(DiscoveryFailure {
                    display_path: normalize_display_path(input),
                    error: CliError::Io {
                        path: input.clone(),
                        source,
                    },
                });
                continue;
            }
        };

        if meta.file_type().is_dir() {
            let search_root = fs::canonicalize(absolutize_os_path(input)).ok();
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
                let entry = match entry_res {
                    Ok(e) => e,
                    Err(err) => {
                        failures.push(DiscoveryFailure {
                            display_path: normalize_display_path(input),
                            error: CliError::Io {
                                path: input.clone(),
                                source: std::io::Error::other(err.to_string()),
                            },
                        });
                        continue;
                    }
                };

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

                let canon_key = resolve_virtual_path(&path);
                if let Some(&idx) = index_by_key.get(&canon_key) {
                    if targets[idx].search_root.is_none() {
                        targets[idx].search_root = search_root.clone();
                    }
                } else {
                    let idx = targets.len();
                    index_by_key.insert(canon_key.clone(), idx);
                    targets.push(DiscoveredTarget {
                        display_path: normalize_display_path(&path),
                        path,
                        canonical_key: canon_key,
                        format,
                        explicit: false,
                        search_root: search_root.clone(),
                    });
                }
            }
        } else {
            let is_symlink = meta.file_type().is_symlink();
            if is_symlink {
                let target_meta = match fs::metadata(input) {
                    Ok(m) => m,
                    Err(source) => {
                        failures.push(DiscoveryFailure {
                            display_path: normalize_display_path(input),
                            error: CliError::Io {
                                path: input.clone(),
                                source,
                            },
                        });
                        continue;
                    }
                };
                if !target_meta.file_type().is_file() {
                    failures.push(DiscoveryFailure {
                        display_path: normalize_display_path(input),
                        error: CliError::UnsafeTarget {
                            path: input.clone(),
                        },
                    });
                    continue;
                }
            } else if !meta.file_type().is_file() {
                failures.push(DiscoveryFailure {
                    display_path: normalize_display_path(input),
                    error: CliError::UnsafeTarget {
                        path: input.clone(),
                    },
                });
                continue;
            }

            if !no_ignore {
                match is_git_ignored(input) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(error) => {
                        failures.push(DiscoveryFailure {
                            display_path: normalize_display_path(input),
                            error,
                        });
                        continue;
                    }
                }
            }

            let format = match input_format {
                InputFormatChoice::Markdown => FormatMode::Markdown,
                InputFormatChoice::Plain => FormatMode::Plain,
                InputFormatChoice::Auto => match format_from_extension(input) {
                    Some(fmt) => fmt,
                    None => {
                        failures.push(DiscoveryFailure {
                            display_path: normalize_display_path(input),
                            error: CliError::Args(format!(
                                "unknown extension for `{}`; specify --input-format markdown|plain",
                                input.display()
                            )),
                        });
                        continue;
                    }
                },
            };

            let canon_key = resolve_virtual_path(input);
            let explicit_search_root = std::env::current_dir().ok().and_then(|cwd| {
                let canon_cwd = canonicalize_or_lexical(&cwd);
                canon_key.starts_with(&canon_cwd).then_some(cwd)
            });
            if let Some(&idx) = index_by_key.get(&canon_key) {
                targets[idx].explicit = true;
                if targets[idx].search_root.is_none() {
                    targets[idx].search_root = explicit_search_root;
                }
                if !is_symlink {
                    targets[idx].path = input.clone();
                    targets[idx].display_path = normalize_display_path(input);
                    targets[idx].format = format;
                }
            } else {
                let idx = targets.len();
                index_by_key.insert(canon_key.clone(), idx);
                targets.push(DiscoveredTarget {
                    display_path: normalize_display_path(input),
                    path: input.clone(),
                    canonical_key: canon_key,
                    format,
                    explicit: true,
                    search_root: explicit_search_root,
                });
            }
        }
    }

    targets.sort_by(|a, b| {
        a.display_path
            .cmp(&b.display_path)
            .then_with(|| a.canonical_key.cmp(&b.canonical_key))
    });

    DiscoveryResult { targets, failures }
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

/// Reads a target file into UTF-8 from a single opened file handle while enforcing size limits,
/// capturing a handle-bound metadata snapshot, and applying binary/UTF-8 policies.
pub fn read_target_utf8(
    target: &DiscoveredTarget,
    limits: &ResourceLimits,
) -> Result<ReadOutcome, CliError> {
    let file = File::open(&target.path).map_err(|source| CliError::Io {
        path: target.path.clone(),
        source,
    })?;
    let meta_before = file.metadata().map_err(|source| CliError::Io {
        path: target.path.clone(),
        source,
    })?;
    if !meta_before.file_type().is_file() {
        return Err(CliError::UnsafeTarget {
            path: target.path.clone(),
        });
    }
    if meta_before.len() > limits.max_input_bytes as u64 {
        return Err(HonjiError::LimitExceeded {
            kind: "max_input_bytes",
            limit: limits.max_input_bytes,
        }
        .into());
    }

    let snap_before = ReadSnapshot::from_handle(&file, &meta_before).map_err(|source| CliError::Io {
        path: target.path.clone(),
        source,
    })?;

    let mut bytes = Vec::with_capacity((meta_before.len() as usize).min(limits.max_input_bytes));
    (&file)
        .take((limits.max_input_bytes + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|source| CliError::Io {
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

    let meta_after = file.metadata().map_err(|source| CliError::Io {
        path: target.path.clone(),
        source,
    })?;
    let snapshot = ReadSnapshot::from_handle(&file, &meta_after).map_err(|source| CliError::Io {
        path: target.path.clone(),
        source,
    })?;

    let unchanged_during_read = {
        #[cfg(unix)]
        {
            snap_before.matches_metadata(&meta_after)
        }
        #[cfg(windows)]
        {
            snap_before.matches_windows(&snapshot.win_info)
        }
        #[cfg(all(not(unix), not(windows)))]
        {
            snap_before.matches_metadata(&meta_after)
        }
    };
    if !unchanged_during_read {
        return Err(CliError::ConcurrentModification {
            path: target.path.clone(),
        });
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

    let text = String::from_utf8(bytes).map_err(|err| CliError::InvalidUtf8 {
        path: target.path.clone(),
        message: err.utf8_error().to_string(),
    })?;

    Ok(ReadOutcome::Text { text, snapshot })
}

/// Opens a verified regular non-symlink file, ensuring the opened handle matches `expected_lmeta`.
pub(crate) fn open_verified_regular_file(
    path: &Path,
    expected_lmeta: &fs::Metadata,
) -> Result<File, CliError> {
    if expected_lmeta.file_type().is_symlink() || !expected_lmeta.file_type().is_file() {
        return Err(CliError::TrustBoundary(format!(
            "`{}` must be a regular non-symlink file",
            path.display()
        )));
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let fmeta = file.metadata().map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !fmeta.file_type().is_file() {
        return Err(CliError::TrustBoundary(format!(
            "`{}` must be a regular non-symlink file",
            path.display()
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fmeta.dev() != expected_lmeta.dev() || fmeta.ino() != expected_lmeta.ino() {
            return Err(CliError::TrustBoundary(format!(
                "`{}` changed during open",
                path.display()
            )));
        }
    }

    #[cfg(windows)]
    {
        let info = query_windows_file_info(&file).map_err(|_| {
            CliError::TrustBoundary(format!("unable to verify handle for `{}`", path.display()))
        })?;
        if (info.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || (info.file_attributes & FILE_ATTRIBUTE_DIRECTORY) != 0
        {
            return Err(CliError::TrustBoundary(format!(
                "`{}` must be a regular non-symlink file",
                path.display()
            )));
        }
    }

    Ok(file)
}

/// Verifies that `path` is a regular, non-symlink, non-hardlinked file strictly inside
/// `workspace_root`, resolving `..` via OS directory traversal rather than lexical stripping,
/// and returns the canonical verified file path.
pub fn verify_writable_target(
    path: &Path,
    workspace_root: &Path,
    snapshot: Option<&ReadSnapshot>,
) -> Result<PathBuf, CliError> {
    let direct_meta = fs::symlink_metadata(path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if direct_meta.file_type().is_symlink() || !direct_meta.file_type().is_file() {
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    }

    let Some(Component::Normal(file_name)) = path.components().next_back() else {
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    };

    let raw_abs = absolutize_os_path(path);
    let mut cur = PathBuf::new();
    let mut prev_canon = PathBuf::new();
    let mut parent_canon: Option<PathBuf> = None;

    let comps: Vec<_> = raw_abs.components().collect();
    for (idx, comp) in comps.iter().enumerate() {
        let is_last = idx + 1 == comps.len();
        match comp {
            Component::Prefix(_) | Component::RootDir => {
                cur.push(comp.as_os_str());
                prev_canon = fs::canonicalize(&cur).map_err(|source| CliError::Io {
                    path: cur.clone(),
                    source,
                })?;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                cur.push("..");
                prev_canon = fs::canonicalize(&cur).map_err(|source| CliError::Io {
                    path: cur.clone(),
                    source,
                })?;
            }
            Component::Normal(seg) => {
                cur.push(seg);
                let step_meta = fs::symlink_metadata(&cur).map_err(|source| CliError::Io {
                    path: cur.clone(),
                    source,
                })?;
                if (prev_canon.starts_with(workspace_root) || is_last)
                    && step_meta.file_type().is_symlink()
                {
                    return Err(CliError::UnsafeTarget {
                        path: path.to_path_buf(),
                    });
                }
                if is_last {
                    parent_canon = Some(prev_canon.clone());
                } else {
                    let is_dir_step = if step_meta.file_type().is_symlink() {
                        // System-level symlinks above `workspace_root` (e.g., macOS `/var -> /private/var`)
                        // are permitted only while resolving ancestors outside `workspace_root`.
                        fs::metadata(&cur).is_ok_and(|m| m.file_type().is_dir())
                    } else {
                        step_meta.file_type().is_dir()
                    };
                    if !is_dir_step {
                        return Err(CliError::UnsafeTarget {
                            path: path.to_path_buf(),
                        });
                    }
                    prev_canon = fs::canonicalize(&cur).map_err(|source| CliError::Io {
                        path: cur.clone(),
                        source,
                    })?;
                }
            }
        }
    }

    let verified_parent = parent_canon.ok_or_else(|| CliError::UnsafeTarget {
        path: path.to_path_buf(),
    })?;
    if !verified_parent.starts_with(workspace_root) {
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    }

    let verified_path = verified_parent.join(file_name);
    let verified_lmeta = fs::symlink_metadata(&verified_path).map_err(|source| CliError::Io {
        path: verified_path.clone(),
        source,
    })?;
    if verified_lmeta.file_type().is_symlink() || !verified_lmeta.file_type().is_file() {
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    }

    let canon = fs::canonicalize(&verified_path).map_err(|source| CliError::Io {
        path: verified_path.clone(),
        source,
    })?;
    if canon != verified_path || !canon.starts_with(workspace_root) {
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    }

    if snapshot.is_some_and(ReadSnapshot::is_hard_linked) {
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if direct_meta.dev() != verified_lmeta.dev() || direct_meta.ino() != verified_lmeta.ino() {
            return Err(CliError::UnsafeTarget {
                path: path.to_path_buf(),
            });
        }
        if verified_lmeta.nlink() > 1 {
            return Err(CliError::UnsafeTarget {
                path: path.to_path_buf(),
            });
        }
        if let Some(expected) = snapshot
            && !expected.matches_metadata(&verified_lmeta)
        {
            return Err(CliError::ConcurrentModification {
                path: path.to_path_buf(),
            });
        }
    }

    #[cfg(windows)]
    {
        let info = query_windows_info_at_path(&verified_path)?;
        if (info.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || (info.file_attributes & FILE_ATTRIBUTE_DIRECTORY) != 0
            || info.nlink > 1
        {
            return Err(CliError::UnsafeTarget {
                path: path.to_path_buf(),
            });
        }
        if let Some(expected) = snapshot
            && !expected.matches_windows(&info)
        {
            return Err(CliError::ConcurrentModification {
                path: path.to_path_buf(),
            });
        }
    }

    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = snapshot;
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    }

    Ok(verified_path)
}

/// Atomically replaces `path` with `content` using an exclusive temporary file (`0o600` on Unix)
/// in the verified canonical parent directory and a pre-rename metadata verification against
/// `expected`.
///
/// # Atomicity and TOCTOU Guarantees
///
/// - Reading and metadata snapshot capture (`ReadSnapshot`) are bound to the same open file
///   handle (`fstat` on Unix / `GetFileInformationByHandle` on Windows).
/// - Path resolution walks components via OS canonicalization without lexical `..` collapsing,
///   ensuring the verified target, temporary parent directory, and `rename` destination are
///   identical.
/// - Temporary files are created exclusively (`O_CREAT | O_EXCL` via `create_new(true)`) with
///   mode `0o600` on Unix from creation, flushed and `sync_all`'d before setting the target's
///   recorded permissions.
/// - Non-cooperative concurrent edits (including `chmod` via `ctime`/`mode` on Unix) detected
///   before `rename` abort with `ConcurrentModification` without altering the target.
/// - On POSIX platforms, `rename(2)` atomically replaces the directory entry; a narrow
///   kernel-level window exists between the final metadata check and `rename(2)` because POSIX
///   `rename` has no expected-inode precondition.
pub fn atomic_write_checked(
    path: &Path,
    workspace_root: &Path,
    expected: &ReadSnapshot,
    content: &[u8],
) -> Result<(), CliError> {
    let verified_path = verify_writable_target(path, workspace_root, Some(expected))?;
    let parent = verified_path.parent().ok_or_else(|| CliError::UnsafeTarget {
        path: path.to_path_buf(),
    })?;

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
    let current = fs::symlink_metadata(&verified_path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if current.file_type().is_symlink() || !current.file_type().is_file() {
        return Err(CliError::UnsafeTarget {
            path: path.to_path_buf(),
        });
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if current.nlink() > 1 {
            return Err(CliError::UnsafeTarget {
                path: path.to_path_buf(),
            });
        }
        if !expected.matches_metadata(&current) {
            return Err(CliError::ConcurrentModification {
                path: path.to_path_buf(),
            });
        }
    }

    #[cfg(windows)]
    {
        let info = query_windows_info_at_path(&verified_path)?;
        if (info.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || (info.file_attributes & FILE_ATTRIBUTE_DIRECTORY) != 0
            || info.nlink > 1
        {
            return Err(CliError::UnsafeTarget {
                path: path.to_path_buf(),
            });
        }
        if !expected.matches_windows(&info) {
            return Err(CliError::ConcurrentModification {
                path: path.to_path_buf(),
            });
        }
    }

    fs::rename(&tmp_path, &verified_path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    guard.disarm();

    Ok(())
}

/// Atomically writes `content` to `path` via an exclusive temporary file in the same
/// directory followed by `rename`, preserving existing regular-file permissions when present.
pub fn atomic_write_new_or_replace(path: &Path, content: &[u8]) -> Result<(), CliError> {
    let existing_perms = match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(CliError::UnsafeTarget {
                    path: path.to_path_buf(),
                });
            }
            Some(meta.permissions())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(source) => {
            return Err(CliError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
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
    if let Some(perms) = existing_perms {
        tmp_file
            .set_permissions(perms)
            .map_err(|source| CliError::Io {
                path: tmp_path.clone(),
                source,
            })?;
    }
    drop(tmp_file);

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
    let abs = resolve_virtual_path(path);
    if let Ok(rel) = abs.strip_prefix(workspace_root) {
        let s = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(os) => Some(os.to_string_lossy().into_owned()),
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
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&tmp_path) {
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

#[cfg(windows)]
fn query_windows_info_at_path(path: &Path) -> Result<WindowsFileInfo, CliError> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|source| CliError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    query_windows_file_info(&file).map_err(|_| CliError::UnsafeTarget {
        path: path.to_path_buf(),
    })
}

#[cfg(windows)]
fn query_windows_file_info(file: &File) -> Result<WindowsFileInfo, std::io::Error> {
    use std::ffi::c_void;
    use std::mem::MaybeUninit;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(
            h_file: *mut c_void,
            lp_file_information: *mut ByHandleFileInformation,
        ) -> i32;
    }

    let mut info = MaybeUninit::<ByHandleFileInformation>::uninit();
    // SAFETY: `file` holds a valid OS handle for the duration of this call and `info` is properly
    // aligned and sized for `BY_HANDLE_FILE_INFORMATION`.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `GetFileInformationByHandle` returned non-zero, initializing all fields of `info`.
    let info = unsafe { info.assume_init() };

    Ok(WindowsFileInfo {
        volume_serial: info.volume_serial_number,
        file_index: (u64::from(info.file_index_high) << 32) | u64::from(info.file_index_low),
        size: (u64::from(info.file_size_high) << 32) | u64::from(info.file_size_low),
        last_write_time: (u64::from(info.last_write_time.high) << 32)
            | u64::from(info.last_write_time.low),
        file_attributes: info.file_attributes,
        nlink: info.number_of_links,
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

fn is_git_ignored(path: &Path) -> Result<bool, CliError> {
    let resolved = resolve_virtual_path(path);
    if resolved
        .components()
        .any(|c| matches!(c, Component::Normal(s) if s == ".git"))
    {
        return Ok(true);
    }

    let workspace_root = discover_workspace_root(&resolved);
    let Some(parent) = resolved.parent() else {
        return Ok(false);
    };
    let Some(file_name) = resolved.file_name() else {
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

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(name: &str) -> Self {
            let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let raw = std::env::temp_dir().join(format!(
                "honji-fs-safe-test-{name}-{}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&raw).unwrap();
            let path = fs::canonicalize(&raw).unwrap();
            Self { path }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[cfg(unix)]
    #[test]
    fn temp_file_is_created_with_0600_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TestDir::new("tmp-perm");
        let (file, tmp_path) = create_exclusive_temp(&dir.path).unwrap();
        let mode = file.metadata().unwrap().permissions().mode() & 0o777;
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_chmod_is_detected_and_not_reverted() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TestDir::new("chmod-race");
        let file_path = dir.path.join("doc.md");
        fs::write(&file_path, "公文書を改ざんした。\n").unwrap();
        fs::set_permissions(&file_path, fs::Permissions::from_mode(0o644)).unwrap();

        let target = DiscoveredTarget {
            path: file_path.clone(),
            display_path: "doc.md".to_owned(),
            canonical_key: file_path.clone(),
            format: FormatMode::Markdown,
            explicit: true,
            search_root: None,
        };
        let ReadOutcome::Text { snapshot, .. } =
            read_target_utf8(&target, &ResourceLimits::default()).unwrap()
        else {
            panic!("expected text");
        };

        // Simulate concurrent chmod 0644 -> 0600 (does not update mtime on POSIX).
        fs::set_permissions(&file_path, fs::Permissions::from_mode(0o600)).unwrap();

        let err = atomic_write_checked(
            &file_path,
            &dir.path,
            &snapshot,
            "公文書を改竄した。\n".as_bytes(),
        )
        .unwrap_err();
        assert!(matches!(err, CliError::ConcurrentModification { .. }));
        assert_eq!(
            fs::metadata(&file_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::read_to_string(&file_path).unwrap(),
            "公文書を改ざんした。\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_parent_followed_by_dotdot_is_rejected() {
        use std::os::unix::fs::symlink;

        let dir = TestDir::new("parent-dotdot");
        let outside = TestDir::new("outside");
        let outside_sub = outside.path.join("sub");
        fs::create_dir_all(&outside_sub).unwrap();
        let outside_doc = outside.path.join("doc.md");
        fs::write(&outside_doc, "outside").unwrap();

        let inside_doc = dir.path.join("doc.md");
        fs::write(&inside_doc, "inside").unwrap();

        let sub_link = dir.path.join("sub_link");
        symlink(&outside_sub, &sub_link).unwrap();

        let trick_path = sub_link.join("..").join("doc.md");
        let err = verify_writable_target(&trick_path, &dir.path, None).unwrap_err();
        assert!(matches!(err, CliError::UnsafeTarget { .. }));
        assert_eq!(fs::read_to_string(&outside_doc).unwrap(), "outside");
        assert_eq!(fs::read_to_string(&inside_doc).unwrap(), "inside");
    }
}
