use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::list::{Domains, ParseError};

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
pub(crate) struct StoredList {
    pub domains: Domains,
    /// The file's modification time, in seconds since the Unix epoch.
    pub modified_at: Option<i64>,
    pub state: FileState,
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn state(path: &Path) -> FileState {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => FileState::Present(metadata.modified().ok(), metadata.len()),
        _ => FileState::Absent,
    }
}

pub(crate) fn read_list(path: &Path, max_bytes: usize) -> Result<StoredList, StorageError> {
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
        .map(|since| since.as_secs() as i64);
    Ok(StoredList {
        domains,
        modified_at,
        state,
    })
}

pub(crate) fn read_bytes(path: &Path, max_bytes: usize) -> Result<Vec<u8>, io::Error> {
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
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
    let temporary = directory.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = write_temporary(&temporary, bytes).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        // Leave no temporary file behind.
        drop(fs::remove_file(&temporary));
    }
    result.map_err(&write_error)?;

    // Make the rename itself durable where the platform supports syncing a directory.
    drop(File::open(directory).and_then(|directory| directory.sync_all()));
    Ok(())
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

    #[test]
    fn states_a_missing_file_as_absent() {
        let path = temp_path("missing");
        assert_eq!(state(&path), FileState::Absent);
        assert_eq!(state(&std::env::temp_dir()), FileState::Absent);
        assert!(matches!(read_list(&path, 100), Err(StorageError::Read { .. })));
        remove(&path).unwrap();
    }

    #[test]
    fn writes_atomically_and_reads_back() {
        let path = temp_path("write");
        let body = br#"["b.example","a.example"]"#;
        write(&path, body).unwrap();
        let stored = read_list(&path, 1024).unwrap();
        assert_eq!(stored.domains, Domains::new(["a.example", "b.example"]));
        assert!(stored.modified_at.is_some_and(|at| at > 1_700_000_000));
        assert!(
            matches!(stored.state, FileState::Present(Some(_), len) if len as usize == body.len()),
            "{:?}",
            stored.state
        );

        write(&path, b"[]").unwrap();
        assert!(matches!(
            read_list(&path, 1024),
            Err(StorageError::Invalid { .. })
        ));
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
    fn enforces_the_size_limit() {
        let path = temp_path("limit");
        write(&path, br#"["a.example"]"#).unwrap();
        assert!(matches!(read_list(&path, 4), Err(StorageError::TooLarge { .. })));
        assert!(read_bytes(&path, 4).is_err());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
