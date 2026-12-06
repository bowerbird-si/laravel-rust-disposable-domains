use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::list::{Domains, ParseError};
use crate::service::ListError;

/// Why the storage file could not be used.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StorageError {
    /// The service has no storage path.
    #[error("no storage path is configured")]
    NotConfigured,
    /// The file is larger than the limit.
    #[error("the file `{path}` is larger than the {limit}-byte limit")]
    TooLarge {
        /// The file.
        path: PathBuf,
        /// The limit, in bytes.
        limit: usize,
    },
    /// The file could not be read.
    #[error("the file `{path}` could not be read: {source}")]
    Read {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
    /// The file does not hold a list of domain names.
    #[error("the file `{path}` does not hold a domain list: {source}")]
    Invalid {
        /// The file.
        path: PathBuf,
        /// Why the list could not be parsed.
        #[source]
        source: ParseError,
    },
    /// The list holds fewer domain names than the service accepts.
    #[error("the list for `{path}` holds {count} domain names, fewer than the minimum of {min}")]
    TooFew {
        /// The file.
        path: PathBuf,
        /// The number of domain names in the list.
        count: usize,
        /// The minimum.
        min: usize,
    },
    /// The list is dated further ahead of the clock than a day: a server with a wrong clock
    /// wrote it.
    #[error(
        "the list for `{path}` is dated {updated_at} milliseconds after the Unix epoch, further ahead of the clock than a day"
    )]
    DatedAhead {
        /// The file.
        path: PathBuf,
        /// The list's date, in milliseconds since the Unix epoch.
        updated_at: i64,
    },
    /// The file could not be written.
    #[error("the file `{path}` could not be written: {source}")]
    Write {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
    /// The file could not be removed.
    #[error("the file `{path}` could not be removed: {source}")]
    Remove {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
}

impl StorageError {
    /// The error for a list the service refused for the storage file at `path`.
    pub(crate) fn refused(path: &Path, error: ListError) -> Self {
        match error {
            ListError::TooFew { count, min } => StorageError::TooFew {
                path: path.to_path_buf(),
                count,
                min,
            },
            ListError::DatedAhead { updated_at } => StorageError::DatedAhead {
                path: path.to_path_buf(),
                updated_at,
            },
        }
    }
}

/// What the service saw of the storage file the last time it looked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileState {
    /// There is no storage path, or the file was not looked at.
    Unknown,
    /// The file does not exist.
    Absent,
    /// The file exists, with its modification time and size.
    Present(Option<SystemTime>, u64),
}

/// A list read from the storage file.
#[derive(Debug)]
pub(crate) struct StoredList {
    pub domains: Domains,
    /// The file's modification time, in milliseconds since the Unix epoch.
    pub modified_at: Option<i64>,
    pub state: FileState,
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// How many numbers [`write`] tries before the storage directory holds too many temporary files.
const TEMP_ATTEMPTS: u64 = 4;

pub(crate) fn state(path: &Path) -> FileState {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => FileState::Present(metadata.modified().ok(), metadata.len()),
        _ => FileState::Absent,
    }
}

/// Reads the storage file, and lets `accept` say whether its list may be used.
pub(crate) fn read_list(
    path: &Path,
    max_bytes: usize,
    accept: impl Fn(&Domains, Option<i64>) -> Result<(), ListError>,
) -> Result<StoredList, StorageError> {
    let state = state(path);
    let FileState::Present(modified, len) = state else {
        return Err(read_error(
            path,
            io::Error::new(io::ErrorKind::NotFound, "the file does not exist"),
        ));
    };
    if len > max_bytes as u64 {
        return Err(StorageError::TooLarge {
            path: path.to_path_buf(),
            limit: max_bytes,
        });
    }
    let bytes = read_bytes(path, max_bytes).map_err(|source| read_error(path, source))?;
    let domains = Domains::parse_json(&bytes).map_err(|source| StorageError::Invalid {
        path: path.to_path_buf(),
        source,
    })?;
    let modified_at = modified
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|since| i64::try_from(since.as_millis()).ok());
    accept(&domains, modified_at).map_err(|error| StorageError::refused(path, error))?;
    Ok(StoredList {
        domains,
        modified_at,
        state,
    })
}

/// Reads at most `max_bytes` of a regular file.
pub(crate) fn read_bytes(path: &Path, max_bytes: usize) -> Result<Vec<u8>, io::Error> {
    // Only a regular file is read: opening a pipe blocks the thread until something writes to it.
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    let file = File::open(path)?;
    // The length is a hint only: the limit holds while reading, whatever the file says.
    let length = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    let mut bytes = Vec::with_capacity(length.min(max_bytes as u64) as usize);
    file.take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("the file is larger than {max_bytes} bytes"),
        ));
    }
    Ok(bytes)
}

fn read_error(path: &Path, source: io::Error) -> StorageError {
    StorageError::Read {
        path: path.to_path_buf(),
        source,
    }
}

/// Replaces the file's content with `bytes`, atomically: readers see the old content or the new
/// one, never a half-written file.
pub(crate) fn write(path: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    let first = TEMP_COUNTER.fetch_add(TEMP_ATTEMPTS, Ordering::Relaxed);
    write_from(path, bytes, first)
}

/// [`write`] with the first number to try, for tests.
fn write_from(path: &Path, bytes: &[u8], first: u64) -> Result<(), StorageError> {
    let write_error = |source| StorageError::Write {
        path: path.to_path_buf(),
        source,
    };
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(directory).map_err(&write_error)?;

    let name = path
        .file_name()
        .map_or_else(|| "domains".into(), |name| name.to_string_lossy().into_owned());
    // A temporary file that an earlier run left behind is in the way of one number only.
    for counter in first..first + TEMP_ATTEMPTS {
        let temporary = directory.join(format!(".{name}.{}.{counter}.tmp", std::process::id()));
        // A temporary file that exists is another call's, so it stays; the one this call
        // creates is its own to remove.
        let written = match write_temporary(&temporary, bytes) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            written => written,
        };
        written
            .and_then(|()| fs::rename(&temporary, path))
            .inspect_err(|_| {
                // Leave no temporary file behind.
                drop(fs::remove_file(&temporary));
            })
            .map_err(&write_error)?;

        // Make the rename itself durable where the platform supports syncing a directory.
        drop(File::open(directory).and_then(|directory| directory.sync_all()));
        return Ok(());
    }
    Err(write_error(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "temporary files of an earlier run are in the way",
    )))
}

fn write_temporary(temporary: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // The mode `file_put_contents` gets in PHP: 0666 before the umask, so other users may read it.
        options.mode(0o666);
    }
    #[cfg(not(unix))]
    let _ = &mut options;
    let mut file = options.open(temporary)?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub(crate) fn remove(path: &Path) -> Result<(), StorageError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(StorageError::Remove {
            path: path.to_path_buf(),
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "laravel-rust-disposable-domains-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&directory);
        directory.join("nested/domains.json")
    }

    /// The temporary files [`write`] uses after `after` other writes.
    fn temporary_paths(path: &Path, first: u64) -> Vec<PathBuf> {
        (first..first + TEMP_ATTEMPTS)
            .map(|counter| {
                path.parent().unwrap().join(format!(
                    ".{}.{}.{counter}.tmp",
                    path.file_name().unwrap().to_string_lossy(),
                    std::process::id()
                ))
            })
            .collect()
    }

    #[test]
    fn states_a_missing_file_as_absent() {
        let path = temp_path("missing");
        assert_eq!(state(&path), FileState::Absent);
        assert_eq!(state(&std::env::temp_dir()), FileState::Absent);
        assert!(matches!(
            read_list(&path, 100, |_, _| Ok(())),
            Err(StorageError::Read { .. })
        ));
        remove(&path).unwrap();
    }

    #[test]
    fn writes_atomically_and_reads_back() {
        let path = temp_path("write");
        let body = br#"["b.example","a.example"]"#;
        write(&path, body).unwrap();
        let stored = read_list(&path, 1024, |_, _| Ok(())).unwrap();
        assert_eq!(stored.domains, Domains::new(["a.example", "b.example"]));
        assert!(stored.modified_at.is_some_and(|at| at > 1_700_000_000_000));
        assert!(
            matches!(stored.state, FileState::Present(Some(_), len) if len as usize == body.len()),
            "{:?}",
            stored.state
        );

        write(&path, b"[]").unwrap();
        assert!(matches!(
            read_list(&path, 1024, |_, _| Ok(())),
            Err(StorageError::Invalid { .. })
        ));
        // A list the service refuses is reported with the file, and is not loaded.
        write(&path, br#"["a.example"]"#).unwrap();
        assert!(matches!(
            read_list(&path, 1024, |domains, _| Err(ListError::TooFew {
                count: domains.len(),
                min: 5
            })),
            Err(StorageError::TooFew { count: 1, min: 5, .. })
        ));
        // The date in the error is the file's own, read in the same call.
        let modified_at = fs::metadata(&path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap();
        let dated = read_list(&path, 1024, |_, modified_at| {
            Err(ListError::DatedAhead {
                updated_at: modified_at.unwrap_or_default(),
            })
        })
        .unwrap_err();
        assert_eq!(
            dated.to_string(),
            format!(
                "the list for `{}` is dated {} milliseconds after the Unix epoch, further ahead of the clock than a day",
                path.display(),
                modified_at.as_millis()
            )
        );
        let leftover: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftover.is_empty(), "{leftover:?}");

        remove(&path).unwrap();
        remove(&path).unwrap();
        assert_eq!(state(&path), FileState::Absent);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn leaves_a_temporary_file_of_an_earlier_run_alone() {
        let path = temp_path("stale");
        // Numbers no other write in this process uses.
        let first = 1 << 40;
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let stale = temporary_paths(&path, first);
        // Every number the write tries is taken by a file it did not create.
        for temporary in &stale {
            fs::write(temporary, b"half a list").unwrap();
        }
        assert!(matches!(
            write_from(&path, br#"["a.example"]"#, first),
            Err(StorageError::Write { source, .. }) if source.kind() == io::ErrorKind::AlreadyExists
        ));
        for temporary in &stale {
            assert_eq!(fs::read(temporary).unwrap(), b"half a list");
        }

        // Only the first number is taken: the write takes the next and leaves that file alone.
        let next = temporary_paths(&path, first + TEMP_ATTEMPTS);
        fs::write(&next[0], b"half a list").unwrap();
        write_from(&path, br#"["a.example"]"#, first + TEMP_ATTEMPTS).unwrap();
        assert_eq!(fs::read(&next[0]).unwrap(), b"half a list");
        assert_eq!(fs::read(&path).unwrap(), br#"["a.example"]"#);
        assert!(!next[1].exists());

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn enforces_the_size_limit() {
        let path = temp_path("limit");
        write(&path, br#"["a.example"]"#).unwrap();
        assert!(matches!(
            read_list(&path, 4, |_, _| Ok(())),
            Err(StorageError::TooLarge { .. })
        ));
        assert!(read_bytes(&path, 4).is_err());
        assert_eq!(read_bytes(&path, 13).unwrap(), br#"["a.example"]"#);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn reads_regular_files_only() {
        use std::os::unix::net::UnixListener;

        let directory = temp_path("socket").parent().unwrap().to_path_buf();
        fs::create_dir_all(&directory).unwrap();
        // A Unix socket: opening it to read would block or fail, never return a list.
        let socket = directory.join("list.sock");
        let _listener = UnixListener::bind(&socket).unwrap();
        assert!(matches!(
            read_bytes(&socket, 100),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput
        ));
        assert_eq!(state(&socket), FileState::Absent);
        assert!(matches!(
            read_bytes(&directory, 100),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput
        ));
        fs::remove_dir_all(directory).unwrap();
    }
}
