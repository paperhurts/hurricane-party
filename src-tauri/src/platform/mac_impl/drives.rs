//! The drive a folder is on, and Finder.
//!
//! A drive's id is its volume UUID, which Disk Utility shows and which
//! travels with a stick from one place under `/Volumes` to the next (D143,
//! D272). A stick with no UUID of its own has one that macOS makes from its
//! serial number, the same each time.
//!
//! **A FAT stick can be mounted with a random one instead.** What mounts FAT
//! (FSKit) does that when it takes the stick's own for in use: with a copy of
//! the stick in beside it, and on macOS 15 with the stick itself just taken
//! out and put back. What macOS read off the stick before it mounted it is
//! still the right one, and Disk Arbitration has that (`probed`).

use super::super::{DiskSpace, Volume};
use super::tree::apart;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSString, NSURL};
use std::ffi::{c_char, c_void, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Not a drive a root lives on: a disc, as on Windows.
const DISCS: [&[u8]; 3] = [b"cd9660", b"udf", b"cddafs"];
const FAT: &[u8] = b"msdos";

type Uuid = [u8; 16];
/// Something of Core Foundation's.
type Ref = *const c_void;

/// `CFUUIDBytes`.
#[repr(C)]
struct Bytes(Uuid);

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFDictionaryGetValue(of: Ref, key: Ref) -> Ref;
    fn CFUUIDGetUUIDBytes(uuid: Ref) -> Bytes;
    fn CFRelease(what: Ref);
}

#[link(name = "DiskArbitration", kind = "framework")]
extern "C" {
    static kDADiskDescriptionVolumeUUIDKey: Ref;
    fn DASessionCreate(allocator: Ref) -> Ref;
    fn DADiskCreateFromBSDName(allocator: Ref, session: Ref, name: *const c_char) -> Ref;
    fn DADiskCopyDescription(disk: Ref) -> Ref;
}

/// What macOS says of the filesystem a path is on.
fn filesystem(path: &Path) -> Option<libc::statfs> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: a zeroed struct for the call to fill, and a NUL-terminated path
    // that outlives it.
    unsafe {
        let mut s: libc::statfs = std::mem::zeroed();
        (libc::statfs(c.as_ptr(), &mut s) == 0).then_some(s)
    }
}

fn text(s: &[libc::c_char]) -> &[u8] {
    // SAFETY: the same bytes, by their other name.
    let s = unsafe { std::slice::from_raw_parts(s.as_ptr().cast::<u8>(), s.len()) };
    &s[..s.iter().position(|b| *b == 0).unwrap_or(s.len())]
}

/// Where a drive is mounted, if it is one a root can be followed on: not a
/// network share, which is not asked, since asking one whose server has gone
/// can take a long time; not a disc; and not a drive as it was once, which
/// has the id of the one it is of.
fn mounted_at(s: &libc::statfs) -> Option<PathBuf> {
    let flags = s.f_flags as libc::c_int;
    let drive = flags & libc::MNT_LOCAL != 0
        && flags & libc::MNT_SNAPSHOT == 0
        && !DISCS.contains(&text(&s.f_fstypename));
    drive.then(|| PathBuf::from(std::ffi::OsStr::from_bytes(text(&s.f_mntonname))))
}

/// The UUID the volume is mounted with.
fn mounted_with(s: &libc::statfs) -> Option<Uuid> {
    /// What `getattrlist` fills: how much it wrote, then what was asked for.
    #[repr(C)]
    struct Answer {
        length: u32,
        uuid: Uuid,
    }
    // SAFETY: structs of plain numbers, a NUL-terminated path that outlives
    // the call, and the kernel is told how much room there is.
    unsafe {
        let mut ask: libc::attrlist = std::mem::zeroed();
        ask.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        ask.volattr = libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID;
        let mut answer: Answer = std::mem::zeroed();
        let room = std::mem::size_of::<Answer>();
        let (what, to) = ((&raw mut ask).cast(), (&raw mut answer).cast());
        let failed = libc::getattrlist(s.f_mntonname.as_ptr(), what, to, room, 0) != 0;
        (!failed && answer.length as usize == room).then_some(answer.uuid)
    }
}

/// The UUID macOS read off the drive before it mounted it.
fn probed(s: &libc::statfs) -> Option<Uuid> {
    let none = std::ptr::null();
    // SAFETY: a NUL-terminated name that outlives the call. Each thing made
    // here is asked only if it is there, and let go of once; the UUID is the
    // description's own, and its bytes are copied out before that goes.
    unsafe {
        let session = DASessionCreate(none);
        let disk = match session.is_null() {
            true => none,
            false => DADiskCreateFromBSDName(none, session, s.f_mntfromname.as_ptr()),
        };
        let said = match disk.is_null() {
            true => none,
            false => DADiskCopyDescription(disk),
        };
        let uuid = match said.is_null() {
            true => none,
            false => CFDictionaryGetValue(said, kDADiskDescriptionVolumeUUIDKey),
        };
        let uuid = (!uuid.is_null()).then(|| CFUUIDGetUUIDBytes(uuid).0);
        let made = [said, disk, session];
        made.into_iter()
            .filter(|r| !r.is_null())
            .for_each(|r| CFRelease(r));
        uuid
    }
}

/// Which UUID is the drive's own. One made from a serial number says so (it
/// is a version 3), and FAT has no other kind: any other is this mount's
/// alone, and kept as a root's mark it would never be seen again. So a FAT
/// drive with none that was made from its serial has no id.
fn its_own(fat: bool, mounted: Uuid, probed: impl FnOnce() -> Option<Uuid>) -> Option<Uuid> {
    let from_serial = |u: &Uuid| u[6] >> 4 == 3;
    if fat && !from_serial(&mounted) {
        return probed().filter(from_serial);
    }
    (mounted != [0; 16]).then_some(mounted)
}

/// The UUID of a mounted drive, as Disk Utility writes it.
fn uuid_of(s: &libc::statfs) -> Option<String> {
    let fat = text(&s.f_fstypename) == FAT;
    let u = its_own(fat, mounted_with(s)?, || probed(s))?;
    let hex: String = u.iter().map(|b| format!("{b:02X}")).collect();
    let part = |r: std::ops::Range<usize>| &hex[r];
    Some(format!(
        "{}-{}-{}-{}-{}",
        part(0..8),
        part(8..12),
        part(12..16),
        part(16..20),
        part(20..32)
    ))
}

/// The drive a folder is on and where that is mounted. None on the Mac's own
/// disk: macOS mounts what is written there (`/System/Volumes/Data`) where no
/// path leads through, and it is not a drive that comes and goes.
///
/// The mount is given in the letters `path` has for it, which can be others
/// than macOS uses for the same name (`apart`).
pub fn volume_of(path: &Path) -> Option<Volume> {
    if !path.is_dir() {
        return None;
    }
    let drive = filesystem(path)?;
    let mount = mounted_at(&drive)?;
    let same: PathBuf = path.iter().take(mount.iter().count()).collect();
    let plain = |p: &Path| apart(&p.to_string_lossy());
    if plain(&same) != plain(&mount) {
        return None;
    }
    Some(Volume {
        id: uuid_of(&drive)?,
        mount: same,
    })
}

/// Where a drive with this UUID is mounted now.
pub fn mounts_of(id: &str) -> Vec<PathBuf> {
    let all = mounts();
    let drives = all.iter().filter_map(|s| Some((mounted_at(s)?, s)));
    let its = drives.filter(|(_, s)| uuid_of(s).is_some_and(|has| has == id));
    its.map(|(at, _)| at).collect()
}

fn mounts() -> Vec<libc::statfs> {
    // SAFETY: asked for a number first, then given room for that many and
    // some more, of plain numbers, and told how much room there is.
    unsafe {
        let there = libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT).max(0) as usize;
        let mut all: Vec<libc::statfs> = (0..there + 8).map(|_| std::mem::zeroed()).collect();
        let room = std::mem::size_of_val(all.as_slice()) as libc::c_int;
        let got = libc::getfsstat(all.as_mut_ptr(), room, libc::MNT_NOWAIT);
        all.truncate(got.max(0) as usize);
        all
    }
}

/// The space on the drive a folder is on: what may be written there now.
/// Finder's "available" counts in what macOS would clear away for it, which
/// here was 40 GB more, and is no promise to a program that only writes.
/// `statfs` and not `statvfs`, which counts blocks in 32 bits on a Mac.
pub fn disk_space(path: &Path) -> Option<DiskSpace> {
    if !path.is_dir() {
        return None;
    }
    let s = filesystem(path)?;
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
    use super::super::stick::Stick;
    use super::*;

    #[test]
    fn a_folder_has_room_and_one_that_is_not_there_has_none() {
        let here = std::env::current_dir().unwrap();
        let room = disk_space(&here).unwrap();
        assert!(room.total > 0 && room.free <= room.total);
        assert!(disk_space(Path::new("/no/such/folder/hp")).is_none());
        assert!(disk_space(&here.join("Cargo.toml")).is_none(), "a file");
    }

    /// The Mac's own disk is no drive to follow: a root there is there when
    /// its folder is.
    #[test]
    fn a_folder_on_the_macs_own_disk_is_on_no_drive() {
        let home = std::env::home_dir().unwrap();
        for at in [home.as_path(), Path::new("/"), Path::new("/Volumes")] {
            assert_eq!(volume_of(at), None, "{}", at.display());
        }
        assert_eq!(volume_of(Path::new("/no/such/folder/hp")), None);
        assert!(mounts_of("").is_empty());
    }

    /// D143, on every format a stick comes in: one id wherever it is
    /// mounted, and none of another's. The place's name has an accent, which
    /// macOS may hand back in other letters than it was given.
    #[test]
    fn a_stick_is_known_wherever_it_is_mounted() {
        use super::super::super::WindowPlatform;
        let p = &super::super::MacPlatform;
        let formats = ["ExFAT", "MS-DOS FAT32", "HFS+", "APFS"];
        std::thread::scope(|s| {
            for (i, format) in formats.into_iter().enumerate() {
                s.spawn(move || {
                    let stick = Stick::new(&format!("known-{i}"), format);
                    let first = stick.plug("Cl\u{e9}");
                    let music = first.join("Music");
                    std::fs::create_dir(&music).unwrap();
                    let there = volume_of(&music).unwrap();
                    assert_eq!(there.mount, first, "{format}");
                    assert_eq!(volume_of(&first), Some(there.clone()), "{format}");
                    assert_eq!(stick.mounts(&there.id).len(), 1, "{format}");
                    assert!(p.root_here(&music, Some(&there.id)), "{format}");
                    assert!(p.root_here(&music, None), "{format}");
                    assert!(!p.root_here(&music, Some("another")), "{format}");

                    assert!(stick.eject(&first), "{format}");
                    assert!(stick.mounts(&there.id).is_empty(), "{format}");
                    assert!(
                        !p.root_here(&first, Some(&there.id)),
                        "{format}: left behind"
                    );

                    let second = stick.plug("elsewhere");
                    let again = volume_of(&second.join("Music"));
                    let id = again.map(|v| v.id);
                    assert_eq!(id, Some(there.id.clone()), "{format}: {}", seen(&second));
                    assert_eq!(stick.mounts(&there.id), [second], "{format}");
                });
            }
        });
    }

    /// Both UUIDs macOS has for what is mounted there, for a test that fails
    /// on a Mac nobody can look at.
    fn seen(at: &Path) -> String {
        let s = filesystem(at).unwrap();
        let (kind, from) = (text(&s.f_fstypename), text(&s.f_mntfromname));
        let (kind, from) = (String::from_utf8_lossy(kind), String::from_utf8_lossy(from));
        let (mounted, probed) = (mounted_with(&s), probed(&s));
        format!("{kind} from {from}, mounted with {mounted:02X?}, probed {probed:02X?}")
    }

    /// A stick and a copy of it, both in: macOS 26 mounts the second with a
    /// random UUID every time, as macOS 15 does a stick put straight back. A
    /// macOS that does not would pass this without `probed` being asked.
    #[test]
    fn a_fat_stick_keeps_its_id_when_macos_mounts_it_with_another() {
        let stick = Stick::new("fat", "MS-DOS FAT32");
        let alike = stick.copy("fat-alike");
        let (one, two) = (stick.plug("in"), alike.plug("in"));
        let id = volume_of(&one).unwrap().id;
        let copys = volume_of(&two).map(|v| v.id);
        assert_eq!(copys, Some(id.clone()), "{}", seen(&two));
        assert_eq!(stick.mounts(&id), [one]);
        assert_eq!(alike.mounts(&id), [two]);
    }

    /// A random UUID is never a FAT stick's id: a root marked with one would
    /// not be known again. An APFS drive's own is a random one.
    #[test]
    fn a_uuid_that_is_only_this_mounts_is_no_id() {
        let of = |version: u8, rest: u8| {
            let mut u = [rest; 16];
            u[6] = version << 4;
            u
        };
        let (serial, random) = (of(3, 1), of(4, 2));
        let not_asked = || -> Option<Uuid> { panic!("asked") };
        assert_eq!(its_own(true, serial, not_asked), Some(serial));
        assert_eq!(its_own(true, random, || Some(serial)), Some(serial));
        assert_eq!(its_own(true, random, || Some(of(4, 3))), None);
        assert_eq!(its_own(true, random, || None), None);
        assert_eq!(its_own(true, [0; 16], || None), None);
        assert_eq!(its_own(false, random, not_asked), Some(random));
        assert_eq!(its_own(false, [0; 16], not_asked), None);
    }
}
