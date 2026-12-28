//! The one thing the app asks an MP4 for itself: whether it is a picture with
//! no sound (D270).
//!
//! `lofty` reads tags and the length of a sound, and a film with no sound has
//! none to read, so it refuses the file, healthy and playing, in the same way
//! as one it can make nothing of. Which of the two it is stands in the file's
//! own list of tracks. That list, and the size of each part of the file, is
//! all that is read here.

use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::ops::Range;

/// The parts of a file that the film is in. Something may follow them that is
/// no MP4 at all, a block of the camera's own.
const FILM: [&[u8; 4]; 3] = [b"moov", b"moof", b"mdat"];

/// The file itself, as the holder of its parts. No part has this name.
const FILE: &[u8; 4] = b"    ";

/// What holds the list of tracks, and what is in it: `(holder, held)`, from
/// the file down to where each track says where its pictures are.
const LIST: [(&[u8; 4], &[u8; 4]); 5] = [
    (FILE, b"moov"),
    (b"moov", b"trak"),
    (b"trak", b"mdia"),
    (b"mdia", b"minf"),
    (b"minf", b"stbl"),
];

/// What a file has shown of itself.
#[derive(Default)]
struct Shown {
    /// What each track says it is, and zeros until it has said.
    tracks: Vec<[u8; 4]>,
    /// Whether there is anything for them to play.
    data: bool,
}

/// Whether an MP4 says that it holds a picture and no sound.
///
/// Invariant (D270): only a file whose list reads whole is said to be one. A
/// list that is broken off or runs into zeros, a track that does not say what
/// it is, a film that ends before its own parts do or has only its list: each
/// is an error or a no here, so the caller has nothing better to go by than
/// the refusal it came with. A sound that is there and was not seen would be
/// damage passed over. What the parts hold, the pictures and the numbers that
/// say where each is, is not looked at, and `lofty` does not look at them in
/// a film with sound.
pub fn is_silent_film(file: &mut (impl Read + Seek)) -> io::Result<bool> {
    let end = file.seek(SeekFrom::End(0))?;
    let mut shown = Shown::default();
    walk(file, FILE, 0..end, &mut shown)?;
    let has = |what: &[u8; 4]| shown.tracks.contains(what);
    Ok(shown.data && shown.tracks.iter().all(is_name) && has(b"vide") && !has(b"soun"))
}

/// Whether these four bytes can be the name of a part, or of what a track is.
/// It is `lofty`'s rule, which reads no further than one that cannot: a name
/// that zeros have got into may have been the sound's.
fn is_name(name: &[u8; 4]) -> bool {
    name.iter().all(|b| matches!(b, b' '..=b'~' | 0xa9))
}

/// Read every part in `span`, which is inside `holder`, and all of the list of
/// tracks under it.
fn walk(
    file: &mut (impl Read + Seek),
    holder: &[u8; 4],
    mut span: Range<u64>,
    shown: &mut Shown,
) -> io::Result<()> {
    // Fewer bytes than a part's own head are filler.
    while span.end - span.start >= 8 {
        let mut head = [0u8; 8];
        file.seek(SeekFrom::Start(span.start))?;
        file.read_exact(&mut head)?;
        let [a, b, c, d, name @ ..] = head;
        let (from, to) = match u32::from_be_bytes([a, b, c, d]) {
            // To the end of the file, which only a part of the file may say.
            // Further in, it is what a lost write leaves: zeros, that would
            // swallow every track after them.
            0 => (span.start + 8, (holder == FILE).then_some(span.end)),
            // Too long for the four bytes: the next eight say.
            1 => {
                let mut long = [0u8; 8];
                file.read_exact(&mut long)?;
                let size = u64::from_be_bytes(long);
                (span.start + 16, span.start.checked_add(size))
            }
            size => (span.start + 8, span.start.checked_add(size.into())),
        };
        // One that ends before it begins, which would also be read for ever,
        // or that runs past what holds it.
        let Some(to) = to.filter(|to| (from..=span.end).contains(to)) else {
            if holder == FILE && !FILM.contains(&&name) {
                return Ok(());
            }
            return Err(ErrorKind::InvalidData.into());
        };
        if holder != FILE && !is_name(&name) {
            return Err(ErrorKind::InvalidData.into());
        }
        shown.data |= holder == FILE && name == *b"mdat";
        if holder == b"moov" && name == *b"trak" {
            shown.tracks.push([0; 4]);
        }
        if holder == b"mdia" && name == *b"hdlr" {
            // Its version and flags, a word that is QuickTime's own, and then
            // what the track is.
            let mut says = [0u8; 12];
            file.seek(SeekFrom::Start(from))?;
            file.read_exact(&mut says)?;
            if let Some(track) = shown.tracks.last_mut() {
                track.copy_from_slice(&says[8..]);
            }
        }
        if LIST.contains(&(holder, &name)) {
            walk(file, &name, from..to, shown)?;
        }
        span.start = to;
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Cursor;

    /// One part: its size, its name and what it holds.
    fn part(name: &[u8; 4], holds: &[u8]) -> Vec<u8> {
        let size = u32::try_from(8 + holds.len()).unwrap();
        [&size.to_be_bytes()[..], name, holds].concat()
    }

    fn track(what: &[u8; 4]) -> Vec<u8> {
        let hdlr = part(b"hdlr", &[&[0; 8][..], what, &[0; 13]].concat());
        // Where its pictures are, and before it a second `hdlr`, which old
        // QuickTime files have here and which says nothing of the track.
        let data = part(b"hdlr", &[&[0; 8][..], b"alis", &[0; 13]].concat());
        let stbl = [part(b"stsz", &[5; 40]), part(b"stco", &[6; 40])].concat();
        let minf = part(b"minf", &[data, part(b"stbl", &stbl)].concat());
        let mdia = part(b"mdia", &[part(b"mdhd", &[0; 24]), hdlr, minf].concat());
        part(b"trak", &[part(b"tkhd", &[0; 84]), mdia].concat())
    }

    fn list(tracks: &[&[u8; 4]], title: &str) -> Vec<u8> {
        // As iTunes and ffmpeg write a title: the kind of value it is (words),
        // the language, the words.
        let data = part(
            b"data",
            &[&[0, 0, 0, 1, 0, 0, 0, 0], title.as_bytes()].concat(),
        );
        let ilst = part(b"ilst", &part(b"\xa9nam", &data));
        let udta = part(b"udta", &part(b"meta", &[vec![0; 4], ilst].concat()));
        let mut holds = part(b"mvhd", &[0; 100]);
        tracks.iter().for_each(|t| holds.extend(track(t)));
        // With no title the tracks are the last thing in the list.
        if !title.is_empty() {
            holds.extend(udta);
        }
        part(b"moov", &holds)
    }

    fn ftyp() -> Vec<u8> {
        part(b"ftyp", b"isom\0\0\x02\0isommp41")
    }

    /// An MP4 of these tracks, with a title: enough of one for `lofty` to
    /// open it or refuse it as it does a real one.
    pub fn mp4(tracks: &[&[u8; 4]], title: &str) -> Vec<u8> {
        [ftyp(), list(tracks, title), part(b"mdat", &[7; 4000])].concat()
    }

    /// The same, written straight through, so that its list stands last.
    pub fn list_last(tracks: &[&[u8; 4]], title: &str) -> Vec<u8> {
        [ftyp(), part(b"mdat", &[7; 4000]), list(tracks, title)].concat()
    }

    /// Where the part called `name` begins.
    pub fn at(film: &[u8], name: &[u8; 4]) -> usize {
        film.windows(4).position(|w| w == name).unwrap() - 4
    }

    fn silent(bytes: Vec<u8>) -> Option<bool> {
        is_silent_film(&mut Cursor::new(bytes)).ok()
    }

    #[test]
    fn a_picture_with_no_sound_is_a_silent_film() {
        assert_eq!(silent(mp4(&[b"vide"], "Beach")), Some(true));
        // With what a phone writes beside it, before or after.
        assert_eq!(silent(mp4(&[b"meta", b"vide", b"tmcd"], "")), Some(true));
        // Sound, wherever in the list it stands, is the tag reader's to read.
        assert_eq!(silent(mp4(&[b"vide", b"soun"], "")), Some(false));
        assert_eq!(silent(mp4(&[b"soun", b"vide"], "")), Some(false));
        assert_eq!(silent(mp4(&[b"soun"], "")), Some(false));
        // No picture either: nothing says that this is a film.
        assert_eq!(silent(mp4(&[], "")), Some(false));
        assert_eq!(silent(mp4(&[b"text"], "")), Some(false));
        // A track that does not say what it is may be the sound.
        assert_eq!(silent(mp4(&[b"vide", &[0; 4]], "")), Some(false));
    }

    /// The list stands last in a file that was written straight through, and
    /// a part can be too long for its size to fit the usual place.
    #[test]
    fn the_list_is_found_wherever_it_stands() {
        assert_eq!(silent(list_last(&[b"vide"], "Beach")), Some(true));
        let mdat = [
            &1u32.to_be_bytes()[..],
            b"mdat",
            &(16 + 500u64).to_be_bytes(),
            &[7; 500],
        ]
        .concat();
        let last = [ftyp(), mdat, list(&[b"vide"], "Beach")].concat();
        assert_eq!(silent(last), Some(true));
        // And a last part may say only that it goes on to the end.
        let open = [&0u32.to_be_bytes()[..], b"mdat", &[7; 500]].concat();
        let first = [ftyp(), list(&[b"vide"], "Beach"), open].concat();
        assert_eq!(silent(first), Some(true));
    }

    /// A camera may write a block of its own after the film.
    #[test]
    fn what_follows_the_film_is_not_the_films() {
        for film in [mp4(&[b"vide"], ""), list_last(&[b"vide"], "")] {
            for more in [&[0; 64][..], b"SEFH\x6a\0\0\0\x02\0\0\0SEFT", &[0xc3; 27]] {
                let both = [&film[..], more].concat();
                assert_eq!(silent(both), Some(true), "{more:?}");
            }
        }
    }

    /// A film written in one piece that has lost its tail is not vouched for,
    /// wherever it was cut: not even when its list is there whole, and nothing
    /// after it.
    #[test]
    fn a_film_cut_short_is_not_vouched_for() {
        for whole in [mp4(&[b"vide"], "Beach"), list_last(&[b"vide"], "Beach")] {
            for len in 0..whole.len() {
                assert_ne!(silent(whole[..len].to_vec()), Some(true), "cut at {len}");
            }
        }
    }

    /// A file can keep its length when the power goes as it is written, and
    /// what had not reached the disk reads as zeros. A sound lost in them must
    /// not leave a silent film behind, whatever else the list holds.
    #[test]
    fn a_list_that_runs_into_zeros_is_not_vouched_for() {
        for tracks in [[b"vide", b"soun"], [b"soun", b"vide"]] {
            for title in ["Beach", ""] {
                for whole in [list_last(&tracks, title), mp4(&tracks, title)] {
                    let mut hurt = whole.clone();
                    for zeros in (0..whole.len()).rev() {
                        hurt[zeros] = 0;
                        assert_ne!(silent(hurt.clone()), Some(true), "from {zeros}");
                    }
                    for (zeros, long) in (0..whole.len()).flat_map(|z| [(z, 4), (z, 64), (z, 512)])
                    {
                        let mut hurt = whole.clone();
                        hurt[zeros..whole.len().min(zeros + long)].fill(0);
                        assert_ne!(silent(hurt), Some(true), "{long} from {zeros}");
                    }
                }
            }
        }
        // And a silent film has lost more than its title.
        for whole in [list_last(&[b"vide"], "Beach"), mp4(&[b"vide"], "Beach")] {
            for zeros in at(&whole, b"moov")..=at(&whole, b"udta") {
                let mut hurt = whole.clone();
                hurt[zeros..].fill(0);
                assert_ne!(silent(hurt), Some(true), "from {zeros}");
            }
        }
    }

    #[test]
    fn a_damaged_list_is_not_vouched_for() {
        let whole = mp4(&[b"vide"], "Beach");
        for name in [b"trak", b"mdia", b"minf", b"stbl", b"stco"] {
            for size in [u32::MAX, 7, 3, 0] {
                let mut hurt = whole.clone();
                let head = at(&whole, name);
                hurt[head..head + 4].copy_from_slice(&size.to_be_bytes());
                assert_ne!(silent(hurt), Some(true), "{name:?} of {size}");
            }
        }
        let mut unnamed = whole.clone();
        let hdlr = at(&whole, b"hdlr") + 4;
        unnamed[hdlr..hdlr + 4].copy_from_slice(b"free");
        assert_eq!(silent(unnamed), Some(false));
        assert_eq!(silent(b"this is not an mp4".to_vec()), Some(false));
        assert_eq!(silent(Vec::new()), Some(false));
    }
}
