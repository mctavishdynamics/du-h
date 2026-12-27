//! Reads the list of a ZIP file, and the files in it one after the other.
//! Nothing in a ZIP file is believed: paths are checked, and a file that
//! unpacks to something else than the list says is refused.

use std::collections::HashMap;
use std::io::{self, Read};

use drive_archive::names;
use drive_protocol::fetch::{Entry, Listing};

use crate::web::{days, tell, Reason};

/// The list of a ZIP file with many entries is still smaller than this.
const LIST: u64 = 16 << 20;
/// Folders in folders.
const DEEP: usize = 64;

/// What the list says of one entry.
pub struct Raw {
    pub size: u64,
    pub packed: u64,
    pub method: u16,
    pub crc: u32,
    pub at: u64,
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

/// The upper half of the character set of old ZIP files.
const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

fn name_text(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(t) => t.into(),
        Err(_) => {
            let high: Vec<char> = CP437.chars().collect();
            let one = |b: &u8| match b {
                0..=127 => *b as char,
                _ => high[*b as usize - 128],
            };
            raw.iter().map(one).collect()
        }
    }
}

/// The folders and the name of an entry, or nothing when it leads elsewhere.
fn path_of(name: &str, unix: bool) -> Option<Vec<String>> {
    let name = if unix {
        name.to_string()
    } else {
        name.replace('\\', "/")
    };
    let drive = name.as_bytes().get(1) == Some(&b':') && !unix;
    if name.starts_with('/') || drive {
        return None;
    }
    let parts: Vec<String> = name
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .map(Into::into)
        .collect();
    let good = parts.iter().all(|p| names::check(p.as_bytes()).is_ok());
    (good && !parts.is_empty() && parts.len() <= DEEP).then_some(parts)
}

/// The time of an entry, which has no time zone, as if it were UTC.
fn time_of(date: u16, time: u16, extra: &[u8]) -> i64 {
    // The extended time has seconds since 1970.
    if let Some(t) = field(extra, 0x5455).filter(|f| f.first().is_some_and(|b| b & 1 == 1)) {
        if let Some(s) = u32_at(t, 1) {
            return i64::from(s as i32) * 1_000_000_000;
        }
    }
    let (d, t) = (i64::from(date), i64::from(time));
    let (month, day) = ((d >> 5) & 15, d & 31);
    if !(1..=12).contains(&month) || day == 0 {
        return 0;
    }
    let s = days(1980 + (d >> 9), month, day) * 86_400
        + (t >> 11) * 3600
        + ((t >> 5) & 63) * 60
        + (t & 31) * 2;
    s * 1_000_000_000
}

fn field(mut extra: &[u8], id: u16) -> Option<&[u8]> {
    while let (Some(k), Some(n)) = (u16_at(extra, 0), u16_at(extra, 2)) {
        let body = extra.get(4..4 + n as usize)?;
        if k == id {
            return Some(body);
        }
        extra = &extra[4 + n as usize..];
    }
    None
}

/// Reads the list with `read`, which gives so many bytes from a place on.
pub fn list(
    size: u64,
    read: &mut dyn FnMut(u64, usize) -> Result<Vec<u8>, Reason>,
) -> Result<(Listing, Vec<Raw>), Reason> {
    let bad = "archiveDamaged";
    let tail = size.min(22 + 65_535 + 20);
    let start = size - tail;
    let end = read(start, tail as usize)?;
    let i = (0..=end.len().checked_sub(22).ok_or(bad)?)
        .rev()
        .find(|&i| {
            end[i..].starts_with(b"PK\x05\x06")
                && u16_at(&end, i + 20).is_some_and(|n| i + 22 + n as usize <= end.len())
        })
        .ok_or(bad)?;
    let mut count = u64::from(u16_at(&end, i + 10).ok_or(bad)?);
    let mut length = u64::from(u32_at(&end, i + 12).ok_or(bad)?);
    let mut at = u64::from(u32_at(&end, i + 16).ok_or(bad)?);
    // Something may stand before the ZIP file, which moves all places.
    let mut moved = (start + i as u64).saturating_sub(at.saturating_add(length));
    if count == 0xffff || length == 0xffff_ffff || at == 0xffff_ffff {
        let l = i.checked_sub(20).ok_or(bad)?;
        if end[l..].starts_with(b"PK\x06\x07") {
            let place = u64_at(&end, l + 8).ok_or(bad)?;
            if place.checked_add(56).is_none_or(|e| e > size) {
                return Err(bad);
            }
            let wide = read(place, 56)?;
            if !wide.starts_with(b"PK\x06\x06") {
                return Err(bad);
            }
            count = u64_at(&wide, 32).ok_or(bad)?;
            length = u64_at(&wide, 40).ok_or(bad)?;
            at = u64_at(&wide, 48).ok_or(bad)?;
            moved = 0;
        }
    }
    if length > LIST {
        return Err("tooMany");
    }
    let at = at.checked_add(moved).ok_or(bad)?;
    if at.checked_add(length).is_none_or(|e| e > size) {
        return Err(bad);
    }
    let all = read(at, length as usize)?;
    let mut rest = &all[..];
    let mut out = Listing::default();
    let mut raws = Vec::new();
    // Each path that is taken, and whether it is a folder.
    let mut seen: HashMap<Vec<String>, bool> = HashMap::new();
    for index in 0..count {
        if !rest.starts_with(b"PK\x01\x02") {
            return Err(bad);
        }
        let n = |i| u16_at(rest, i).map(usize::from);
        let (name, extra, note) = (n(28).ok_or(bad)?, n(30).ok_or(bad)?, n(32).ok_or(bad)?);
        let one = rest.get(..46 + name + extra + note).ok_or(bad)?;
        let title = &one[46..46 + name];
        let extra = &one[46 + name..46 + name + extra];
        let half = |i| u16_at(one, i).expect("within");
        let word = |i| u32_at(one, i).expect("within");
        let mut raw = Raw {
            method: half(10),
            crc: word(16),
            packed: word(20).into(),
            size: word(24).into(),
            at: word(42).into(),
        };
        // The wide numbers are there only for those that did not fit.
        let mut wide = field(extra, 1).unwrap_or(&[]);
        for v in [&mut raw.size, &mut raw.packed, &mut raw.at] {
            if *v == 0xffff_ffff {
                if let Some(w) = u64_at(wide, 0) {
                    *v = w;
                    wide = &wide[8..];
                }
            }
        }
        raw.at = raw.at.checked_add(moved).ok_or(bad)?;
        let flags = half(8);
        let unix = half(4) >> 8 == 3;
        let kind = if unix {
            (word(38) >> 16) & 0o170_000
        } else {
            0
        };
        let text = name_text(title);
        let folder = text.ends_with('/') || (!unix && text.ends_with('\\')) || kind == 0o040_000;
        let path = path_of(&text, unix);
        rest = &rest[one.len()..];
        let left = &mut out.left_out;
        // What hides its names is left out as encrypted, whatever they say.
        if flags & 0x2041 != 0 {
            left.encrypted += 1;
        } else if !matches!(kind, 0 | 0o040_000 | 0o100_000) {
            left.links += 1;
        } else {
            match path {
                None => left.names += 1,
                Some(_) if !folder && !matches!(raw.method, 0 | 8) => left.packed += 1,
                Some(path) => {
                    let above = (1..path.len()).any(|n| seen.get(&path[..n]) == Some(&false));
                    let same = seen.get(&path);
                    if above || (same.is_some() && !(folder && same == Some(&true))) {
                        left.twice += 1;
                    } else {
                        if !folder {
                            let ends = raw
                                .at
                                .checked_add(30)
                                .and_then(|e| e.checked_add(raw.packed));
                            if ends.is_none_or(|e| e > size)
                                || (raw.method == 0 && raw.packed != raw.size)
                            {
                                return Err(bad);
                            }
                        }
                        for n in 1..path.len() {
                            seen.entry(path[..n].to_vec()).or_insert(true);
                        }
                        let new = seen.insert(path.clone(), folder).is_none();
                        if new || !folder {
                            out.entries.push(Entry {
                                index,
                                path,
                                size: if folder { 0 } else { raw.size },
                                folder,
                                mtime_ns: time_of(half(14), half(12), extra),
                            });
                        }
                    }
                }
            }
        }
        raws.push(raw);
    }
    out.count = count;
    Ok((out, raws))
}

/// The contents of one entry. `from` stands at its beginning. It gives an
/// error where they are not what the list says.
pub fn contents<'a>(raw: &Raw, from: &'a mut dyn Read) -> io::Result<Contents<'a>> {
    let mut head = [0; 30];
    from.read_exact(&mut head).map_err(damaged)?;
    let n = |i| u64::from(u16_at(&head, i).expect("within"));
    if !head.starts_with(b"PK\x03\x04") {
        return Err(tell("archiveDamaged"));
    }
    let skip = n(26) + n(28);
    let passed = io::copy(&mut (&mut *from).take(skip), &mut io::sink())?;
    if passed != skip {
        return Err(tell("archiveDamaged"));
    }
    let packed = from.take(raw.packed);
    Ok(Contents {
        inner: match raw.method {
            0 => Inner::Stored(packed),
            _ => Inner::Packed(flate2::read::DeflateDecoder::new(packed)),
        },
        left: raw.size,
        crc: flate2::Crc::new(),
        wanted: raw.crc,
        used: 30 + skip,
    })
}

/// Keeps what the web said, and calls the rest damage.
fn damaged(e: io::Error) -> io::Error {
    tell(crate::web::told(&e, "archiveDamaged"))
}

enum Inner<'a> {
    Stored(io::Take<&'a mut dyn Read>),
    Packed(flate2::read::DeflateDecoder<io::Take<&'a mut dyn Read>>),
}

pub struct Contents<'a> {
    inner: Inner<'a>,
    left: u64,
    crc: flate2::Crc,
    wanted: u32,
    used: u64,
}

impl Contents<'_> {
    /// How many bytes of the ZIP file the head of the entry took.
    pub fn head(&self) -> u64 {
        self.used
    }

    fn some(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match &mut self.inner {
            Inner::Stored(r) => r.read(out),
            Inner::Packed(r) => r.read(out),
        }
        .map_err(damaged)
    }
}

impl Read for Contents<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            // It ends here, and has the checksum of the list.
            if self.some(&mut [0])? != 0 || self.crc.sum() != self.wanted {
                return Err(tell("archiveDamaged"));
            }
            return Ok(0);
        }
        let most = out
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.some(&mut out[..most])?;
        if n == 0 {
            return Err(tell("archiveDamaged"));
        }
        self.crc.update(&out[..n]);
        self.left -= n as u64;
        Ok(n)
    }
}

/// Makes ZIP files for tests, also hostile ones. A release has none of it.
#[cfg(debug_assertions)]
pub mod make {
    use std::io::Write;

    pub struct One<'a> {
        pub name: &'a [u8],
        pub data: &'a [u8],
        pub deflate: bool,
        pub mode: u32,
        pub flags: u16,
        /// What the list says of the size, where that is a lie.
        pub says: Option<u32>,
    }

    pub fn file<'a>(name: &'a str, data: &'a [u8]) -> One<'a> {
        One {
            name: name.as_bytes(),
            data,
            deflate: true,
            mode: 0o100_644,
            flags: 0,
            says: None,
        }
    }

    pub fn zip(all: &[One]) -> Vec<u8> {
        let (mut out, mut list) = (Vec::new(), Vec::new());
        for o in all {
            let packed = if o.deflate {
                let mut e = flate2::write::DeflateEncoder::new(Vec::new(), Default::default());
                e.write_all(o.data).expect("memory");
                e.finish().expect("memory")
            } else {
                o.data.to_vec()
            };
            let mut crc = flate2::Crc::new();
            crc.update(o.data);
            let mut both = Vec::new();
            for n in [20, o.flags, if o.deflate { 8 } else { 0 }, 0x6000, 0x5a21] {
                both.extend_from_slice(&n.to_le_bytes());
            }
            for n in [
                crc.sum(),
                packed.len() as u32,
                o.says.unwrap_or(o.data.len() as u32),
            ] {
                both.extend_from_slice(&n.to_le_bytes());
            }
            both.extend_from_slice(&(o.name.len() as u16).to_le_bytes());
            both.extend_from_slice(&0u16.to_le_bytes());
            let at = out.len() as u32;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&both);
            out.extend_from_slice(o.name);
            out.extend_from_slice(&packed);
            list.extend_from_slice(b"PK\x01\x02\x14\x03");
            list.extend_from_slice(&both);
            list.extend_from_slice(&[0; 6]);
            list.extend_from_slice(&(o.mode << 16).to_le_bytes());
            list.extend_from_slice(&at.to_le_bytes());
            list.extend_from_slice(o.name);
        }
        let at = out.len() as u32;
        out.extend_from_slice(&list);
        out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
        for _ in 0..2 {
            out.extend_from_slice(&(all.len() as u16).to_le_bytes());
        }
        out.extend_from_slice(&(list.len() as u32).to_le_bytes());
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        out
    }
}

#[cfg(test)]
mod tests {
    use drive_protocol::fetch::LeftOut;

    use super::make::{file, zip, One};
    use super::*;
    use crate::web::told;

    fn look(b: &[u8]) -> Result<(Listing, Vec<Raw>), Reason> {
        list(b.len() as u64, &mut |at, n| {
            Ok(b[at as usize..at as usize + n].to_vec())
        })
    }

    fn read(b: &[u8], raw: &Raw) -> Result<Vec<u8>, Reason> {
        let mut from = &b[raw.at as usize..];
        let mut out = Vec::new();
        contents(raw, &mut from)
            .and_then(|mut c| c.read_to_end(&mut out))
            .map(|_| out)
            .map_err(|e| told(&e, "other"))
    }

    #[test]
    fn files_come_out_as_they_went_in() {
        let big = vec![7; 300_000];
        let stored = One {
            deflate: false,
            ..file("top/b.bin", &big)
        };
        let z = zip(&[
            file("top/", b""),
            file("top/a.txt", b"hello"),
            stored,
            file("top/none", b""),
        ]);
        let (l, raws) = look(&z).unwrap();
        let paths: Vec<_> = l
            .entries
            .iter()
            .map(|e| (e.path.join("/"), e.folder, e.size))
            .collect();
        assert_eq!(
            paths,
            [
                ("top".to_string(), true, 0),
                ("top/a.txt".into(), false, 5),
                ("top/b.bin".into(), false, 300_000),
                ("top/none".into(), false, 0),
            ]
        );
        assert_eq!(read(&z, &raws[1]).unwrap(), b"hello");
        assert_eq!(read(&z, &raws[2]).unwrap(), big);
        assert_eq!(read(&z, &raws[3]).unwrap(), b"");
        assert_eq!(l.left_out, LeftOut::default());
        // 2025-01-01 12:00
        assert_eq!(l.entries[1].mtime_ns, 1_735_732_800_000_000_000);
        // Something stands before the ZIP file, as in one that unpacks itself.
        let moved = [&b"#!/bin/sh\n"[..], &z].concat();
        let (_, raws) = look(&moved).unwrap();
        assert_eq!(read(&moved, &raws[1]).unwrap(), b"hello");
    }

    #[test]
    fn what_leads_elsewhere_is_left_out() {
        let z = zip(&[
            file("../up", b"x"),
            file("/etc/passwd", b"x"),
            file("a/../../b", b"x"),
            One {
                name: b"nul\0",
                ..file("", b"x")
            },
            One {
                mode: 0o120_777,
                ..file("link", b"/etc/passwd")
            },
            One {
                flags: 1,
                ..file("secret", b"x")
            },
            file("a", b"1"),
            file("a", b"2"),
            file("a/b", b"3"),
            file("./c", b"4"),
            One {
                name: b"\x81ber",
                ..file("", b"x")
            },
        ]);
        let (l, raws) = look(&z).unwrap();
        let names: Vec<_> = l.entries.iter().map(|e| e.path.join("/")).collect();
        assert_eq!(names, ["a", "c", "über"]);
        assert_eq!(
            l.left_out,
            LeftOut {
                names: 4,
                links: 1,
                encrypted: 1,
                twice: 2,
                packed: 0
            }
        );
        assert_eq!((l.count, l.left_out.all()), (11, 8));
        assert_eq!(read(&z, &raws[l.entries[0].index as usize]).unwrap(), b"1");
    }

    #[test]
    fn a_file_that_is_not_what_the_list_says_is_refused() {
        let zeros = vec![0; 1 << 20];
        // It says that it is small, and unpacks to much more.
        let z = zip(&[One {
            says: Some(10),
            ..file("bomb", &zeros)
        }]);
        let (l, raws) = look(&z).unwrap();
        assert_eq!(l.entries[0].size, 10);
        assert_eq!(read(&z, &raws[0]), Err("archiveDamaged"));
        let z = zip(&[One {
            says: Some(9_999_999),
            ..file("short", &zeros)
        }]);
        assert_eq!(read(&z, &look(&z).unwrap().1[0]), Err("archiveDamaged"));
        let mut z = zip(&[One {
            deflate: false,
            ..file("a", b"hello")
        }]);
        z[31] = b'j';
        assert_eq!(read(&z, &look(&z).unwrap().1[0]), Err("archiveDamaged"));
    }

    #[test]
    fn a_damaged_list_is_refused_and_never_panics() {
        let z = zip(&[file("a", b"hello"), file("b/c", b"world")]);
        for n in 0..z.len() {
            assert!(look(&z[..n]).is_err(), "{n}");
        }
        for i in 0..z.len() {
            for v in [0, 0x7f, 0xff] {
                let mut bad = z.clone();
                bad[i] = v;
                if let Ok((l, raws)) = look(&bad) {
                    for e in l.entries.iter().filter(|e| !e.folder) {
                        let _ = read(&bad, &raws[e.index as usize]);
                    }
                }
            }
        }
    }
}
