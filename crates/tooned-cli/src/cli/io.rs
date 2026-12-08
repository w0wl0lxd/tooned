// SPDX-License-Identifier: AGPL-3.0-only

//! Shared stdin/stdout/file I/O helpers for the `convert`/`check`/`pipe`
//! subcommands. `-` conventionally means stdin/stdout throughout the CLI
//! contract (`contracts/cli.md`).

use std::borrow::Cow;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

/// Resolves `path` to an existing filesystem entry, falling back to a
/// case-insensitive match in the same directory when the literal path does not
/// exist. This mirrors the behavior of other case-preserving but
/// case-insensitive tools (e.g. `cargo` accepting `cargo.toml` on some
/// filesystems) without requiring the underlying filesystem to be
/// case-insensitive.
///
/// Returns the original path when `path == "-"`, when the path already exists,
/// or when no case-insensitive match can be found, so callers still produce
/// the standard "not found" error for genuinely missing inputs.
pub(crate) fn resolve_input_path(path: &Path) -> io::Result<PathBuf> {
    if path == Path::new("-") || path.exists() {
        return Ok(path.to_path_buf());
    }

    // Resolving only the file name is not enough: given `Config/input.json` on
    // disk, a user who types `config/Input.json` fails at `read_dir("config")`
    // before the file name is ever considered. Walk the whole path instead,
    // folding each component in turn.
    let mut resolved = PathBuf::new();
    let mut changed = false;
    for component in path.components() {
        match component {
            // A prefix, root or `..` is structural -- it names no directory
            // entry, so there is nothing to fold.
            std::path::Component::Normal(name) => {
                let candidate = resolved.join(name);
                if candidate.exists() {
                    resolved = candidate;
                    continue;
                }
                let search_dir: &Path =
                    if resolved.as_os_str().is_empty() { Path::new(".") } else { &resolved };
                let target = name.to_string_lossy().to_lowercase();

                // A directory we cannot list is not a resolution failure: the
                // caller is about to open the literal path and produce its own,
                // more specific error. Propagating the `read_dir` failure here
                // replaced a precise "no such file" with a directory-level
                // permission error.
                let Ok(entries) = std::fs::read_dir(search_dir) else {
                    return Ok(path.to_path_buf());
                };
                let mut candidates = Vec::new();
                for entry in entries {
                    let Ok(entry) = entry else {
                        return Ok(path.to_path_buf());
                    };
                    if entry.file_name().to_string_lossy().to_lowercase() == target {
                        candidates.push(entry.file_name());
                    }
                }

                match candidates.as_slice() {
                    // No match: keep what the user typed, so a genuinely
                    // missing input still gives the standard "not found".
                    [] => {
                        resolved = candidate;
                    }
                    [single] => {
                        // A broken symlink fails `candidate.exists()` yet still
                        // matches its own name here. Only an actual difference
                        // in case counts as a resolution.
                        changed |= single != name;
                        resolved = resolved.join(single);
                    }
                    _ => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!(
                                "case-insensitive match for '{}' in '{}' is ambiguous: {}",
                                name.to_string_lossy(),
                                search_dir.display(),
                                candidates
                                    .iter()
                                    .map(|p| p.to_string_lossy().to_string())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        ));
                    }
                }
            }
            other => resolved.push(other.as_os_str()),
        }
    }

    if changed && resolved.exists() {
        tracing::debug!(
            requested = %path.display(),
            resolved = %resolved.display(),
            "resolved input path case-insensitively"
        );
        eprintln!(
            "tooned: resolved '{}' -> '{}' (case-insensitive)",
            path.display(),
            resolved.display()
        );
        return Ok(resolved);
    }
    Ok(path.to_path_buf())
}

/// Reads all of `path`'s bytes, or all of stdin when `path == "-"`. A
/// read-only operation in both cases -- never opens `path` for writing, so
/// it can never mutate a source file (FR-005).
///
/// Unbounded by design -- used by the `--to onto`/`--to tron` encode paths,
/// which enforce their own `max_input_bytes` gate internally (a larger input
/// is a verbatim passthrough, never an error). The `--to json` decode path
/// uses [`read_input_bounded`] instead so it cannot materialize an
/// arbitrarily large file before the decoder's own cap is consulted.
pub fn read_input(path: &Path) -> io::Result<Vec<u8>> {
    if path == Path::new("-") {
        let mut buf = Vec::new();
        io::stdin().read_to_end(&mut buf)?;
        return Ok(buf);
    }
    let path = resolve_input_path(path)?;
    std::fs::read(&path)
}

/// Reads `path`'s bytes (or stdin when `path == "-"`), refusing to materialize
/// more than `cap` bytes in memory. Used by the `--to json` decode path so a
/// large input can never be buffered in full before the decoder's own
/// `max_input_bytes` gate is consulted (the unbounded [`read_input`] is unsafe
/// here because the decode direction has no size gate of its own -- a local
/// denial-of-memory vector). Anything larger than `cap` can never be
/// converted, so there is no reason to buffer the whole file first. Returns an
/// error if the input exceeds `cap`.
pub fn read_input_bounded(path: &Path, cap: usize) -> io::Result<Vec<u8>> {
    let resolved =
        if path == Path::new("-") { path.to_path_buf() } else { resolve_input_path(path)? };

    // For regular files we can short-circuit on the metadata size, but for
    // stdin, FIFOs, device files, and files that may grow between the stat
    // and the read, we still enforce the cap while reading.
    if resolved != Path::new("-") {
        let meta = std::fs::metadata(&resolved)?;
        if meta.is_file() && meta.len() > cap as u64 {
            return Err(io::Error::new(
                io::ErrorKind::OutOfMemory,
                "input exceeds the decode size cap",
            ));
        }
    }
    let reader = open_input(&resolved)?;
    let mut buf = Vec::new();
    reader.take((cap as u64).saturating_add(1)).read_to_end(&mut buf)?;
    if buf.len() > cap {
        return Err(io::Error::new(
            io::ErrorKind::OutOfMemory,
            "input exceeds the decode size cap",
        ));
    }
    Ok(buf)
}

/// Returns a buffered writer for `out`: stdout when `out` is `None` or
/// `Some("-")`, or a newly created/truncated file otherwise.
///
/// This is the non-atomic, streaming counterpart to [`write_output`]: it
/// writes in place rather than through a temp-file-then-rename, so callers
/// that need atomicity for small, known payloads should prefer
/// [`write_output`]. Callers that may stream an unbounded amount of data
/// (e.g. `pipe`/`wrap` passthrough) use this instead.
pub fn output_writer(out: Option<&Path>) -> io::Result<io::BufWriter<Box<dyn io::Write>>> {
    let w: Box<dyn io::Write> = match out {
        Some(path) if path != Path::new("-") => {
            let file =
                std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(path)?;
            Box::new(file)
        }
        _ => Box::new(io::stdout()),
    };
    Ok(io::BufWriter::new(w))
}

/// Writes `bytes` to `out`, or to stdout when `out` is `None` or `Some("-")`.
/// For a file path the write goes through the same temp-file-then-rename
/// atomic path used by [`write_atomic`] so the destination is never observed
/// partially written.
pub fn write_output(out: Option<&Path>, bytes: &[u8]) -> io::Result<()> {
    match out {
        None => {
            io::stdout().write_all(bytes)?;
            Ok(())
        }
        Some(path) if path == Path::new("-") => {
            io::stdout().write_all(bytes)?;
            Ok(())
        }
        Some(path) => write_atomic(path, bytes),
    }
}

/// Writes `bytes` to `path` atomically: the data is first written in full
/// to a uniquely-named temp file in the same directory, then promoted into
/// place with a single `rename`. A same-directory rename is atomic on all
/// platforms `tooned` targets, so readers (or a concurrent writer) never
/// observe a partially-written file, unlike a direct in-place `fs::write`.
///
/// If `path` is a symlink, it is resolved to its target (matching the
/// semantics of the direct-write path it replaces) and the symlink itself is
/// left in place.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // Resolve symlinks so we update the real file, not replace a symlink
    // entry, matching `std::fs::write` semantics. If canonicalization fails
    // (should not happen for an existing input), fall back to the raw path.
    let target = match std::fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(_) => path.to_path_buf(),
    };

    let parent =
        target.parent().ok_or_else(|| io::Error::other("target path has no parent directory"))?;
    let file_name = target
        .file_name()
        .ok_or_else(|| io::Error::other("target path has no file name"))?
        .to_string_lossy();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp_name = format!(".{file_name}.tmp.{}.{nanos}", std::process::id());
    let tmp_path = parent.join(tmp_name);

    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp_path)?;
    file.write_all(bytes)?;
    file.flush()?;

    // Best-effort preservation of the original file's mode.
    if let Ok(meta) = std::fs::metadata(&target) {
        let _ = std::fs::set_permissions(&tmp_path, meta.permissions());
    }

    match std::fs::rename(&tmp_path, &target) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(&tmp_path);
            Err(err)
        }
    }
}

/// Opens a uniquely-named temp file in the same directory as `path` and
/// returns its path together with a writer. The caller must rename the temp
/// path to `path` on success (or delete it on failure).
pub fn open_output_temp(path: &Path) -> io::Result<(PathBuf, Box<dyn io::Write>)> {
    let parent =
        path.parent().ok_or_else(|| io::Error::other("output path has no parent directory"))?;
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::other("output path has no file name"))?
        .to_string_lossy();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp_name = format!(".{file_name}.tmp.{}.{nanos}", std::process::id());
    let tmp_path = parent.join(tmp_name);
    let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp_path)?;
    Ok((tmp_path, Box::new(file)))
}

/// Promotes `tmp_path` to `target` with a same-directory `rename`, preserving
/// the target's existing permissions when possible, and deletes the temp file
/// if the rename fails.
pub fn atomic_rename(tmp_path: &Path, target: &Path) -> io::Result<()> {
    if let Ok(meta) = std::fs::metadata(target) {
        let _ = std::fs::set_permissions(tmp_path, meta.permissions());
    }
    match std::fs::rename(tmp_path, target) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(tmp_path);
            Err(err)
        }
    }
}

/// Opens `path` for reading, or stdin when `path == "-"`.
pub fn open_input(path: &Path) -> io::Result<Box<dyn io::Read>> {
    let resolved = resolve_input_path(path)?;
    if resolved == Path::new("-") {
        Ok(Box::new(io::stdin()))
    } else {
        Ok(Box::new(std::fs::File::open(resolved)?))
    }
}

/// Outcome of [`read_bounded`].
pub enum BoundedRead {
    /// The input was `<= cap` bytes and is fully buffered here, same as a
    /// plain `read_to_end`/`fs::read` would have produced.
    Fits(Vec<u8>),
    /// The input was larger than `cap` bytes. Since anything above
    /// `ConversionOptions::max_input_bytes` is unconditionally an
    /// `InputTooLarge` passthrough regardless of content, the original
    /// bytes were already streamed verbatim to the caller-supplied `out`
    /// without ever being buffered in full; `total_bytes` is the exact
    /// input size, for callers that only need it for reporting.
    Streamed { total_bytes: u64 },
}

/// Reads from `reader`, buffering at most `cap + 1` bytes at a time --
/// never the whole input unconditionally the way `read_input` does. Used by
/// the `convert`/`check` adaptive paths, which (unlike `--to json` decode)
/// go through `maybe_tooned`/`inspect`'s `max_input_bytes` gate, so
/// "larger than `cap`" and "guaranteed unchanged passthrough" are
/// equivalent -- meaning a multi-GB input never needs to be materialized in
/// memory at all to know the outcome (finding: unbounded `read_to_end`/
/// `fs::read` previously ran before that size cap was ever consulted).
pub fn read_bounded(
    reader: &mut dyn io::Read,
    cap: usize,
    out: &mut dyn io::Write,
) -> io::Result<BoundedRead> {
    // Cap the initial allocation so `cap` near `usize::MAX` doesn't try to
    // reserve an impossible buffer; `read_to_end` will grow up to `take_limit`
    // bytes as needed.
    let mut buf = Vec::with_capacity(cap.min(64 * 1024).saturating_add(1));
    let take_limit = (cap as u64).saturating_add(1);
    (&mut *reader).take(take_limit).read_to_end(&mut buf)?;
    if buf.len() <= cap {
        return Ok(BoundedRead::Fits(buf));
    }

    let mut total_bytes = buf.len() as u64;
    out.write_all(&buf)?;
    drop(buf);

    // Stream the remainder straight through in small fixed-size chunks
    // rather than buffering it, keeping peak memory bounded regardless of
    // how large the true input is (mirrors `wrap.rs`'s existing
    // streaming-passthrough strategy for the same situation).
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        total_bytes += n as u64;
        if let Some(written) = chunk.get(..n) {
            out.write_all(written)?;
        }
    }
    Ok(BoundedRead::Streamed { total_bytes })
}

/// Low-allocation adaptive conversion helper used by the `convert`, `pipe`,
/// and `wrap` hot paths. The caller supplies `out` as a reusable scratch
/// buffer; the returned `Cow` borrows `out` on a successful TOON conversion
/// and borrows `bytes` on passthrough or error.
#[allow(clippy::manual_unwrap_or)]
pub(crate) fn maybe_tooned_output<'a>(
    bytes: &'a [u8],
    opts: &tooned_core::ConversionOptions,
    out: &'a mut String,
) -> (Cow<'a, [u8]>, i64, i64, bool) {
    let to_i64_or_max = |n: usize| match i64::try_from(n) {
        Ok(v) => v,
        Err(_) => i64::MAX,
    };

    let input_len = to_i64_or_max(bytes.len());
    let (output, output_len, converted) = match tooned_core::maybe_tooned_in(bytes, opts, out) {
        Ok(tooned_core::Conversion::Toon { text, .. }) => match text {
            Cow::Borrowed(text) => {
                (Cow::Borrowed(text.as_bytes()), to_i64_or_max(text.len()), true)
            }
            Cow::Owned(text) => {
                let output_len = to_i64_or_max(text.len());
                (Cow::Owned(text.into_bytes()), output_len, true)
            }
        },
        Ok(tooned_core::Conversion::Passthrough { bytes, .. }) => match bytes {
            Cow::Borrowed(bytes) => (Cow::Borrowed(bytes), to_i64_or_max(bytes.len()), false),
            Cow::Owned(bytes) => {
                let output_len = to_i64_or_max(bytes.len());
                (Cow::Owned(bytes), output_len, false)
            }
        },
        Err(_) => (Cow::Borrowed(bytes), input_len, false),
    };
    (output, input_len, output_len, converted)
}

#[cfg(test)]
mod resolve_input_path_tests {
    use super::resolve_input_path;
    use std::path::{Path, PathBuf};

    /// The case-folding tests are only meaningful where the filesystem itself
    /// distinguishes `A` from `a`. On a case-insensitive volume the literal
    /// path already exists and the fallback never runs.
    fn case_sensitive(dir: &Path) -> bool {
        let upper = dir.join("CaseProbe");
        std::fs::write(&upper, b"x").expect("probe write");
        let insensitive = dir.join("caseprobe").exists();
        std::fs::remove_file(&upper).expect("probe cleanup");
        !insensitive
    }

    /// The finding this covers: with `Config/input.json` on disk, a user who
    /// types `config/Input.json` used to fail at `read_dir("config")` before
    /// the file name was ever considered.
    #[test]
    fn resolves_a_case_only_mismatch_in_a_parent_directory() {
        let tmp = tempfile::tempdir().expect("tempdir");
        if !case_sensitive(tmp.path()) {
            return;
        }
        std::fs::create_dir(tmp.path().join("Config")).expect("mkdir");
        std::fs::write(tmp.path().join("Config/input.json"), b"{}").expect("write");

        let resolved =
            resolve_input_path(&tmp.path().join("config/Input.json")).expect("resolvable");
        assert_eq!(resolved, tmp.path().join("Config/input.json"));
    }

    #[test]
    fn an_ambiguous_case_match_is_an_error_not_a_guess() {
        let tmp = tempfile::tempdir().expect("tempdir");
        if !case_sensitive(tmp.path()) {
            return;
        }
        std::fs::write(tmp.path().join("data.json"), b"{}").expect("write");
        std::fs::write(tmp.path().join("DATA.json"), b"{}").expect("write");

        let error = resolve_input_path(&tmp.path().join("Data.json")).expect_err("ambiguous");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("ambiguous"), "got {error}");
    }

    #[test]
    fn a_genuinely_missing_path_is_returned_unchanged() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let missing = tmp.path().join("nothing-like-this.json");
        assert_eq!(resolve_input_path(&missing).expect("no error"), missing);
    }

    /// A directory we cannot list must not replace the caller's precise "no
    /// such file" with a directory-level permission error.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_parent_falls_back_to_the_literal_path() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().expect("tempdir");
        let locked = tmp.path().join("locked");
        std::fs::create_dir(&locked).expect("mkdir");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");

        let requested = locked.join("input.json");
        let resolved = resolve_input_path(&requested);
        // Restore before asserting so the tempdir can always be cleaned up.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 755");

        // Running as root defeats the permission bits entirely; then the
        // directory is listable and the literal path is returned anyway.
        assert_eq!(resolved.expect("no error surfaced"), PathBuf::from(&requested));
    }

    #[test]
    fn stdin_is_passed_through_untouched() {
        assert_eq!(resolve_input_path(Path::new("-")).expect("no error"), PathBuf::from("-"));
    }
}
