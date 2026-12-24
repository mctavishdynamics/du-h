//! What a file holds, for the search on the clients: the words of texts,
//! PDFs and office documents, and the tags of pictures, songs and videos.
//!
//! The files are hostile input. Every parser runs in the sandbox of the
//! decoders, without network and keys, with bounds on memory, time and
//! output: Poppler reads PDFs, FFprobe reads tags, and this program runs
//! itself there for texts and office documents. What comes back is bounded
//! text and nothing else. Places from the GPS of a camera are left out.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use drive_client::content::{Extract, Fragment};
use serde_json::Value;

use crate::media::{gather, has_tool, sandboxed, start, tool, Limits};

pub const NO_TOOL: &str = "the text of a PDF needs poppler-utils on this computer";
pub const NO_TEXT: &str = "this file holds nothing that can be read for the search";

/// The largest file that is read for its text; tags have no such bound.
pub const LARGEST: u64 = 256 << 20;
/// The most text that is read from one file.
const TEXT: u64 = 16 << 20;
/// The most that one part of an office document unpacks to, and all parts.
const PART: u64 = 64 << 20;
const PARTS: u64 = 256 << 20;

const LIMITS: Limits = Limits {
    memory: 1 << 30,
    seconds: 60,
    cpu: 60,
    file: 1 << 20,
    background: true,
};

pub fn able(how: Extract) -> bool {
    how != Extract::Pdf || (has_tool("pdftotext") && has_tool("pdfinfo"))
}

/// Extracts the fields of `work/in`.
pub(crate) fn fragment(
    work: &Path,
    how: Extract,
    stop: &dyn Fn() -> bool,
) -> Result<Fragment, String> {
    let made = match how {
        Extract::Pdf => pdf(work, stop),
        Extract::Tags => tags(work, stop),
        Extract::Text | Extract::Office => own(work, how, stop),
    };
    if stop() {
        return Err("the work was stopped".into());
    }
    match made {
        Ok(f) => Ok(f),
        // Not the fault of the file.
        Err(e) if e.starts_with("cannot start") => Err(e),
        // A broken or locked file has no fields. That is a result, too:
        // nobody needs to try it again.
        Err(_) => Ok(Fragment::default()),
    }
}

/// Runs this program in the sandbox.
fn own(work: &Path, how: Extract, stop: &dyn Fn() -> bool) -> Result<Fragment, String> {
    let me = std::env::current_exe().map_err(|e| format!("cannot start the reader: {e}"))?;
    let me = me.to_str().ok_or("cannot start the reader: its path")?;
    if !Path::new(me).exists() {
        return Err("cannot start the reader: this program was replaced".into());
    }
    let args = ["extract", how.name()].map(String::from);
    let out = sandboxed(work, me, &args, LIMITS, stop)?;
    Fragment::decode(&out).map_err(|e| e.message)
}

fn pdf(work: &Path, stop: &dyn Fn() -> bool) -> Result<Fragment, String> {
    let info = ["-enc", "UTF-8", "/work/in"].map(String::from);
    let mut f = Fragment::default();
    if let Ok(out) = sandboxed(work, &tool("pdfinfo"), &info, LIMITS, stop) {
        for line in String::from_utf8_lossy(&out).lines() {
            for (key, name) in [
                ("Title:", "title"),
                ("Author:", "author"),
                ("Subject:", "subject"),
                ("Keywords:", "keywords"),
            ] {
                if let Some(value) = line.strip_prefix(key) {
                    f.tag(name, value);
                }
            }
        }
    }
    let args = ["-q", "-enc", "UTF-8", "/work/in", "-"].map(String::from);
    let child = start(
        work,
        &tool("pdftotext"),
        &args,
        LIMITS,
        None,
        std::process::Stdio::null(),
    )?;
    let (out, cut) = gather(child, LIMITS, TEXT, stop)?;
    f.words(&String::from_utf8_lossy(&out));
    f.cut |= cut;
    Ok(f)
}

/// The tags that are worth a search, by the names that FFmpeg gives them.
const TAGS: &[(&str, &str)] = &[
    ("title", "title"),
    ("artist", "artist"),
    ("album", "album"),
    ("album_artist", "artist"),
    ("composer", "composer"),
    ("genre", "genre"),
    ("date", "date"),
    ("creation_time", "date"),
    ("description", "description"),
    ("comment", "comment"),
    ("make", "camera"),
    ("model", "camera"),
    ("com.apple.quicktime.make", "camera"),
    ("com.apple.quicktime.model", "camera"),
    ("imagedescription", "description"),
    ("copyright", "copyright"),
    ("datetimeoriginal", "date"),
    ("0xa434", "lens"),
    ("lensmodel", "lens"),
];

fn tags(work: &Path, stop: &dyn Fn() -> bool) -> Result<Fragment, String> {
    let ask = |more: &str| {
        let args = [
            "-v",
            "error",
            "-read_intervals",
            "%+#1",
            "-show_entries",
            &format!("format=duration:format_tags:stream_tags{more}"),
            "-of",
            "json",
            "/work/in",
        ]
        .map(String::from);
        sandboxed(work, &tool("ffprobe"), &args, LIMITS, stop)
    };
    // The data of a camera comes with the first picture.
    let out = ask(":frame_tags").or_else(|e| if stop() { Err(e) } else { ask("") })?;
    let v: Value = serde_json::from_slice(&out).map_err(|e| e.to_string())?;
    let mut f = Fragment::default();
    let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    let mut groups = vec![v["format"]["tags"].clone()];
    groups.extend(list("streams").iter().map(|s| s["tags"].clone()));
    groups.extend(list("frames").iter().take(1).map(|s| s["tags"].clone()));
    for (key, value) in groups.iter().filter_map(Value::as_object).flatten() {
        let key = key.rsplit('/').next().unwrap_or(key).to_ascii_lowercase();
        let Some((_, name)) = TAGS.iter().find(|t| t.0 == key) else {
            continue;
        };
        let Some(value) = value.as_str() else {
            continue;
        };
        // The camera writes a day as 2024:05:06.
        let value = match (*name, value.get(..10)) {
            ("date", Some(day)) if day.matches(':').count() == 2 => day.replace(':', "-"),
            _ => value.to_string(),
        };
        if !f.fields.iter().any(|(n, v)| n == name && *v == value) {
            f.tag(name, &value);
        }
    }
    let ms = crate::proxy::duration_ms(&v);
    if ms >= 1000 {
        let s = ms / 1000;
        let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
        let length = if h > 0 {
            format!("{h}:{m:02}:{s:02}")
        } else {
            format!("{m}:{s:02}")
        };
        f.tag("duration", &length);
    }
    Ok(f)
}

// -- the part that runs in the sandbox ---------------------------------------------

/// The file that the reader reads. Only Linux can name the folder `/work`.
pub const INPUT: &str = if cfg!(target_os = "linux") {
    "/work/in"
} else {
    "in"
};

/// Reads [`INPUT`] and gives the encoded fragment. The daemon starts this
/// program with the hidden command `extract` for it.
pub fn inside(how: &str, file: &Path) -> Result<Vec<u8>, String> {
    let f = match how {
        "text" => text(file)?,
        "office" => office(&std::fs::read(file).map_err(|e| e.to_string())?)?,
        _ => return Err("an unknown kind of file".into()),
    };
    Ok(f.encode())
}

fn text(file: &Path) -> Result<Fragment, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .and_then(|f| f.take(TEXT + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    let mut f = Fragment {
        cut: bytes.len() as u64 > TEXT,
        ..Fragment::default()
    };
    bytes.truncate(TEXT as usize);
    let wide = |of: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| of([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    };
    let words = match bytes.get(..2) {
        Some([0xff, 0xfe]) => wide(u16::from_le_bytes),
        Some([0xfe, 0xff]) => wide(u16::from_be_bytes),
        // A file with this in it is no text, whatever its name says.
        _ if bytes.contains(&0) => return Ok(Fragment::default()),
        _ => match std::str::from_utf8(&bytes) {
            Ok(t) => t.to_string(),
            // The end of a cut file can fall into a letter.
            Err(e) if f.cut && e.valid_up_to() + 4 > bytes.len() => {
                String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned()
            }
            // Western text from before UTF-8, where each byte is a letter.
            Err(_) => bytes.iter().map(|b| *b as char).collect(),
        },
    };
    f.words(words.trim_start_matches('\u{feff}'));
    Ok(f)
}

/// The entries of a ZIP archive: their method, and where their data is.
fn entries(zip: &[u8]) -> Result<HashMap<String, (u16, &[u8])>, String> {
    let odd = || "not a readable archive".to_string();
    let u16_at = |i: usize| {
        let b = zip.get(i..i.checked_add(2)?)?;
        Some(u16::from_le_bytes([b[0], b[1]]) as usize)
    };
    let u32_at = |i: usize| {
        let b = zip.get(i..i.checked_add(4)?)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    // The list of the entries stands at the end, before a comment.
    let from = zip.len().saturating_sub(22 + 65_535);
    let end = zip[from..]
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .ok_or_else(odd)?
        + from;
    let count = u16_at(end + 10).ok_or_else(odd)?;
    let mut at = u32_at(end + 16).ok_or_else(odd)?;
    let mut all = HashMap::new();
    for _ in 0..count.min(20_000) {
        let entry = (|| {
            let method = u16_at(at.checked_add(10)?)? as u16;
            let size = u32_at(at + 20)?;
            let (name, extra, comment) = (u16_at(at + 28)?, u16_at(at + 30)?, u16_at(at + 32)?);
            let local = u32_at(at + 42)?;
            let title = zip.get(at + 46..at + 46 + name)?;
            // The local header has a length of its extra field of its own.
            let data = local
                .checked_add(30)?
                .checked_add(u16_at(local.checked_add(26)?)?)?
                .checked_add(u16_at(local + 28)?)?;
            let data = zip.get(data..data.checked_add(size)?)?;
            at += 46 + name + extra + comment;
            Some((String::from_utf8_lossy(title).into_owned(), (method, data)))
        })();
        let (name, entry) = entry.ok_or_else(odd)?;
        all.insert(name, entry);
    }
    Ok(all)
}

/// The text of the XML of one part, with a space where a paragraph, a cell
/// or a line ends. `only` names the elements whose text counts.
fn xml_text(
    part: impl Read,
    room: &mut u64,
    mut each: impl FnMut(&str, &str),
) -> Result<(), String> {
    use quick_xml::events::Event;
    let mut reader =
        quick_xml::Reader::from_reader(std::io::BufReader::new(part.take(PART.min(*room))));
    let mut buf = Vec::new();
    let mut inside: Vec<String> = Vec::new();
    loop {
        buf.clear();
        // What stands before a break in a damaged file still counts.
        let Ok(event) = reader.read_event_into(&mut buf) else {
            break;
        };
        let name = |n: quick_xml::name::LocalName| n.as_ref().to_string();
        match event {
            Event::Start(e) if inside.len() < 1000 => inside.push(name(e.local_name())),
            Event::Start(_) => return Err("the document is nested too deep".into()),
            Event::Empty(_) => each(inside.last().map_or("", |s| s), " "),
            Event::End(e) => {
                let ended = name(e.local_name());
                inside.pop();
                if [
                    "p",
                    "h",
                    "tc",
                    "si",
                    "tr",
                    "title",
                    "creator",
                    "subject",
                    "keyword",
                    "keywords",
                    "description",
                ]
                .contains(&ended.as_str())
                {
                    each(&ended, " ");
                }
            }
            Event::Text(t) => each(inside.last().map_or("", |s| s), &t.xml10_content()),
            Event::CData(t) => each(inside.last().map_or("", |s| s), &t.xml10_content()),
            Event::GeneralRef(r) => {
                let c = match r.resolve_char_ref() {
                    Ok(Some(c)) => c,
                    _ => match r.xml10_content().as_ref() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        // No other name is ever looked up.
                        _ => ' ',
                    },
                };
                each(inside.last().map_or("", |s| s), c.encode_utf8(&mut [0; 4]));
            }
            Event::Eof => break,
            _ => {}
        }
        if reader.buffer_position() >= PART.min(*room) {
            break;
        }
    }
    *room = room.saturating_sub(reader.buffer_position());
    Ok(())
}

fn office(zip: &[u8]) -> Result<Fragment, String> {
    let all = entries(zip)?;
    let mut room = PARTS;
    let open = |name: &str| -> Option<Box<dyn Read + '_>> {
        match all.get(name)? {
            (0, data) => Some(Box::new(*data)),
            (8, data) => Some(Box::new(flate2::read::DeflateDecoder::new(*data))),
            _ => None,
        }
    };
    let mut f = Fragment::default();
    for about in ["docProps/core.xml", "meta.xml"] {
        let Some(part) = open(about) else { continue };
        let mut found: HashMap<&str, String> = HashMap::new();
        xml_text(part, &mut room, |within, text| {
            let field = match within {
                "title" => "title",
                "creator" | "initial-creator" => "author",
                "subject" => "subject",
                "keywords" | "keyword" => "keywords",
                "description" => "description",
                _ => return,
            };
            let all = found.entry(field).or_default();
            if all.len() < 2000 {
                all.push_str(text);
            }
        })?;
        for name in ["title", "author", "subject", "keywords", "description"] {
            if let Some(value) = found.get(name) {
                f.tag(name, value);
            }
        }
    }
    let mut parts: Vec<&String> = all
        .keys()
        .filter(|n| {
            let numbered = |before: &str| {
                n.strip_prefix(before)
                    .and_then(|r| r.strip_suffix(".xml"))
                    .is_some_and(|r| r.bytes().all(|b| b.is_ascii_digit()))
            };
            [
                "word/document.xml",
                "word/footnotes.xml",
                "word/endnotes.xml",
                "xl/sharedStrings.xml",
                "content.xml",
            ]
            .contains(&n.as_str())
                || numbered("word/header")
                || numbered("word/footer")
                || numbered("ppt/slides/slide")
                || numbered("ppt/notesSlides/notesSlide")
        })
        .collect();
    // Slide 10 comes after slide 9.
    parts.sort_by_key(|n| (n.len(), n.as_str()));
    let mut text = String::new();
    for name in parts {
        if text.len() as u64 > TEXT || room == 0 {
            f.cut = true;
            break;
        }
        let Some(part) = open(name) else { continue };
        xml_text(part, &mut room, |_, t| {
            if (text.len() as u64) <= TEXT {
                text.push_str(t);
            }
        })?;
    }
    f.cut |= text.len() as u64 > TEXT || room == 0;
    f.words(&text);
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A ZIP archive with these entries, packed.
    pub fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let (mut out, mut list) = (Vec::new(), Vec::new());
        for (name, plain) in entries {
            let mut e = flate2::write::DeflateEncoder::new(Vec::new(), Default::default());
            e.write_all(plain).unwrap();
            let data = e.finish().unwrap();
            let at = out.len() as u32;
            out.extend(b"PK\x03\x04\x14\0\0\0\x08\0\0\0\0\0");
            for n in [0, data.len() as u32, plain.len() as u32] {
                out.extend(n.to_le_bytes());
            }
            out.extend((name.len() as u16).to_le_bytes());
            out.extend([0, 0]);
            out.extend(name.as_bytes());
            out.extend(&data);
            list.extend(b"PK\x01\x02\x14\0\x14\0\0\0\x08\0\0\0\0\0");
            for n in [0, data.len() as u32, plain.len() as u32] {
                list.extend(n.to_le_bytes());
            }
            list.extend((name.len() as u16).to_le_bytes());
            list.extend([0; 12]);
            list.extend(at.to_le_bytes());
            list.extend(name.as_bytes());
        }
        let at = out.len() as u32;
        out.extend(&list);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend((list.len() as u32).to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    fn field<'a>(f: &'a Fragment, name: &str) -> &'a str {
        f.fields.iter().find(|x| x.0 == name).map_or("", |x| &x.1)
    }

    #[test]
    fn an_office_document_gives_its_words_and_its_title() {
        let doc = br#"<?xml version="1.0"?><w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Quar</w:t></w:r><w:r><w:t>terly</w:t></w:r></w:p><w:p><w:t>profit &amp; loss</w:t><w:tab/><w:t>gr&#252;n</w:t></w:p></w:body></w:document>"#;
        let core = br#"<cp:coreProperties xmlns:cp="c" xmlns:dc="d"><dc:title>The year</dc:title><dc:creator>A person</dc:creator></cp:coreProperties>"#;
        let f = office(&zip(&[
            ("word/document.xml", doc),
            ("docProps/core.xml", core),
        ]))
        .unwrap();
        // A word that the program cut into runs is whole again.
        assert_eq!(field(&f, "text"), "Quarterly profit loss gr\u{fc}n");
        assert_eq!(
            (field(&f, "title"), field(&f, "author")),
            ("The year", "A person")
        );
        let sheet =
            br#"<sst><si><t>Income</t></si><si><r><t>Ex</t></r><r><t>penses</t></r></si></sst>"#;
        let f = office(&zip(&[("xl/sharedStrings.xml", sheet)])).unwrap();
        assert_eq!(field(&f, "text"), "Income Expenses");
        let odt = br#"<office:document-content><text:h>Head</text:h><text:p>one<text:line-break/>two</text:p></office:document-content>"#;
        let f = office(&zip(&[("content.xml", odt)])).unwrap();
        assert_eq!(field(&f, "text"), "Head one two");
    }

    #[test]
    fn hostile_documents_end_within_their_bounds() {
        // Entities that name each other are never resolved.
        let bomb = br#"<!DOCTYPE x [<!ENTITY a "aaaaaaaa"><!ENTITY b "&a;&a;&a;">]><x><p>&b;&b;</p><p>end</p></x>"#;
        let f = office(&zip(&[("content.xml", bomb)])).unwrap();
        assert_eq!(field(&f, "text"), "end");
        // A part that unpacks to far more than it may is cut.
        let mut big = b"<x><p>first ".to_vec();
        big.resize(200 << 20, b' ');
        let f = office(&zip(&[("content.xml", &big)])).unwrap();
        assert_eq!(field(&f, "text"), "first");
        let deep = b"<a>".repeat(5000);
        assert!(office(&zip(&[("content.xml", &deep)])).is_err());
        // Lengths that point outside the file.
        let good = zip(&[("content.xml", b"<x>a</x>")]);
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] = 0xff;
            let _ = office(&bad);
        }
        for n in 0..good.len() {
            let _ = office(&good[..n]);
        }
    }

    #[test]
    fn a_text_is_read_in_the_usual_encodings() {
        let dir = std::env::temp_dir().join(format!("drive-extract-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("in");
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend("gr\u{fc}n".encode_utf16().flat_map(u16::to_le_bytes));
        for (bytes, want) in [
            ("gr\u{fc}n".as_bytes(), "gr\u{fc}n"),
            (b"gr\xfcn", "gr\u{fc}n"),
            (&utf16, "gr\u{fc}n"),
            (b"a\0b", ""),
        ] {
            std::fs::write(&file, bytes).unwrap();
            assert_eq!(field(&text(&file).unwrap(), "text"), want);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
