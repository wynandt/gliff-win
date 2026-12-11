//! Atomic file writes shared across config, stats, and e2e output files.
//!
//! Every write stages bytes into a unique sibling temporary file in the target
//! directory, retries transient rename locks (when requested) without deleting
//! the destination, and removes the temporary file if any step fails.

use std::fs;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// How often a rename that fails with a transient error is tried, and the
/// pause between tries. A virus scanner or an indexer can hold a file for a
/// moment. An error that will not go away (the folder is gone, the disk is
/// full) is not tried again.
const RENAME_TRIES: u32 = 5;
const NO_RETRY_TRIES: u32 = 1;
const RENAME_PAUSE: Duration = Duration::from_millis(50);

/// Whether `error` is the kind that goes away by itself.
pub(crate) fn is_transient(error: &io::Error) -> bool {
    is_transient_on(cfg!(windows), error)
}

/// [`is_transient`], with whether this is Windows given, so that a test on
/// any system can use the Windows codes.
pub(crate) fn is_transient_on(windows: bool, error: &io::Error) -> bool {
    // Platform: Windows reports a file another program holds open, deleted or
    // mapped as error 32, 33, 303 or 1224.
    let lock = windows && matches!(error.raw_os_error(), Some(32 | 33 | 303 | 1224));
    lock || matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::Interrupted
            | io::ErrorKind::TimedOut
            | io::ErrorKind::ResourceBusy
    )
}

/// `<path>` with `suffix` appended to the file name.
pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// The temporary file for one write: unique to this process and this write,
/// so two clients, or two writes, never share one.
pub(crate) fn temporary_name(path: &Path) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    with_suffix(path, &format!(".{}.{n}.tmp", std::process::id()))
}

/// `rename(from, to)` through `rename`, tried up to `tries` times, `pause`
/// apart, while the error is transient; the last error is the result.
pub(crate) fn rename_with_retry(
    from: &Path,
    to: &Path,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
    tries: u32,
    pause: Duration,
) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if attempt >= tries || !is_transient(&e) => return Err(e),
            Err(_) => {
                attempt += 1;
                std::thread::sleep(pause);
            }
        }
    }
}

/// Writes `bytes` to `path` via a unique sibling temporary file and a retried
/// rename, creating missing parent directories and cleaning up the temporary
/// file on error.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_inner(
        path,
        bytes,
        false,
        RENAME_TRIES,
        |a, b| fs::rename(a, b),
        || Ok(()),
        |e| e,
    )
}

/// As [`write_atomic`], but tries the rename once with no retry sleep so
/// callers on the UI thread never block on a transient lock.
pub fn write_atomic_no_retry(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_inner(
        path,
        bytes,
        false,
        NO_RETRY_TRIES,
        |a, b| fs::rename(a, b),
        || Ok(()),
        |e| e,
    )
}

/// As [`write_atomic`], syncing the staged file to disk and running
/// `before_rename` before renaming into place.
pub(crate) fn write_atomic_synced_checked<E>(
    path: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce() -> Result<(), E>,
    map_io: impl Fn(io::Error) -> E,
) -> Result<(), E> {
    write_atomic_inner(
        path,
        bytes,
        true,
        RENAME_TRIES,
        |a, b| fs::rename(a, b),
        before_rename,
        map_io,
    )
}

fn write_atomic_inner<E>(
    path: &Path,
    bytes: &[u8],
    sync: bool,
    tries: u32,
    rename: impl FnMut(&Path, &Path) -> io::Result<()>,
    before_rename: impl FnOnce() -> Result<(), E>,
    map_io: impl Fn(io::Error) -> E,
) -> Result<(), E> {
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(&map_io)?;
    }
    let tmp = temporary_name(path);
    let staged = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        if sync {
            file.sync_all()?;
        }
        Ok(())
    })();
    if let Err(e) = staged {
        let _ = fs::remove_file(&tmp);
        return Err(map_io(e));
    }
    if let Err(e) = before_rename() {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let renamed = rename_with_retry(&tmp, path, rename, tries, RENAME_PAUSE);
    if let Err(e) = renamed {
        let _ = fs::remove_file(&tmp);
        return Err(map_io(e));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::time::Instant;

    use super::NO_RETRY_TRIES;
    use super::RENAME_PAUSE;
    use super::write_atomic_inner;
    use super::write_atomic_synced_checked;
    use crate::test_dir::TestDir;

    #[test]
    fn failed_rename_preserves_existing_destination_and_removes_tmp() {
        let dir = TestDir::new();
        let path = dir.path().join("target.json");
        fs::write(&path, b"original content").expect("seed destination");

        let err = write_atomic_inner(
            &path,
            b"replacement content",
            false,
            1,
            |_from, _to| Err(io::Error::new(io::ErrorKind::PermissionDenied, "locked")),
            || Ok(()),
            |e| e,
        )
        .expect_err("rename failure must propagate");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        assert_eq!(
            fs::read(&path).expect("destination must survive"),
            b"original content",
            "failed atomic write must never delete or corrupt the existing destination"
        );
        let names: Vec<_> = fs::read_dir(dir.path())
            .expect("read dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(
            names,
            vec![std::ffi::OsString::from("target.json")],
            "temporary file must be removed when rename fails"
        );
    }

    #[test]
    fn failed_before_rename_preserves_existing_destination_and_removes_tmp() {
        let dir = TestDir::new();
        let path = dir.path().join("config.toml");
        fs::write(&path, b"keep = true\n").expect("seed destination");

        let err = write_atomic_synced_checked(
            &path,
            b"keep = false\n",
            || Err("recheck refused".to_owned()),
            |e| e.to_string(),
        )
        .expect_err("before_rename failure must stop the write");
        assert_eq!(err, "recheck refused");
        assert_eq!(
            fs::read(&path).expect("destination must survive"),
            b"keep = true\n"
        );
        let names: Vec<_> = fs::read_dir(dir.path())
            .expect("read dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("config.toml")]);
    }

    #[test]
    fn no_retry_makes_one_rename_attempt_without_sleeping() {
        let dir = TestDir::new();
        let path = dir.path().join("stats.json");
        fs::write(&path, b"{\"ok\":true}").expect("seed stats");

        let mut attempts = 0u32;
        let start = Instant::now();
        let err = write_atomic_inner(
            &path,
            b"{\"ok\":false}",
            false,
            NO_RETRY_TRIES,
            |_from, _to| {
                attempts += 1;
                Err(io::Error::new(io::ErrorKind::PermissionDenied, "busy"))
            },
            || Ok(()),
            |e| e,
        )
        .expect_err("single attempt fails");
        let elapsed = start.elapsed();

        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(attempts, 1, "no-retry path must attempt rename only once");
        assert!(
            elapsed < RENAME_PAUSE,
            "no-retry path must not sleep on transient errors (took {elapsed:?})"
        );
        assert_eq!(
            fs::read(&path).expect("existing stats survive"),
            b"{\"ok\":true}"
        );
    }
}
