//! Calls to the operating system that the standard library does not offer:
//! memory available and used, the memory limit of a control group, interrupt
//! signals (AR-5), which work package P2a-4 fills in, and what tells one file
//! from another ([`file_id`]).
//!
//! This is one of the two modules of the workspace where `unsafe` code is
//! allowed (QR-15); the other is `cast` in lasr-core.
//! Every `unsafe` block added here carries a `// SAFETY:` comment that states
//! why it is sound, which `clippy::undocumented_unsafe_blocks` enforces.
//!
//! The list of files allowed to contain `unsafe` is in
//! `crates/lasr-cli/tests/workspace_rules.rs`. Splitting this module into
//! several files, for example one per operating system, means updating that
//! list.

use std::path::Path;

/// What a disk calls a file or a directory: the same by every path that leads
/// to it, also by a hard link or another mount of its disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileId {
    disk: u64,
    file: u128,
}

/// The identity of what is there, links followed. `None` when nothing is, or
/// when its disk gives none, as some shares do.
#[cfg(unix)]
pub fn file_id(path: &Path) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    let found = std::fs::metadata(path).ok()?;
    (found.ino() != 0).then(|| FileId {
        disk: found.dev(),
        file: found.ino().into(),
    })
}

/// The identity of what is there, links followed. `None` when nothing is, or
/// when its disk gives none, as some shares do.
#[cfg(windows)]
pub fn file_id(path: &Path) -> Option<FileId> {
    use std::mem::{size_of, zeroed};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FileIdInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx,
    };

    // No access is asked for, so that a file that another program holds is
    // opened too; the flag opens directories.
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let handle = file.as_raw_handle() as isize;

    // SAFETY: the structure holds integers alone, for which zeros are valid.
    let mut found: FILE_ID_INFO = unsafe { zeroed() };
    // SAFETY: `file` keeps the handle open, and the system writes at most the
    // size given, that of the structure, to which the pointer is valid.
    let done = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&raw mut found).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    let number = u128::from_le_bytes(found.FileId.Identifier);
    if done != 0 && number != 0 && number != u128::MAX {
        return Some(FileId {
            disk: found.VolumeSerialNumber,
            file: number,
        });
    }
    // Disks such as FAT have the short number alone.
    // SAFETY: as above, integers alone.
    let mut found: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
    // SAFETY: the handle is open, and the pointer valid for the structure that
    // the function writes.
    let done = unsafe { GetFileInformationByHandle(handle, &raw mut found) };
    let file = (u64::from(found.nFileIndexHigh) << 32) | u64::from(found.nFileIndexLow);
    (done != 0 && file != 0 && file != u64::MAX).then(|| FileId {
        disk: found.dwVolumeSerialNumber.into(),
        file: file.into(),
    })
}

/// Sends a file to its disk with `fsync`, which leaves it in the memory of the
/// disk itself. `File::sync_all` asks macOS for more (`F_FULLFSYNC`), which some
/// shares refuse, and does not fall back to this.
#[cfg(target_os = "macos")]
pub fn fsync(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    loop {
        // SAFETY: `file` keeps the descriptor open, and no memory is passed.
        if unsafe { libc::fsync(file.as_raw_fd()) } == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
