//! Importing a skin (#107, D6, D17): the disk half. A `.wsz` is a zip of BMPs
//! and two text files, and this unpacks one into the app's own skins folder
//! so the renderer can load it like any other.
//!
//! The mapping — which sprite is where, what the two text files mean — is the
//! frontend's (`src/lib/wsz.ts`), because that is where the manifest is
//! validated and where a refusal has to reach the person who chose the file.
//! This module knows only about bytes: unpack, cap, hand back the names.
//!
//! **A pack is untrusted input from the internet** (skin-manifest.md), so:
//! only the basename of each entry is ever used, and only when it is one
//! plain file name (`file_in`), which together close zip slip; only the
//! extensions a skin is made of are written; the entry count, each file and
//! the total are capped, because a 16k x 16k PNG is a denial of service
//! dressed as a skin; and an import that is refused part way takes its
//! folder with it (`land`, D207).

use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

/// At most this many files out of one zip.
const MAX_ENTRIES: usize = 200;
/// At most this much from any one of them, decompressed.
const MAX_FILE: u64 = 8 * 1024 * 1024;
/// And at most this much in total.
const MAX_TOTAL: u64 = 32 * 1024 * 1024;

/// What a skin is made of. Anything else in the zip (cursors, a readme, the
/// author's own screenshots) is left where it was.
const KEEP: [&str; 2] = ["bmp", "txt"];

/// What an `hp-skin/1` pack keeps besides its manifest (#146): the PNGs a
/// painted or made skin draws from, and the BMPs and text files a zipped
/// import folder carries, which its manifest still names.
const KEEP_NATIVE: [&str; 3] = ["png", "bmp", "txt"];

/// A native skin is a folder with this in it (`installed`), and so is a pack.
const MANIFEST: &str = "manifest.json";

#[derive(Debug, thiserror::Error)]
pub enum SkinError {
    #[error("{0}")]
    Io(String),
    #[error("that file is not a zip: {0}")]
    NotAZip(String),
    #[error("this skin is too big: {0}")]
    TooBig(String),
    #[error("there is nothing a skin is made of in that zip")]
    Empty,
}

impl serde::Serialize for SkinError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl From<std::io::Error> for SkinError {
    fn from(e: std::io::Error) -> Self {
        SkinError::Io(e.to_string())
    }
}

/// What the frontend needs to build a manifest: where the files went, what
/// they are called, and the two text files' contents.
#[derive(serde::Serialize)]
pub struct Unpacked {
    /// The folder's name inside the skins directory, which is also the id.
    pub id: String,
    /// That folder, in full, so the webview can ask for its sheets over the
    /// asset protocol and measure them before mapping (D106).
    pub dir: String,
    /// The name to show, from the zip's own file name.
    pub name: String,
    /// Every file written, lower case, without a path.
    pub files: Vec<String>,
    pub pledit: Option<String>,
    pub viscolor: Option<String>,
    /// An `hp-skin/1` pack's own manifest, as written (#146). None for a
    /// `.wsz`, whose manifest the webview builds from the art.
    pub manifest: Option<String>,
}

/// The skins that ship inside the app rather than in a folder (D90, D132).
/// No imported skin may take one of their ids: the app would list it twice
/// and only ever wear the one it carries.
pub const SHIPPED: &[&str] = &["eyewall", "purricane"];

/// A folder name from a skin's file name: lower case, and nothing that could
/// mean something to a path. A collision takes a number, so importing two
/// skins called `base` keeps both, and a skin called Purricane is
/// `purricane-2` beside the one that ships.
fn slug_for(root: &Path, stem: &str) -> String {
    let mut base: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    base = base.trim_matches('-').to_string();
    if base.is_empty() {
        base = "skin".into();
    }
    base.truncate(48);
    let taken = |c: &str| SHIPPED.contains(&c) || root.join(c).exists();
    if !taken(&base) {
        return base;
    }
    for n in 2..1000 {
        let candidate = format!("{base}-{n}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    base
}

/// Classic skins were written on Windows in the nineties, so their text files
/// are whatever the author's code page was. UTF-8 when it parses, otherwise
/// each byte as its own character, which is right for the ASCII the colour
/// lines are made of and harmless for the comments around them.
///
/// A leading byte-order mark is dropped. Notepad has written one in front of
/// UTF-8, and a manifest someone edited that way was refused as "not valid
/// JSON" on the first painted skin imported (#146).
pub fn text_of(bytes: Vec<u8>) -> String {
    match String::from_utf8(without_mark(bytes)) {
        Ok(s) => s,
        Err(e) => e.into_bytes().iter().map(|&b| b as char).collect(),
    }
}

/// A text file's bytes without the UTF-8 byte-order mark an editor may have
/// put in front of them. The mark is three bytes of nothing a person can see,
/// and JSON read with it there is refused at line 1, column 1.
pub fn without_mark(bytes: Vec<u8>) -> Vec<u8> {
    match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(rest) => rest.to_vec(),
        None => bytes,
    }
}

/// Where a file an import brings is written or read: directly inside `dir`,
/// under `name`, or nowhere.
///
/// The invariant: the path handed back has `dir` as its parent and `name` as
/// its file name. A join is not always an append. On Windows `C:x.bmp` joined
/// onto a folder replaces the folder, and the file lands in that drive's
/// current directory; that name is the basename of the zip entry
/// `skin/C:x.bmp`, which the zip reader lets through because it climbs
/// nowhere. So the answer is read off the joined path itself, and a name with
/// a separator or a colon in it is refused on every platform, so that one
/// name gets one answer wherever it is asked.
///
/// That is a rule for the name handed in, and no promise that a pack brings
/// the same files everywhere. What an entry's basename is, is still the
/// platform's to say (`pour`): a zip that puts a backslash between folder
/// and file, as Windows PowerShell's `Compress-Archive` does, is cut there
/// on Windows and comes in, and where a backslash is no separator the whole
/// entry is one name with a backslash in it, and is passed over.
pub fn file_in(dir: &Path, name: &str) -> Option<PathBuf> {
    if name.contains(['/', '\\', ':']) {
        return None;
    }
    let dest = dir.join(name);
    (dest.parent() == Some(dir) && dest.file_name() == Some(OsStr::new(name))).then_some(dest)
}

/// Make `dir`, a new folder, and fill it, or leave no folder at all.
///
/// The invariant: when this returns an error, the folder it made is gone, and
/// a folder it did not make is never touched. A skin lands in one folder or
/// not at all (D105), and the webview can only throw away a skin it was given
/// an id for, which a refused import never gives it. Left behind, a refused
/// zip's folder kept its name (the next try became `name-2`), and one whose
/// manifest was already written was listed as a skin (`installed`). The
/// folder is made with `create_dir`, which fails when it is already there, so
/// what is removed on the way out is only ever what this call made.
fn land<T>(dir: &Path, fill: impl FnOnce() -> Result<T, SkinError>) -> Result<T, SkinError> {
    fs::create_dir(dir)?;
    fill().inspect_err(|_| {
        fs::remove_dir_all(dir).ok();
    })
}

/// A pack's manifest names the skin; a manifest that does not parse, or
/// has no name, leaves the file or folder name to do it.
fn name_in(manifest: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(manifest)
        .ok()?
        .get("name")?
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Unpack one skin zip into `skins_dir`, and say what came out: a `.wsz`, or
/// a zip of an `hp-skin/1` folder, which has a `manifest.json` in it (#146).
pub fn unpack(zip_path: &Path, skins_dir: &Path) -> Result<Unpacked, SkinError> {
    let file = fs::File::open(zip_path)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| SkinError::NotAZip(e.to_string()))?;
    if zip.len() > MAX_ENTRIES {
        return Err(SkinError::TooBig(format!("{} files in the zip", zip.len())));
    }
    // Only basenames are ever used, so two manifests would be two skins
    // poured into one folder.
    let manifests = zip
        .file_names()
        .filter(|n| {
            Path::new(n)
                .file_name()
                .is_some_and(|b| b.to_string_lossy().eq_ignore_ascii_case(MANIFEST))
        })
        .count();
    if manifests > 1 {
        return Err(SkinError::Io(
            "that zip holds more than one skin; zip one skin's folder at a time".into(),
        ));
    }
    let native = manifests == 1;

    let stem = zip_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    fs::create_dir_all(skins_dir)?;
    let id = slug_for(skins_dir, &stem);
    let dir = skins_dir.join(&id);

    let mut out = Unpacked {
        id: id.clone(),
        dir: dir.to_string_lossy().to_string(),
        name: if stem.is_empty() { id } else { stem },
        files: Vec::new(),
        pledit: None,
        viscolor: None,
        manifest: None,
    };
    land(&dir, || pour(&mut zip, &dir, native, &mut out))?;
    if let Some(name) = out.manifest.as_deref().and_then(name_in) {
        out.name = name;
    }
    Ok(out)
}

/// Write what a skin is made of out of `zip` into `dir`, its new folder, and
/// note it in `out`. An error here is a refusal, and `land` then removes the
/// folder with whatever was written before it.
fn pour<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    dir: &Path,
    native: bool,
    out: &mut Unpacked,
) -> Result<(), SkinError> {
    // The total is counted twice, as a file's size is checked twice: by what
    // the zip declares, before anything is read, and by what was read.
    let (mut declared, mut written): (u64, u64) = (0, 0);
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| SkinError::NotAZip(e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        // Three belts. `enclosed_name` refuses any entry that climbs out of
        // the archive's own root; only the basename of what is left is used;
        // and a basename that is not one plain file name is passed over
        // (`file_in`), so everything a skin brings lands in this one folder.
        let name = match entry
            .enclosed_name()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        {
            Some(n) => n.to_lowercase(),
            None => continue,
        };
        let Some(dest) = file_in(dir, &name) else {
            continue;
        };
        let ext = Path::new(&name)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let keep = if native {
            name == MANIFEST || KEEP_NATIVE.contains(&ext.as_str())
        } else {
            KEEP.contains(&ext.as_str())
        };
        if !keep {
            continue;
        }
        if entry.size() > MAX_FILE {
            return Err(SkinError::TooBig(format!(
                "{name} is {} bytes",
                entry.size()
            )));
        }
        declared += entry.size();
        if declared > MAX_TOTAL {
            return Err(SkinError::TooBig(format!(
                "more than {MAX_TOTAL} bytes unpacked"
            )));
        }
        // Read through a limit as well as trusting the header: the size in a
        // zip's directory is the zip's word, not a fact.
        let mut bytes = Vec::new();
        entry.by_ref().take(MAX_FILE + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_FILE {
            return Err(SkinError::TooBig(format!(
                "{name} unpacks to more than {MAX_FILE} bytes"
            )));
        }
        // The invariant: a skin's folder never holds more than `MAX_TOTAL`
        // bytes, counted as the bytes that came out of the zip. The sizes a
        // zip declares cannot hold the cap on their own: an entry declared as
        // nothing still unpacks to whatever its data says, 8 MB a time, and
        // 200 of those are fifty times the cap.
        written += bytes.len() as u64;
        if written > MAX_TOTAL {
            return Err(SkinError::TooBig(format!(
                "more than {MAX_TOTAL} bytes unpacked"
            )));
        }
        match name.as_str() {
            "pledit.txt" => out.pledit = Some(text_of(bytes.clone())),
            "viscolor.txt" => out.viscolor = Some(text_of(bytes.clone())),
            MANIFEST => out.manifest = Some(text_of(bytes.clone())),
            _ => {}
        }
        fs::write(dest, &bytes)?;
        if name != MANIFEST {
            out.files.push(name);
        }
    }

    let art = |f: &String| f.ends_with(".bmp") || (native && f.ends_with(".png"));
    if !out.files.iter().any(art) || (native && out.manifest.is_none()) {
        return Err(SkinError::Empty);
    }
    Ok(())
}

/// Copy an `hp-skin/1` folder into `skins_dir` (#146), given its manifest:
/// the file a person picks, since one dialog then serves a `.wsz`, a zip and
/// a painted folder. The same caps and the same basename-only rule as a zip,
/// and the folder's own subfolders are not followed.
pub fn copy_folder(manifest_path: &Path, skins_dir: &Path) -> Result<Unpacked, SkinError> {
    let src = manifest_path
        .parent()
        .ok_or_else(|| SkinError::Io("that manifest is not in a folder".into()))?;
    let manifest_size = fs::metadata(manifest_path)?.len();
    if manifest_size > MAX_FILE {
        return Err(SkinError::TooBig(format!(
            "{MANIFEST} is {manifest_size} bytes"
        )));
    }
    let manifest = text_of(fs::read(manifest_path)?);

    let mut art: Vec<(String, PathBuf)> = Vec::new();
    let mut total = manifest_size;
    for e in fs::read_dir(src)?.flatten() {
        let path = e.path();
        if !path.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_lowercase();
        let ext = Path::new(&name)
            .extension()
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if name == MANIFEST || !KEEP_NATIVE.contains(&ext.as_str()) {
            continue;
        }
        let size = e.metadata()?.len();
        if size > MAX_FILE {
            return Err(SkinError::TooBig(format!("{name} is {size} bytes")));
        }
        total += size;
        if total > MAX_TOTAL {
            return Err(SkinError::TooBig(format!(
                "more than {MAX_TOTAL} bytes of art"
            )));
        }
        art.push((name, path));
        if art.len() > MAX_ENTRIES {
            return Err(SkinError::TooBig(format!("more than {MAX_ENTRIES} files")));
        }
    }
    if !art
        .iter()
        .any(|(n, _)| n.ends_with(".png") || n.ends_with(".bmp"))
    {
        return Err(SkinError::Empty);
    }

    let stem = src
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    fs::create_dir_all(skins_dir)?;
    let id = slug_for(skins_dir, &stem);
    let dir = skins_dir.join(&id);
    let mut out = Unpacked {
        id: id.clone(),
        dir: dir.to_string_lossy().to_string(),
        name: name_in(&manifest).unwrap_or(if stem.is_empty() { id } else { stem }),
        files: Vec::new(),
        pledit: None,
        viscolor: None,
        manifest: Some(manifest.clone()),
    };
    // A copy that stops part way takes its folder with it, as a zip does.
    land(&dir, || {
        fs::write(dir.join(MANIFEST), manifest.as_bytes())?;
        art.sort();
        for (name, path) in art {
            let bytes = fs::read(&path)?;
            match name.as_str() {
                "pledit.txt" => out.pledit = Some(text_of(bytes.clone())),
                "viscolor.txt" => out.viscolor = Some(text_of(bytes.clone())),
                _ => {}
            }
            fs::write(dir.join(&name), &bytes)?;
            out.files.push(name);
        }
        Ok(())
    })?;
    Ok(out)
}

// ---- a template to paint (#146) ----

/// The folder `start_template` made this session, and the only place
/// `write_template_file` writes. The webview names the parent through the
/// OS dialog; it never names a path to write to.
#[derive(Default)]
pub struct TemplateDir(pub std::sync::Mutex<Option<PathBuf>>);

/// What a template is: the manifest, the sheet to paint, the guide that
/// names every part of it, and a note on how.
const TEMPLATE_FILES: [&str; 4] = [MANIFEST, "chrome.png", "guide.png", "README.txt"];

/// Make a new, empty folder for a template inside the one a person chose.
/// A name already there takes a number, so nothing is ever painted over.
pub fn start_template(parent: &Path, name: &str) -> Result<PathBuf, SkinError> {
    if !parent.is_dir() {
        return Err(SkinError::Io("that is not a folder".into()));
    }
    let dir = parent.join(slug_for(parent, name));
    fs::create_dir(&dir)?;
    Ok(dir)
}

/// Write one of a template's four files into its folder.
pub fn write_template_file(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), SkinError> {
    if !TEMPLATE_FILES.contains(&name) {
        return Err(SkinError::Io(format!("{name:?} is not part of a template")));
    }
    if bytes.len() as u64 > MAX_FILE {
        return Err(SkinError::TooBig(format!("{name} is too big")));
    }
    fs::write(dir.join(name), bytes)?;
    Ok(())
}

/// What a skin folder holds, for rebuilding its manifest (D107).
pub struct Contents {
    pub files: Vec<String>,
    pub pledit: Option<String>,
    pub viscolor: Option<String>,
}

/// Read back what was unpacked: the art's file names and the two text files.
pub fn contents(dir: &Path) -> Contents {
    let mut out = Contents {
        files: Vec::new(),
        pledit: None,
        viscolor: None,
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for e in entries.flatten() {
        let Some(name) = e.file_name().to_str().map(|n| n.to_lowercase()) else {
            continue;
        };
        if name == "manifest.json" {
            continue;
        }
        if name == "pledit.txt" {
            out.pledit = fs::read(e.path()).ok().map(text_of);
        }
        if name == "viscolor.txt" {
            out.viscolor = fs::read(e.path()).ok().map(text_of);
        }
        out.files.push(name);
    }
    out.files.sort();
    out
}

// ---- making a skin from a picture (#131) ------------------------------------

/// The sheets a made skin wears: Eyewall's own. They are mask art the renderer
/// tints (D73), so a made skin needs no drawing at all — its palette is what
/// makes it look like its picture, and the picture itself is the backdrop.
const EYEWALL_CHROME: &[u8] = include_bytes!("../../skins/eyewall/chrome.png");
const EYEWALL_CHROME_2X: &[u8] = include_bytes!("../../skins/eyewall/chrome@2x.png");

/// The largest picture the maker reads. A phone photo is a few megabytes; this
/// is room for a large one without handing the webview something that will
/// stall it decoding.
const MAX_PICTURE: u64 = 25 * 1024 * 1024;

/// A made skin's folder, before its manifest exists.
#[derive(serde::Serialize)]
pub struct Made {
    pub id: String,
    pub dir: String,
}

/// Start a made skin: a folder named after it, with Eyewall's sheets in it.
/// The picture and the manifest follow; a skin that never gets its manifest is
/// thrown away by the caller, the same as a refused import.
pub fn make(skins_dir: &Path, name: &str) -> Result<Made, SkinError> {
    fs::create_dir_all(skins_dir)?;
    let id = slug_for(skins_dir, name);
    let dir = skins_dir.join(&id);
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("chrome.png"), EYEWALL_CHROME)?;
    fs::write(dir.join("chrome@2x.png"), EYEWALL_CHROME_2X)?;
    Ok(Made {
        id,
        dir: dir.to_string_lossy().into_owned(),
    })
}

/// A picture's first bytes, for the four formats a webview decodes. The
/// extension is not trusted: a file picked in a dialog can be called anything.
fn is_picture(b: &[u8]) -> bool {
    b.starts_with(&[0x89, b'P', b'N', b'G'])
        || b.starts_with(&[0xFF, 0xD8, 0xFF])
        || b.starts_with(b"GIF8")
        || (b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP")
}

/// Read a picture a person chose in a dialog, for the webview to decode.
///
/// Through Rust rather than the asset protocol because the asset scope is the
/// app's own folders, and a picture lives wherever the person keeps it. It is
/// read once, here, and never stored: what the skin keeps is the crop the
/// webview makes, written back with `write_picture`.
pub fn read_picture(path: &Path) -> Result<Vec<u8>, SkinError> {
    let size = fs::metadata(path)?.len();
    if size > MAX_PICTURE {
        return Err(SkinError::TooBig(format!(
            "that picture is {} MB; the maker reads up to {} MB",
            size / (1024 * 1024),
            MAX_PICTURE / (1024 * 1024)
        )));
    }
    let bytes = fs::read(path)?;
    if !is_picture(&bytes) {
        return Err(SkinError::Io(
            "that file is not a PNG, JPEG, GIF or WebP picture".into(),
        ));
    }
    Ok(bytes)
}

/// Write the backdrop cropped from that picture into a made skin's folder.
/// Two names only, PNG only, and no bigger than any sheet an import may write:
/// the webview made these bytes, but the command is callable, so it is checked
/// like any other input.
pub fn write_picture(skins_dir: &Path, id: &str, scale: u8, bytes: &[u8]) -> Result<(), SkinError> {
    let name = match scale {
        1 => "picture.png",
        2 => "picture@2x.png",
        _ => return Err(SkinError::Io(format!("no picture at scale {scale}"))),
    };
    if !bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        return Err(SkinError::Io("a skin's picture is written as PNG".into()));
    }
    if bytes.len() as u64 > MAX_FILE {
        return Err(SkinError::TooBig(format!("{name} is too big")));
    }
    let dir = child_of(skins_dir, id)?;
    fs::write(dir.join(name), bytes)?;
    Ok(())
}

/// Write the manifest the frontend built, beside the art it describes.
pub fn write_manifest(skins_dir: &Path, id: &str, json: &str) -> Result<(), SkinError> {
    let dir = child_of(skins_dir, id)?;
    fs::write(dir.join("manifest.json"), json)?;
    Ok(())
}

/// Throw a skin away: the manifest it produced was refused, and a folder of
/// art nothing can load is rubbish, not a skin (skin-manifest.md).
pub fn discard(skins_dir: &Path, id: &str) -> Result<(), SkinError> {
    let dir = child_of(skins_dir, id)?;
    fs::remove_dir_all(dir)?;
    Ok(())
}

/// The skins that are installed: a folder with a manifest in it is a skin.
pub fn installed(skins_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(skins_dir) else {
        return out;
    };
    for e in entries.flatten() {
        if e.path().join("manifest.json").is_file() {
            if let Some(name) = e.file_name().to_str() {
                // A folder left from before an id shipped is shadowed by the
                // skin that did, so it is not offered as a second of it.
                if !SHIPPED.contains(&name) {
                    out.push(name.to_string());
                }
            }
        }
    }
    out.sort();
    out
}

/// An installed skin's folder and the text of its manifest, by id.
///
/// The invariant: what is read is a skin `installed` lists, and nothing else.
/// Joined on as it came, an id that is an absolute path replaces the skins
/// directory and `..` climbs out of it, and this would read a
/// `manifest.json`, and list the files, of any folder the caller named. So
/// the id is looked for among the folders the skins directory holds, by
/// name, and a path is not one of those.
///
/// Not `child_of`: that takes the ids the app makes, and the list has always
/// offered any folder with a manifest in it, a copy a person made in the
/// file manager (`storm - Copy`) included. Held to `child_of`, such a skin
/// would be offered in the picker and refused when picked.
pub fn manifest_of(skins_dir: &Path, id: &str) -> Result<(PathBuf, String), SkinError> {
    if !installed(skins_dir).iter().any(|name| name == id) {
        return Err(SkinError::Io(format!(
            "{id:?} is not a skin in the skins folder"
        )));
    }
    let dir = skins_dir.join(id);
    // Through `text_of`, so a manifest a person saved with a byte-order mark
    // still parses (#146).
    let manifest = fs::read(dir.join(MANIFEST))
        .map(text_of)
        .map_err(|e| SkinError::Io(format!("{id}: {e}")))?;
    Ok((dir, manifest))
}

/// An id the app made (`slug_for`) is one folder name under the skins
/// directory, and never a path. This is what the commands that write into a
/// skin's folder or remove it take; reading one is `manifest_of`.
fn child_of(skins_dir: &Path, id: &str) -> Result<PathBuf, SkinError> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(SkinError::Io(format!("{id:?} is not a skin id")));
    }
    Ok(skins_dir.join(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_made_skin_starts_as_a_folder_of_eyewall_sheets() {
        let root = temp();
        let made = make(&root, "Storm Kitty").unwrap();
        assert_eq!(made.id, "storm-kitty");
        let dir = root.join(&made.id);
        assert_eq!(fs::read(dir.join("chrome.png")).unwrap(), EYEWALL_CHROME);
        assert_eq!(
            fs::read(dir.join("chrome@2x.png")).unwrap(),
            EYEWALL_CHROME_2X
        );
        // A second skin of the same name keeps both, as a second import does.
        assert_eq!(make(&root, "Storm Kitty").unwrap().id, "storm-kitty-2");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn only_a_picture_is_read_and_only_a_png_is_written() {
        let root = temp();
        let png = [0x89, b'P', b'N', b'G', 13, 10, 26, 10, 0, 0];
        let not = root.join("notes.txt");
        fs::write(&not, b"just some words").unwrap();
        assert!(read_picture(&not).is_err(), "an extension is not trusted");
        let pic = root.join("cat.dat");
        fs::write(&pic, png).unwrap();
        assert!(read_picture(&pic).is_ok(), "a PNG called anything is a PNG");

        let made = make(&root, "cat").unwrap();
        assert!(write_picture(&root, &made.id, 1, &png).is_ok());
        assert!(root.join(&made.id).join("picture.png").is_file());
        assert!(
            write_picture(&root, &made.id, 3, &png).is_err(),
            "no scale 3"
        );
        assert!(
            write_picture(&root, &made.id, 1, b"GIF89a").is_err(),
            "PNG only"
        );
        // The id is a path segment inside the skins folder, never a way out.
        assert!(write_picture(&root, "../escape", 1, &png).is_err());
        fs::remove_dir_all(&root).ok();
    }
    use std::io::Write;

    fn zip_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let opts: zip::write::FileOptions<()> = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for (name, bytes) in files {
                w.start_file(*name, opts).unwrap();
                w.write_all(bytes).unwrap();
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    fn write_zip(dir: &Path, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, zip_with(files)).unwrap();
        path
    }

    #[test]
    fn a_zipped_hp_skin_folder_keeps_its_manifest_and_its_pngs() {
        let t = temp();
        let skins = t.join("skins");
        let manifest = br#"{ "format": "hp-skin/1", "name": "Painted Storm" }"#;
        let zip = write_zip(
            &t,
            "my-skin.zip",
            &[
                ("my-skin/manifest.json", manifest),
                ("my-skin/chrome.png", b"png bytes"),
                ("my-skin/guide.png", b"png bytes"),
                ("my-skin/README.txt", b"paint it"),
                ("my-skin/tool.exe", b"MZ"),
            ],
        );
        let out = unpack(&zip, &skins).unwrap();
        assert_eq!(out.name, "Painted Storm");
        assert_eq!(
            out.manifest.as_deref(),
            Some(std::str::from_utf8(manifest).unwrap())
        );
        assert_eq!(out.files, ["chrome.png", "guide.png", "readme.txt"]);
        let dir = skins.join(&out.id);
        assert!(dir.join("manifest.json").is_file());
        assert!(!dir.join("tool.exe").exists());
        fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn a_zip_with_backslashes_for_separators_comes_in_only_where_they_are_separators() {
        let t = temp();
        let skins = t.join("skins");
        // What Windows PowerShell's `Compress-Archive` writes for a folder.
        let zip = write_zip(
            &t,
            "my-skin.zip",
            &[
                ("my-skin\\manifest.json", br#"{ "name": "Mine" }"#),
                ("my-skin\\chrome.png", b"png bytes"),
            ],
        );
        // The backslashes are in place: the zip holds the names as given.
        let held = zip::ZipArchive::new(fs::File::open(&zip).unwrap()).unwrap();
        assert!(held.file_names().any(|n| n == "my-skin\\chrome.png"));
        drop(held);
        let out = unpack(&zip, &skins);
        if std::path::is_separator('\\') {
            let out = out.unwrap();
            assert_eq!(
                (out.name.as_str(), out.files),
                ("Mine", vec!["chrome.png".to_string()])
            );
        } else {
            // Each entry is one name with a backslash in it, which is no
            // file's name (`file_in`): nothing comes in and nothing is left.
            assert!(matches!(out, Err(SkinError::Empty)));
            assert!(!skins.join("my-skin").exists());
        }
        fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn a_byte_order_mark_is_not_part_of_the_text() {
        assert_eq!(
            text_of(b"\xEF\xBB\xBF{ \"name\": \"x\" }".to_vec()),
            "{ \"name\": \"x\" }"
        );
        assert_eq!(text_of(b"plain".to_vec()), "plain");
    }

    #[test]
    fn a_zip_with_two_skins_in_it_is_refused() {
        let t = temp();
        let zip = write_zip(
            &t,
            "two.zip",
            &[
                ("a/manifest.json", b"{}"),
                ("a/chrome.png", b"x"),
                ("b/manifest.json", b"{}"),
            ],
        );
        assert!(unpack(&zip, &t.join("skins")).is_err());
        fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn a_painted_folder_is_copied_by_its_manifest_and_nothing_else_comes_along() {
        let t = temp();
        let src = t.join("Painted");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("manifest.json"), br#"{ "name": "Mine" }"#).unwrap();
        fs::write(src.join("chrome.png"), b"png").unwrap();
        fs::write(src.join("guide.png"), b"png").unwrap();
        fs::write(src.join("notes.docx"), b"no").unwrap();
        fs::write(src.join("sub").join("deep.png"), b"no").unwrap();
        let skins = t.join("skins");
        let out = copy_folder(&src.join("manifest.json"), &skins).unwrap();
        assert_eq!((out.id.as_str(), out.name.as_str()), ("painted", "Mine"));
        assert_eq!(out.files, ["chrome.png", "guide.png"]);
        assert!(skins.join("painted").join("manifest.json").is_file());
        assert!(!skins.join("painted").join("deep.png").exists());
        // A folder with a manifest and no art is not a skin.
        let bare = t.join("bare");
        fs::create_dir_all(&bare).unwrap();
        fs::write(bare.join("manifest.json"), b"{}").unwrap();
        assert!(matches!(
            copy_folder(&bare.join("manifest.json"), &skins),
            Err(SkinError::Empty)
        ));
        fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn a_template_goes_in_a_new_folder_and_writes_only_its_own_files() {
        let t = temp();
        let a = start_template(&t, "my-skin").unwrap();
        let b = start_template(&t, "my-skin").unwrap();
        assert_ne!(a, b, "a second template never paints over the first");
        assert!(write_template_file(&a, "chrome.png", b"png").is_ok());
        assert!(write_template_file(&a, "README.txt", b"hello").is_ok());
        assert!(write_template_file(&a, "../escape.png", b"x").is_err());
        assert!(write_template_file(&a, "run.bat", b"x").is_err());
        assert!(start_template(&t.join("nope"), "my-skin").is_err());
        fs::remove_dir_all(&t).ok();
    }

    fn temp() -> PathBuf {
        // A counter as well as the clock: tests run in parallel, two can read
        // the same instant, and a test that cleans up after itself would
        // then delete the other's folder out from under it.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("hp-skins-{}", std::process::id()));
        let p = p.join(format!(
            "{}-{n}",
            format!("{:?}", std::time::SystemTime::now())
                .replace(|c: char| !c.is_ascii_alphanumeric(), "")
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn unpacks_the_files_a_skin_is_made_of_and_leaves_the_rest() {
        let t = temp();
        let zip = write_zip(
            &t,
            "My Cool Skin.wsz",
            &[
                ("MAIN.BMP", b"BM main"),
                ("nested/CBUTTONS.BMP", b"BM buttons"),
                ("PLEDIT.TXT", b"[Text]\r\nNormal=#00FF00\r\n"),
                ("VISCOLOR.TXT", b"0,0,0\r\n"),
                ("readme.nfo", b"hello"),
                ("cursor.cur", b"\0"),
            ],
        );
        let skins = t.join("skins");
        let out = unpack(&zip, &skins).unwrap();
        assert_eq!(out.id, "my-cool-skin");
        assert_eq!(out.name, "My Cool Skin");
        // Lower case, flattened, and only what a skin is made of.
        assert_eq!(
            out.files,
            vec!["main.bmp", "cbuttons.bmp", "pledit.txt", "viscolor.txt"]
        );
        assert!(skins.join("my-cool-skin/main.bmp").is_file());
        assert!(!skins.join("my-cool-skin/readme.nfo").exists());
        assert!(out.pledit.unwrap().contains("Normal"));
        assert_eq!(out.viscolor.unwrap().trim(), "0,0,0");
    }

    #[test]
    fn an_entry_that_climbs_out_of_the_folder_never_lands_anywhere() {
        let t = temp();
        let zip = write_zip(
            &t,
            "evil.wsz",
            &[
                ("../../../MAIN.BMP", b"BM"),
                ("skin/CBUTTONS.BMP", b"BM"),
                ("main.bmp", b"BM"),
            ],
        );
        let skins = t.join("skins");
        let out = unpack(&zip, &skins).unwrap();
        // The climbing entry is refused outright, the nested one is kept by
        // its basename, and nothing is written outside the skin's folder.
        assert_eq!(out.files, vec!["cbuttons.bmp", "main.bmp"]);
        assert!(skins.join("evil/main.bmp").is_file());
        assert!(skins.join("evil/cbuttons.bmp").is_file());
        assert!(!t.join("MAIN.BMP").exists());
    }

    #[test]
    fn two_skins_with_one_name_both_keep_their_art() {
        let t = temp();
        let skins = t.join("skins");
        let first = write_zip(&t, "base.wsz", &[("main.bmp", b"BM one")]);
        let a = unpack(&first, &skins).unwrap();
        let b = unpack(&first, &skins).unwrap();
        assert_eq!(a.id, "base");
        assert_eq!(b.id, "base-2");
        assert_eq!(fs::read(skins.join("base/main.bmp")).unwrap(), b"BM one");
    }

    #[test]
    fn a_skin_named_after_one_that_ships_gets_a_number_and_is_listed_once() {
        let t = temp();
        let skins = t.join("skins");
        let zip = write_zip(&t, "Purricane.wsz", &[("main.bmp", b"BM pink")]);
        assert_eq!(unpack(&zip, &skins).unwrap().id, "purricane-2");
        assert_eq!(make(&skins, "Eyewall").unwrap().id, "eyewall-2");
        // A folder that took a shipped id before it shipped is not offered.
        for id in ["purricane", "purricane-2", "eyewall-2"] {
            fs::create_dir_all(skins.join(id)).unwrap();
            fs::write(skins.join(id).join("manifest.json"), "{}").unwrap();
        }
        assert_eq!(installed(&skins), vec!["eyewall-2", "purricane-2"]);
        fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn a_zip_with_no_art_is_not_a_skin_and_leaves_nothing_behind() {
        let t = temp();
        let skins = t.join("skins");
        let zip = write_zip(&t, "notaskin.wsz", &[("readme.txt", b"hello")]);
        assert!(matches!(unpack(&zip, &skins), Err(SkinError::Empty)));
        assert!(!skins.join("notaskin").exists());
    }

    #[test]
    fn a_file_bigger_than_the_cap_is_refused() {
        let t = temp();
        let skins = t.join("skins");
        let big = vec![0u8; (MAX_FILE + 1) as usize];
        let zip = write_zip(&t, "big.wsz", &[("main.bmp", &big)]);
        assert!(matches!(unpack(&zip, &skins), Err(SkinError::TooBig(_))));
        assert!(!skins.join("big").exists(), "its folder goes with it");
    }

    #[test]
    fn a_zipped_skin_refused_part_way_is_not_left_behind_as_a_skin() {
        let t = temp();
        let skins = t.join("skins");
        let manifest: &[u8] = br#"{ "format": "hp-skin/1", "name": "Storm" }"#;
        let big = vec![0u8; (MAX_FILE + 1) as usize];
        // The manifest and a sheet are written before the entry that is
        // refused is reached.
        let zip = write_zip(
            &t,
            "storm.zip",
            &[
                ("storm/manifest.json", manifest),
                ("storm/chrome.png", b"png bytes"),
                ("storm/screenshot.png", &big),
            ],
        );
        assert!(matches!(unpack(&zip, &skins), Err(SkinError::TooBig(_))));
        assert!(!skins.join("storm").exists(), "nothing is left on disk");
        assert!(installed(&skins).is_empty(), "and nothing is listed");
        // Its name was never taken: the mended zip is `storm`, not `storm-2`.
        let zip = write_zip(
            &t,
            "storm.zip",
            &[
                ("storm/manifest.json", manifest),
                ("storm/chrome.png", b"png bytes"),
            ],
        );
        assert_eq!(unpack(&zip, &skins).unwrap().id, "storm");
        fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn a_folder_already_there_is_never_the_one_a_refusal_removes() {
        let t = temp();
        let kept = t.join("kept");
        fs::create_dir(&kept).unwrap();
        fs::write(kept.join("manifest.json"), "{}").unwrap();
        let tried = land(&kept, || -> Result<(), SkinError> { Err(SkinError::Empty) });
        assert!(
            matches!(tried, Err(SkinError::Io(_))),
            "refused for being there, before anything is poured into it"
        );
        assert!(kept.join("manifest.json").is_file());
        // The one it made goes with the refusal, and what was in it.
        let new = t.join("new");
        let tried = land(&new, || -> Result<(), SkinError> {
            fs::write(new.join("main.bmp"), b"BM")?;
            Err(SkinError::Empty)
        });
        assert!(matches!(tried, Err(SkinError::Empty)));
        assert!(!new.exists());
        fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn only_one_plain_file_name_is_a_file_in_a_folder() {
        let dir = Path::new("skins").join("evil");
        for good in ["main.bmp", "chrome@2x.png", "manifest.json", "read me.txt"] {
            assert_eq!(file_in(&dir, good), Some(dir.join(good)), "{good}");
        }
        for bad in [
            "c:evil.bmp",
            "C:evil.bmp",
            "d:notes.txt",
            "main.bmp:stream",
            "a/b.bmp",
            "a\\b.bmp",
            "/b.bmp",
            "\\b.bmp",
            "\\\\server\\share\\b.bmp",
            "..",
            ".",
            "",
        ] {
            assert_eq!(file_in(&dir, bad), None, "{bad:?}");
        }
    }

    /// The drive the tests run on, as a zip's entry would name it: `C:`.
    fn drive() -> String {
        use std::path::{Component, Prefix};
        let cwd = std::env::current_dir().unwrap();
        match cwd.components().next() {
            Some(Component::Prefix(p)) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => format!("{}:", d as char),
                _ => "C:".into(),
            },
            _ => "C:".into(),
        }
    }

    #[test]
    fn an_entry_named_for_a_drive_is_written_nowhere() {
        let t = temp();
        // `skin/C:name.bmp` climbs nowhere, so the zip reader lets it by, and
        // its basename `C:name.bmp` joined onto a folder is that drive's
        // current directory: for these tests, the one they run in.
        let probe = format!("hp-slip-{}.bmp", std::process::id());
        let stray = std::env::current_dir().unwrap().join(&probe);
        let entry = format!("skin/{}{probe}", drive());
        let zip = write_zip(
            &t,
            "drive.wsz",
            &[(entry.as_str(), b"BM out"), ("skin/MAIN.BMP", b"BM in")],
        );
        let skins = t.join("skins");
        let out = unpack(&zip, &skins);
        // Looked for and cleared before anything is asserted, so a failure
        // here does not leave the file it found lying in the source tree.
        let escaped = stray.exists();
        fs::remove_file(&stray).ok();
        assert!(!escaped, "{probe} was written to the working directory");
        assert_eq!(out.unwrap().files, vec!["main.bmp"]);
        let held: Vec<String> = fs::read_dir(skins.join("drive"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(held, ["main.bmp"], "the skin's folder holds the skin");
        fs::remove_dir_all(&t).ok();
    }

    /// The same zip with every entry declared as holding nothing, in its
    /// directory and in each file's own header: the sizes a zip gives are the
    /// zip's word, and this one lies.
    fn declared_empty(mut zip: Vec<u8>) -> Vec<u8> {
        let u16_at = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]) as usize;
        let u32_at = |b: &[u8], at: usize| {
            u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
        };
        // A zip with no comment ends in its 22-byte end record, which says
        // how many entries the directory has and where it starts.
        let end = zip.len() - 22;
        assert_eq!(&zip[end..end + 4], b"PK\x05\x06");
        let mut at = u32_at(&zip, end + 16);
        for _ in 0..u16_at(&zip, end + 10) {
            assert_eq!(&zip[at..at + 4], b"PK\x01\x02");
            let local = u32_at(&zip, at + 42);
            assert_eq!(&zip[local..local + 4], b"PK\x03\x04");
            zip[at + 24..at + 28].fill(0);
            zip[local + 22..local + 26].fill(0);
            at += 46 + u16_at(&zip, at + 28) + u16_at(&zip, at + 30) + u16_at(&zip, at + 32);
        }
        zip
    }

    #[test]
    fn a_zip_that_declares_its_files_empty_is_still_held_to_the_total() {
        let t = temp();
        let skins = t.join("skins");
        // Five sheets of 7 MB: each inside the cap on a file, 35 MB together.
        let sheet = vec![0u8; 7 * 1024 * 1024];
        let names: Vec<String> = (0..5).map(|n| format!("sheet{n}.bmp")).collect();
        let files: Vec<(&str, &[u8])> = names
            .iter()
            .map(|n| (n.as_str(), sheet.as_slice()))
            .collect();
        let path = t.join("liar.wsz");
        fs::write(&path, declared_empty(zip_with(&files))).unwrap();
        // The lie is in place: by its own account the zip unpacks to nothing.
        let mut zip = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
        let declared: u64 = (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().size())
            .sum();
        assert_eq!(declared, 0);
        drop(zip);
        assert!(matches!(unpack(&path, &skins), Err(SkinError::TooBig(_))));
        assert!(!skins.join("liar").exists());
        fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn a_skin_is_read_by_its_id_and_an_id_that_is_a_path_reads_nothing() {
        let t = temp();
        let skins = t.join("skins");
        fs::create_dir_all(skins.join("mine")).unwrap();
        fs::write(skins.join("mine/manifest.json"), b"\xEF\xBB\xBF{}").unwrap();
        let (dir, manifest) = manifest_of(&skins, "mine").unwrap();
        assert_eq!((dir, manifest.as_str()), (skins.join("mine"), "{}"));
        // A folder that is not a skin's, with a manifest.json of its own, and
        // one more in the skins directory and in the folder above it, so
        // that every way out of a skin's folder has something to read.
        let other = t.join("elsewhere");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("manifest.json"), "{}").unwrap();
        fs::write(skins.join("manifest.json"), "{}").unwrap();
        fs::write(t.join("manifest.json"), "{}").unwrap();
        let absolute = other.to_string_lossy().into_owned();
        let through = skins.join("mine").to_string_lossy().into_owned();
        for id in [
            absolute.as_str(),
            // The skin itself, named by a path and not by its name.
            through.as_str(),
            "./mine",
            "mine/",
            "mine/.",
            "../elsewhere",
            "..\\elsewhere",
            "mine/../../elsewhere",
            "mine/..",
            "..",
            ".",
            "",
        ] {
            assert!(manifest_of(&skins, id).is_err(), "{id:?} read a manifest");
        }
        fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn every_skin_the_list_offers_can_be_read_whatever_its_folder_is_called() {
        let t = temp();
        let skins = t.join("skins");
        // One an import made, and four a person put there: a copy made in
        // the file manager, and names no import would give.
        let mut held = [
            "storm-kitty",
            "storm-kitty - Copy",
            "my_skin",
            "skin.v2",
            "ボツ",
        ]
        .map(String::from)
        .to_vec();
        held.sort();
        for name in &held {
            fs::create_dir_all(skins.join(name)).unwrap();
            fs::write(
                skins.join(name).join("manifest.json"),
                format!("[{name:?}]"),
            )
            .unwrap();
        }
        // Not skins: a folder with no manifest in it, and one left under an
        // id that ships, which the skin inside the app shadows.
        fs::create_dir_all(skins.join("half")).unwrap();
        fs::create_dir_all(skins.join("eyewall")).unwrap();
        fs::write(skins.join("eyewall/manifest.json"), "{}").unwrap();

        let listed = installed(&skins);
        assert_eq!(listed, held);
        for id in &listed {
            let (dir, manifest) = manifest_of(&skins, id)
                .unwrap_or_else(|e| panic!("{id:?} is offered and was refused: {e}"));
            assert_eq!((dir, manifest), (skins.join(id), format!("[{id:?}]")));
        }
        for id in ["half", "eyewall"] {
            assert!(manifest_of(&skins, id).is_err(), "{id:?} is not offered");
        }
        fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn something_that_is_not_a_zip_says_so() {
        let t = temp();
        let path = t.join("main.bmp");
        fs::write(&path, b"BM not a zip at all").unwrap();
        assert!(matches!(
            unpack(&path, &t.join("skins")),
            Err(SkinError::NotAZip(_))
        ));
    }

    #[test]
    fn an_id_is_a_folder_name_and_never_a_path() {
        let t = temp();
        assert!(child_of(&t, "good-2").is_ok());
        for bad in ["../escape", "a/b", "", "C:\\windows"] {
            assert!(child_of(&t, bad).is_err(), "{bad:?} should not be an id");
        }
    }

    #[test]
    fn contents_reads_back_the_art_and_the_two_text_files() {
        let t = temp();
        let skins = t.join("skins");
        let zip = write_zip(
            &t,
            "again.wsz",
            &[
                ("MAIN.BMP", b"BM"),
                ("PLEDIT.TXT", b"[Text]\r\nNormal=#00FF00\r\n"),
                ("VISCOLOR.TXT", b"1,2,3\r\n"),
            ],
        );
        unpack(&zip, &skins).unwrap();
        fs::write(skins.join("again/manifest.json"), "{}").unwrap();
        let c = contents(&skins.join("again"));
        // The manifest itself is not art, and everything else comes back.
        assert_eq!(c.files, vec!["main.bmp", "pledit.txt", "viscolor.txt"]);
        assert!(c.pledit.unwrap().contains("Normal"));
        assert_eq!(c.viscolor.unwrap().trim(), "1,2,3");
    }

    #[test]
    fn installed_lists_the_folders_that_have_a_manifest() {
        let t = temp();
        let skins = t.join("skins");
        fs::create_dir_all(skins.join("one")).unwrap();
        fs::create_dir_all(skins.join("two")).unwrap();
        fs::write(skins.join("one/manifest.json"), "{}").unwrap();
        assert_eq!(installed(&skins), vec!["one"]);
    }
}
