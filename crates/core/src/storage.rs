use std::fs::{self, File, Metadata, OpenOptions};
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
    /// The list holds more domain names than the service reads.
    #[error("the list for `{path}` holds {count} domain names, more than the limit of {limit}")]
    TooMany {
        /// The file.
        path: PathBuf,
        /// The number of domain names in the list.
        count: usize,
        /// The limit.
        limit: usize,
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
            ListError::TooMany { count, limit } => StorageError::TooMany {
                path: path.to_path_buf(),
                count,
                limit,
            },
            ListError::TooLarge { limit } => StorageError::TooLarge {
                path: path.to_path_buf(),
                limit,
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

const NOT_A_REGULAR_FILE: &str = "not a regular file";

/// Looks at the storage file. An error means the path cannot be a storage file now: something is
/// there that is not a regular file, or it cannot be inspected. A path where nothing is is
/// [`FileState::Absent`].
pub(crate) fn state(path: &Path) -> io::Result<FileState> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            Ok(FileState::Present(metadata.modified().ok(), metadata.len()))
        }
        Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidInput, NOT_A_REGULAR_FILE)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(FileState::Absent),
        Err(error) => Err(error),
    }
}

/// Reads the storage file, and lets `accept` say whether its list may be used.
///
/// The list and its date come from one open file, so they belong together whoever replaces the
/// file meanwhile.
pub(crate) fn read_list(
    path: &Path,
    max_bytes: usize,
    accept: impl Fn(&Domains, Option<i64>) -> Result<(), ListError>,
) -> Result<StoredList, StorageError> {
    let (file, metadata) = open_regular(path).map_err(|source| read_error(path, source))?;
    let bytes = read_bounded(path, file, &metadata, max_bytes)?;
    let domains = Domains::parse_json(&bytes).map_err(|source| StorageError::Invalid {
        path: path.to_path_buf(),
        source,
    })?;
    let modified_at = modified_at(&metadata);
    accept(&domains, modified_at).map_err(|error| StorageError::refused(path, error))?;
    Ok(StoredList {
        domains,
        modified_at,
        state: FileState::Present(metadata.modified().ok(), metadata.len()),
    })
}

/// Reads at most `max_bytes` of a regular file.
pub(crate) fn read_bytes(path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    let (file, metadata) = open_regular(path)?;
    read_bounded(path, file, &metadata, max_bytes).map_err(|error| match error {
        StorageError::Read { source, .. } => source,
        StorageError::TooLarge { .. } => {
            io::Error::new(io::ErrorKind::FileTooLarge, "the file is larger than the limit")
        }
        error => io::Error::other(error.to_string()),
    })
}

/// Opens the file without waiting for a writer, and says what was opened. The kind of file is
/// read from the open file itself, not from the path checked earlier, so a pipe swapped in
/// between is refused and never blocked on.
fn open_regular(path: &Path) -> io::Result<(File, Metadata)> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Opening a pipe for reading waits for a writer unless the open is nonblocking.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, NOT_A_REGULAR_FILE));
    }
    Ok((file, metadata))
}

fn read_bounded(
    path: &Path,
    file: File,
    metadata: &Metadata,
    max_bytes: usize,
) -> Result<Vec<u8>, StorageError> {
    if metadata.len() > max_bytes as u64 {
        return Err(StorageError::TooLarge {
            path: path.to_path_buf(),
            limit: max_bytes,
        });
    }
    // The length is a hint only: the limit holds while reading, whatever the file says.
    let mut bytes = Vec::with_capacity(metadata.len().min(max_bytes as u64) as usize);
    file.take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|source| read_error(path, source))?;
    if bytes.len() > max_bytes {
        return Err(StorageError::TooLarge {
            path: path.to_path_buf(),
            limit: max_bytes,
        });
    }
    Ok(bytes)
}

/// The file's modification time, in milliseconds since the Unix epoch.
fn modified_at(metadata: &Metadata) -> Option<i64> {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|since| i64::try_from(since.as_millis()).ok())
}

fn read_error(path: &Path, source: io::Error) -> StorageError {
    StorageError::Read {
        path: path.to_path_buf(),
        source,
    }
}

/// Replaces the file's content with `bytes`, atomically: readers see the old content or the new
/// one, never a half-written file. The new file gets `modified` as its modification time, when
/// given: the date of the list, so that a reader of the file dates it the same as its writer. The
/// date is set before the file bears its name, so no reader meets the list under another date; a
/// file system that refuses the date refuses the write.
///
/// Returns what the file is now, read from the file this call wrote.
pub(crate) fn write(
    path: &Path,
    bytes: &[u8],
    modified: Option<SystemTime>,
) -> Result<FileState, StorageError> {
    let first = TEMP_COUNTER.fetch_add(TEMP_ATTEMPTS, Ordering::Relaxed);
    write_from(path, bytes, modified, first)
}

/// [`write`] with the first number to try, for tests.
fn write_from(
    path: &Path,
    bytes: &[u8],
    modified: Option<SystemTime>,
    first: u64,
) -> Result<FileState, StorageError> {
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
        let file = match write_temporary(&temporary, path, bytes) {
            // A temporary file that exists is another call's, so it stays. Nothing was created.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(source) => return Err(write_error(source)),
            // From here on the temporary file is this call's.
            Ok(file) => file,
        };
        let written = (|| {
            if let Some(modified) = modified {
                // This goes through the same path-bearing write error and cleanup as rename.
                file.set_modified(modified)?;
            }
            let metadata = file.metadata()?;
            fs::rename(&temporary, path)?;
            Ok(metadata)
        })();
        match written {
            Ok(metadata) => {
                // Make the rename itself durable where the platform supports syncing a directory.
                drop(File::open(directory).and_then(|directory| directory.sync_all()));
                return Ok(FileState::Present(metadata.modified().ok(), metadata.len()));
            }
            Err(source) => {
                // Leave no temporary file behind, only the one this call created.
                drop(fs::remove_file(&temporary));
                return Err(write_error(source));
            }
        }
    }
    Err(write_error(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "temporary files of an earlier run are in the way",
    )))
}

/// Writes `bytes` to a new temporary file next to `path`, and returns the file, synced. A file
/// that exists keeps its permissions, as writing it in place would. A new one gets what
/// `file_put_contents` gets in PHP. A file that could not be written completely is removed.
fn write_temporary(temporary: &Path, path: &Path, bytes: &[u8]) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // 0666 before the umask for a new file; the mode of the file that is replaced otherwise.
        // The permissions are set at creation, so the list is never readable before it is complete.
        let mode = fs::metadata(path)
            .map(|metadata| metadata.permissions().mode() & 0o7777)
            .unwrap_or(0o666);
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = path;
    let mut file = options.open(temporary)?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(fs::remove_file(temporary));
        return Err(error);
    }
    Ok(file)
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
    fn states_a_missing_file_as_absent_and_anything_else_as_unusable() {
        let path = temp_path("missing");
        assert_eq!(state(&path).unwrap(), FileState::Absent);
        // A directory where the file should be is not "no file": it cannot become one.
        assert!(matches!(
            state(&std::env::temp_dir()),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput && error.to_string().contains("regular file")
        ));
        assert!(matches!(
            read_list(&path, 100, |_, _| Ok(())),
            Err(StorageError::Read { .. })
        ));
        assert!(matches!(
            read_list(&std::env::temp_dir(), 100, |_, _| Ok(())),
            Err(StorageError::Read { source, .. }) if source.kind() == io::ErrorKind::InvalidInput
        ));
        remove(&path).unwrap();
    }

    #[test]
    fn writes_atomically_and_reads_back() {
        let path = temp_path("write");
        let body = br#"["b.example","a.example"]"#;
        write(&path, body, None).unwrap();
        let stored = read_list(&path, 1024, |_, _| Ok(())).unwrap();
        assert_eq!(stored.domains, Domains::new(["a.example", "b.example"]));
        assert!(stored.modified_at.is_some_and(|at| at > 1_700_000_000_000));
        assert!(
            matches!(stored.state, FileState::Present(Some(_), len) if len as usize == body.len()),
            "{:?}",
            stored.state
        );

        // The file gets the date of the list it holds.
        let dated = UNIX_EPOCH + std::time::Duration::from_millis(1_500_000_000_123);
        write(&path, body, Some(dated)).unwrap();
        assert_eq!(
            read_list(&path, 1024, |_, _| Ok(())).unwrap().modified_at,
            Some(1_500_000_000_123)
        );

        write(&path, b"[]", None).unwrap();
        assert!(matches!(
            read_list(&path, 1024, |_, _| Ok(())),
            Err(StorageError::Invalid { .. })
        ));
        // A list the service refuses is reported with the file, and is not loaded.
        write(&path, br#"["a.example"]"#, None).unwrap();
        assert!(matches!(
            read_list(&path, 1024, |domains, _| Err(ListError::TooFew {
                count: domains.len(),
                min: 5
            })),
            Err(StorageError::TooFew { count: 1, min: 5, .. })
        ));
        assert!(matches!(
            read_list(&path, 1024, |domains, _| Err(ListError::TooMany {
                count: domains.len(),
                limit: 5
            })),
            Err(StorageError::TooMany {
                count: 1,
                limit: 5,
                ..
            })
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
        assert_eq!(state(&path).unwrap(), FileState::Absent);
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
            write_from(&path, br#"["a.example"]"#, None, first),
            Err(StorageError::Write { source, .. }) if source.kind() == io::ErrorKind::AlreadyExists
        ));
        for temporary in &stale {
            assert_eq!(fs::read(temporary).unwrap(), b"half a list");
        }

        // Only the first number is taken: the write takes the next and leaves that file alone.
        let next = temporary_paths(&path, first + TEMP_ATTEMPTS);
        fs::write(&next[0], b"half a list").unwrap();
        write_from(&path, br#"["a.example"]"#, None, first + TEMP_ATTEMPTS).unwrap();
        assert_eq!(fs::read(&next[0]).unwrap(), b"half a list");
        assert_eq!(fs::read(&path).unwrap(), br#"["a.example"]"#);
        assert!(!next[1].exists());

        // A file that cannot be replaced is an error, and no temporary file is left next to it.
        let blocked = path.parent().unwrap().join("blocked");
        let directory = blocked.join("domains.json");
        fs::create_dir_all(&directory).unwrap();
        assert!(matches!(
            write(&directory, br#"[]"#, None),
            Err(StorageError::Write { .. })
        ));
        let leftovers = fs::read_dir(&blocked)
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .count();
        assert_eq!(leftovers, 0);
        fs::remove_dir_all(&blocked).unwrap();

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn enforces_the_size_limit() {
        let path = temp_path("limit");
        write(&path, br#"["a.example"]"#, None).unwrap();
        assert!(matches!(
            read_list(&path, 4, |_, _| Ok(())),
            Err(StorageError::TooLarge { .. })
        ));
        assert!(matches!(
            read_bytes(&path, 4),
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge
        ));
        assert_eq!(read_bytes(&path, 13).unwrap(), br#"["a.example"]"#);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_file_keeps_its_permissions_and_a_new_one_gets_phps() {
        use std::os::unix::fs::PermissionsExt;

        let path = temp_path("mode");
        // An owner-only file is not opened up to the group by an update.
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, br#"["a.example"]"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        write(&path, br#"["b.example"]"#, None).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);

        // A new file gets what `file_put_contents` gets: 0666 before the umask.
        let fresh = path.with_file_name("fresh.json");
        write(&fresh, br#"["b.example"]"#, None).unwrap();
        let mode = fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
        assert!(mode & 0o600 == 0o600 && mode & !0o666 == 0, "{mode:o}");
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
        assert!(read_bytes(&socket, 100).is_err());
        assert_eq!(state(&socket).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert!(matches!(
            read_bytes(&directory, 100),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput
        ));

        // A pipe with no writer: opening it for reading would wait forever.
        let pipe = directory.join("list.fifo");
        if std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .is_ok_and(|status| status.success())
        {
            assert!(matches!(
                read_bytes(&pipe, 100),
                Err(error) if error.kind() == io::ErrorKind::InvalidInput
            ));
            assert!(state(&pipe).is_err());
        }
        fs::remove_dir_all(directory).unwrap();
    }
}
