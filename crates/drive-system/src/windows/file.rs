//! The identity of a file: its volume, its number there and its times.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    FileBasicInfo, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO,
    FILE_READ_ATTRIBUTES,
};

use super::done;
use crate::disk::Identity;

/// Nanoseconds since 1970 of a time of Windows, which counts from 1601.
pub fn since_1970(ticks: i64) -> i64 {
    ticks
        .saturating_sub(116_444_736_000_000_000)
        .saturating_mul(100)
}

pub fn identity(path: &Path) -> io::Result<Identity> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    of(&file)
}

/// The identity of an open file or folder.
pub fn of(file: &File) -> io::Result<Identity> {
    let handle = file.as_raw_handle();
    // SAFETY: each call writes a structure of the size that it is told.
    unsafe {
        let mut i: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        done(GetFileInformationByHandle(handle, &mut i))?;
        let mut b: FILE_BASIC_INFO = std::mem::zeroed();
        let size = size_of::<FILE_BASIC_INFO>() as u32;
        let at = (&mut b as *mut FILE_BASIC_INFO).cast();
        done(GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            at,
            size,
        ))?;
        let two = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
        let mut number = two(i.nFileIndexHigh, i.nFileIndexLow);
        // ReFS has longer numbers. What does not fit becomes a digest of it.
        let mut id: FILE_ID_INFO = std::mem::zeroed();
        let size = size_of::<FILE_ID_INFO>() as u32;
        let at = (&mut id as *mut FILE_ID_INFO).cast();
        if GetFileInformationByHandleEx(handle, FileIdInfo, at, size) != 0 {
            let (low, high) = id.FileId.Identifier.split_at(8);
            let of = |b: &[u8]| u64::from_le_bytes(b.try_into().expect("8 bytes"));
            if of(high) != 0 {
                number = of(low) ^ of(high).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            }
        }
        Ok(Identity {
            device: i.dwVolumeSerialNumber.into(),
            number,
            size: two(i.nFileSizeHigh, i.nFileSizeLow),
            modified_ns: since_1970(b.LastWriteTime),
            changed_ns: since_1970(b.ChangeTime),
        })
    }
}
