//! The drive a folder is on, and Finder.

use super::super::DiskSpace;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSString, NSURL};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// The space on the drive a folder is on: what may be written there now.
/// Finder's "available" counts in what macOS would clear away for it, which
/// here was 40 GB more, and is no promise to a program that only writes.
/// `statfs` and not `statvfs`, which counts blocks in 32 bits on a Mac.
pub fn disk_space(path: &Path) -> Option<DiskSpace> {
    if !path.is_dir() {
        return None;
    }
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: a zeroed struct for the call to fill, and a NUL-terminated path
    // that outlives it.
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let unit = u64::from(s.f_bsize);
    let total = s.f_blocks * unit;
    (total > 0).then_some(DiskSpace {
        free: s.f_bavail * unit,
        total,
    })
}

/// Show a folder in Finder. One that Finder takes for a single thing, by a
/// name that ends as an app's does, is shown from the inside: opening it
/// would start it. On the main thread.
pub fn open_folder(path: &Path) -> Result<(), String> {
    let finder = NSWorkspace::sharedWorkspace();
    let at = NSString::from_str(&path.to_string_lossy());
    let shown = if finder.isFilePackageAtPath(&at) {
        finder.selectFile_inFileViewerRootedAtPath(None, &at)
    } else {
        finder.openURL(&NSURL::fileURLWithPath_isDirectory(&at, true))
    };
    shown
        .then_some(())
        .ok_or_else(|| format!("Finder would not open {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_has_room_and_one_that_is_not_there_has_none() {
        let here = std::env::current_dir().unwrap();
        let room = disk_space(&here).unwrap();
        assert!(room.total > 0 && room.free <= room.total);
        assert!(disk_space(Path::new("/no/such/folder/hp")).is_none());
        assert!(disk_space(&here.join("Cargo.toml")).is_none(), "a file");
    }
}
