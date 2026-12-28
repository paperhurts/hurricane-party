//! The one thing the app asks an MP4 for itself: whether it is a picture with
//! no sound (D270).
//!
//! `lofty` reads tags and the length of a sound, and a film with no sound has
//! none to read, so it refuses the file, healthy and playing, in the same way
//! as one it can make nothing of. Which of the two it is stands at the front
//! of the file's own list of tracks, and that is all that is read here.

use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::ops::Range;

/// Whether an MP4 says that it holds a picture and no sound.
///
/// Invariant (D270): only a file whose list reads whole is said to be one. A
/// list that is broken off, a track that does not say what it is, a file that
/// ends before its own parts do: each is an error or a no here, so the caller
/// has nothing better to go by than the refusal it came with.
pub fn is_silent_film(file: &mut (impl Read + Seek)) -> io::Result<bool> {
    let mut parts = 0..file.seek(SeekFrom::End(0))?;
    let Some(mut moov) = next(file, &mut parts, b"moov")? else {
        return Ok(false);
    };
    let mut picture = false;
    while let Some(mut trak) = next(file, &mut moov, b"trak")? {
        let Some(mut mdia) = next(file, &mut trak, b"mdia")? else {
            return Ok(false);
        };
        let Some(hdlr) = next(file, &mut mdia, b"hdlr")? else {
            return Ok(false);
        };
        // Its version and flags, a word that is always nought, and then what
        // the track is.
        let mut says = [0u8; 12];
        file.seek(SeekFrom::Start(hdlr.start))?;
        file.read_exact(&mut says)?;
        match &says[8..] {
            b"soun" => return Ok(false),
            b"vide" => picture = true,
            // Subtitles, a timecode, what a phone writes beside a film.
            _ => {}
        }
    }
    // On to the end of the file, for the part that would run past it: a film
    // whose list came first and whose tail was lost.
    while next(file, &mut parts, b"moov")?.is_some() {}
    Ok(picture)
}

/// What is inside the next part called `name` in `span`, which is moved on to
/// where that part ends. A part is its size, its name, and what it holds.
fn next(
    file: &mut (impl Read + Seek),
    span: &mut Range<u64>,
    name: &[u8; 4],
) -> io::Result<Option<Range<u64>>> {
    // Fewer bytes than a part's own head are filler.
    while span.end - span.start >= 8 {
        let mut head = [0u8; 8];
        file.seek(SeekFrom::Start(span.start))?;
        file.read_exact(&mut head)?;
        let [a, b, c, d, called @ ..] = head;
        let (from, to) = match u32::from_be_bytes([a, b, c, d]) {
            // To the end of what holds it.
            0 => (span.start + 8, Some(span.end)),
            // Too long for the four bytes: the next eight say.
            1 => {
                let mut long = [0u8; 8];
                file.read_exact(&mut long)?;
                let size = u64::from_be_bytes(long);
                (span.start + 16, span.start.checked_add(size))
            }
            size => (span.start + 8, span.start.checked_add(size.into())),
        };
        // One that ends before it begins, or runs past what holds it. The
        // first would also be read for ever.
        let to = to
            .filter(|to| (from..=span.end).contains(to))
            .ok_or(ErrorKind::InvalidData)?;
        span.start = to;
        if called == *name {
            return Ok(Some(from..to));
        }
    }
    Ok(None)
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
        // Before the part that is looked for there is always another.
        let mdia = part(b"mdia", &[part(b"mdhd", &[0; 24]), hdlr].concat());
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
        holds.extend(udta);
        part(b"moov", &holds)
    }

    /// An MP4 of these tracks, with a title: enough of one for `lofty` to
    /// open it or refuse it as it does a real one.
    pub fn mp4(tracks: &[&[u8; 4]], title: &str) -> Vec<u8> {
        let ftyp = part(b"ftyp", b"isom\0\0\x02\0isommp41");
        [ftyp, list(tracks, title), part(b"mdat", &[7; 4000])].concat()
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
    }

    /// The list stands last in a file that was written straight through, and
    /// a part can be too long for its size to fit the usual place.
    #[test]
    fn the_list_is_found_wherever_it_stands() {
        let ftyp = part(b"ftyp", b"isom\0\0\x02\0isommp41");
        let mdat = [
            &1u32.to_be_bytes()[..],
            b"mdat",
            &(16 + 500u64).to_be_bytes(),
            &[7; 500],
        ]
        .concat();
        let last = [ftyp.clone(), mdat, list(&[b"vide"], "Beach")].concat();
        assert_eq!(silent(last), Some(true));
        // And a last part may say only that it goes on to the end.
        let open = [&0u32.to_be_bytes()[..], b"mdat", &[7; 500]].concat();
        let first = [ftyp, list(&[b"vide"], "Beach"), open].concat();
        assert_eq!(silent(first), Some(true));
    }

    /// A film that has lost its tail, wherever it was cut, is not vouched for,
    /// and neither is one whose list has been written over.
    #[test]
    fn a_damaged_one_is_not_said_to_be_a_silent_film() {
        let whole = mp4(&[b"vide"], "Beach");
        for len in 0..whole.len() {
            // Between two parts nothing shows that a third was there.
            let clean = silent(whole[..len].to_vec()) == Some(true);
            let at_a_seam = len >= whole.len() - 4008 && len < whole.len() - 4000;
            assert_eq!(clean, at_a_seam, "cut at {len}");
        }
        let at = |name: &[u8]| whole.windows(4).position(|w| w == name).unwrap();
        for (name, size) in [(&b"trak"[..], 0xffff_ffff), (b"trak", 3), (b"mdia", 2)] {
            let mut hurt = whole.clone();
            let size: u32 = size;
            hurt[at(name) - 4..at(name)].copy_from_slice(&size.to_be_bytes());
            assert_ne!(silent(hurt), Some(true), "a size of {size}");
        }
        let mut unnamed = whole.clone();
        let hdlr = at(b"hdlr");
        unnamed[hdlr..hdlr + 4].copy_from_slice(b"free");
        assert_eq!(silent(unnamed), Some(false));
        assert_eq!(silent(b"this is not an mp4".to_vec()), None);
        assert_eq!(silent(Vec::new()), Some(false));
    }
}
