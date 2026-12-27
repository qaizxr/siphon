use std::{
    fs::{self, Metadata},
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Identity of the regular file published by a completed download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PublishedOutput {
    path: PathBuf,
    identity: FileIdentity,
    len: u64,
    modified: SystemTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileIdentity {
    #[cfg(windows)]
    Windows { volume_serial: u32, file_index: u64 },
    #[cfg(unix)]
    Unix { dev: u64, ino: u64 },
}

impl FileIdentity {
    fn from_metadata(path: &Path, meta: &Metadata) -> io::Result<Self> {
        #[cfg(windows)]
        {
            let _ = meta;
            windows_file_identity(path)
        }
        #[cfg(unix)]
        {
            let _ = path;
            use std::os::unix::fs::MetadataExt;
            Ok(Self::Unix {
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (path, meta);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "file identity is unavailable",
            ))
        }
    }
}

#[cfg(windows)]
fn windows_file_identity(path: &Path) -> io::Result<FileIdentity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let file = fs::File::open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION {
        dwFileAttributes: 0,
        ftCreationTime: FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        },
        ftLastAccessTime: FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        },
        ftLastWriteTime: FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        },
        dwVolumeSerialNumber: 0,
        nFileSizeHigh: 0,
        nFileSizeLow: 0,
        nNumberOfLinks: 0,
        nFileIndexHigh: 0,
        nFileIndexLow: 0,
    };
    // SAFETY: `file` keeps the handle valid and `info` is a valid writable
    // BY_HANDLE_FILE_INFORMATION for the duration of the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(FileIdentity::Windows {
        volume_serial: info.dwVolumeSerialNumber,
        file_index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    })
}

impl PublishedOutput {
    pub(super) fn capture(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "published output is not a regular file",
            ));
        }
        Ok(Self {
            path: path.to_path_buf(),
            identity: FileIdentity::from_metadata(path, &meta)?,
            len: meta.len(),
            modified: meta.modified()?,
        })
    }

    fn matches(&self, path: &Path, meta: &Metadata) -> bool {
        self.path == path
            && meta.file_type().is_file()
            && self.len == meta.len()
            && meta.modified().ok() == Some(self.modified)
            && FileIdentity::from_metadata(path, meta).ok() == Some(self.identity)
    }
}

pub(super) fn record_published_output(path: &Path) -> Option<PublishedOutput> {
    match PublishedOutput::capture(path) {
        Ok(output) => Some(output),
        Err(err) => {
            log::warn!(
                "Could not record published output identity for {}: {err}",
                path.display()
            );
            None
        }
    }
}

/// Returns `Ok(false)` when the path no longer exists, `Ok(true)` when it is
/// still the exact regular file recorded at publication, and `Err` when
/// deletion cannot be proven safe.
pub(super) fn check_published_output(
    path: &Path,
    expected: Option<&PublishedOutput>,
) -> Result<bool, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(format!(
                "Refusing to delete {}: could not verify the published file ({err})",
                path.display()
            ));
        }
    };
    let Some(expected) = expected else {
        return Err(format!(
            "Refusing to delete {}: published file identity is unavailable",
            path.display()
        ));
    };
    if !expected.matches(path, &meta) {
        return Err(format!(
            "Refusing to delete {}: it is no longer the published regular file",
            path.display()
        ));
    }
    Ok(true)
}
