//! The picture inside a camera RAW file. A camera puts a JPEG of the photo
//! beside the data of its sensor, and the previews are made from that; the
//! sensor data is never decoded. The formats differ, so the file is searched
//! for whole JPEG streams, within a bound of work, and the largest one wins.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;

/// What a file without such a picture is told as.
pub const NO_PICTURE: &str = "the RAW file holds no picture that can be shown";

/// The names of RAW files.
pub fn is_raw(name: &str) -> bool {
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    drive_client::media::RAW
        .iter()
        .any(|r| r.eq_ignore_ascii_case(ext))
}

const PART: usize = 256 << 10;

/// Reads a file at any place through one buffer.
struct Window<'a> {
    file: &'a File,
    size: u64,
    at: u64,
    part: Vec<u8>,
    /// What may still be read before the search gives up.
    budget: u64,
}

impl Window<'_> {
    fn byte(&mut self, at: u64) -> Option<u8> {
        if at >= self.size {
            return None;
        }
        self.budget = self.budget.checked_sub(1)?;
        if at < self.at || at >= self.at + self.part.len() as u64 {
            let len = PART.min((self.size - at) as usize);
            self.budget = self.budget.checked_sub(len as u64)?;
            self.part.resize(len, 0);
            self.at = at;
            self.file.read_exact_at(&mut self.part, at).ok()?;
        }
        Some(self.part[(at - self.at) as usize])
    }

    fn short(&mut self, at: u64) -> Option<u64> {
        Some(u64::from(self.byte(at)?) << 8 | u64::from(self.byte(at + 1)?))
    }

    /// Walks the JPEG that begins at `start`: where it ends, and its pixels.
    /// None for anything else, also for the lossless JPEG of sensor data.
    fn jpeg(&mut self, start: u64) -> Option<(u64, u64)> {
        let mut at = start + 2;
        let mut pixels = 0;
        loop {
            if self.byte(at)? != 0xff {
                return None;
            }
            let marker = self.byte(at + 1)?;
            match marker {
                0xff => at += 1,
                0xd9 => return (pixels > 0).then_some((at + 2, pixels)),
                0x01 | 0xd0..=0xd7 => at += 2,
                0x00 | 0xd8 | 0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return None,
                _ => {
                    let length = self.short(at + 2).filter(|l| *l >= 2)?;
                    if matches!(marker, 0xc0..=0xc2) {
                        // Eight bits for each sample, as every picture for
                        // people has.
                        if self.byte(at + 4)? != 8 {
                            return None;
                        }
                        pixels = self.short(at + 5)? * self.short(at + 7)?;
                    }
                    at += 2 + length;
                    if marker == 0xda {
                        // The coded data goes on to the next real marker.
                        while !(self.byte(at)? == 0xff
                            && !matches!(self.byte(at + 1)?, 0x00 | 0xd0..=0xd7 | 0xff))
                        {
                            at += 1;
                        }
                    }
                }
            }
        }
    }
}

/// The orientation that a TIFF header at `base` gives, 1 to 8.
fn orientation(w: &mut Window, base: u64) -> Option<u8> {
    let little = match (w.byte(base)?, w.byte(base + 1)?) {
        (b'I', b'I') => true,
        (b'M', b'M') => false,
        _ => return None,
    };
    let mut number = |at: u64, len: u64| -> Option<u64> {
        let mut n = 0;
        for i in 0..len {
            let i = if little { len - 1 - i } else { i };
            n = n << 8 | u64::from(w.byte(at + i)?);
        }
        Some(n)
    };
    let first = base + number(base + 4, 4)?;
    for i in 0..number(first, 2)?.min(500) {
        let entry = first + 2 + 12 * i;
        if number(entry, 2)? == 0x0112 {
            let o = number(entry + 8, 2)?;
            return (1..=8).contains(&o).then_some(o as u8);
        }
    }
    None
}

/// The orientation that a JPEG at `start` tells itself.
fn told(w: &mut Window, start: u64) -> Option<u8> {
    let mut at = start + 2;
    while w.byte(at)? == 0xff && matches!(w.byte(at + 1)?, 0xe0..=0xef) {
        let exif = (0..6)
            .map(|i| w.byte(at + 4 + i))
            .collect::<Option<Vec<_>>>()?;
        if exif == b"Exif\0\0" {
            return orientation(w, at + 10);
        }
        at += 2 + w.short(at + 2)?;
    }
    None
}

/// Writes the largest picture inside the RAW file `from` to the new file
/// `to`, with the orientation that the camera noted.
pub fn picture(
    from: &Path,
    to: &Path,
    most_pixels: u64,
    stop: &dyn Fn() -> bool,
) -> Result<(), String> {
    let mut file = File::open(from).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let reader = file.try_clone().map_err(|e| e.to_string())?;
    let mut w = Window {
        file: &reader,
        size,
        at: 0,
        part: Vec::new(),
        // The search reads the file once and each picture in it once more.
        budget: size.saturating_mul(6).saturating_add(64 << 20),
    };
    let mut best: Option<(u64, u64, u64)> = None;
    // The orientation stands in the header, or in a box of its own (CR3).
    let mut turned = orientation(&mut w, 0);
    let mut last = [0u8; 4];
    let mut at = 0;
    while let Some(b) = w.byte(at) {
        if at % (1 << 20) == 0 && stop() {
            return Err("the work was stopped".into());
        }
        last = [last[1], last[2], last[3], b];
        at += 1;
        if turned.is_none() && &last == b"CMT1" {
            turned = orientation(&mut w, at);
        }
        if last[1..] == [0xff, 0xd8, 0xff] {
            let start = at - 3;
            if let Some((end, pixels)) = w.jpeg(start) {
                if pixels <= most_pixels && best.is_none_or(|b| pixels > b.2) {
                    best = Some((start, end, pixels));
                }
                at = end;
            }
        }
    }
    let (start, end, _) = best.ok_or(NO_PICTURE)?;
    w.budget = 64 << 20;
    let own = told(&mut w, start);
    let mut out = crate::media::private_file(to)?;
    let mut put = |b: &[u8]| out.write_all(b).map_err(|e| e.to_string());
    put(&[0xff, 0xd8])?;
    if let (None, Some(o)) = (own, turned) {
        // An Exif part with the one tag, before all others.
        put(b"\xff\xe1\x00\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0")?;
        put(&[o, 0, 0, 0, 0, 0, 0])?;
    }
    file.seek(SeekFrom::Start(start + 2))
        .map_err(|e| e.to_string())?;
    let mut rest = file.take(end - start - 2);
    std::io::copy(&mut rest, &mut out).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A JPEG in its outer form only.
    fn jpeg(frame: u8, w: u16, h: u16, data: &[u8]) -> Vec<u8> {
        let mut j = vec![0xff, 0xd8, 0xff, frame, 0, 8, 8];
        j.extend(h.to_be_bytes());
        j.extend(w.to_be_bytes());
        j.extend([0, 0xff, 0xda, 0, 2]);
        j.extend(data);
        j.extend([0xff, 0xd9]);
        j
    }

    fn found(bytes: &[u8]) -> Result<Vec<u8>, String> {
        let dir = std::env::temp_dir().join(format!("drive-raw-{}", drive_archive::Id::random()));
        std::fs::create_dir_all(&dir).unwrap();
        let (from, to) = (dir.join("in"), dir.join("out"));
        std::fs::write(&from, bytes).unwrap();
        let r = picture(&from, &to, 1 << 30, &|| false);
        let r = r.map(|()| std::fs::read(to).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
        r
    }

    #[test]
    fn the_largest_picture_wins_and_sensor_data_is_none() {
        let small = jpeg(0xc0, 160, 120, b"small");
        let large = jpeg(0xc0, 1600, 1200, &[7, 0xff, 0x00, 0xff, 0xd3, 9]);
        let sensor = jpeg(0xc3, 6000, 4000, b"sensor");
        let cut = &jpeg(0xc0, 9000, 9000, b"cut")[..14];
        let raw = [b"header", &small[..], &large, &sensor, b"\xff\xd8\xff", cut].concat();
        assert_eq!(found(&raw).unwrap(), large);
        assert_eq!(found(&sensor).unwrap_err(), NO_PICTURE);
        assert_eq!(found(b"").unwrap_err(), NO_PICTURE);
    }

    #[test]
    fn the_orientation_of_the_camera_goes_along() {
        // A TIFF header with the one tag 0x0112 and the value 6.
        let tiff = b"II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let plain = jpeg(0xc0, 160, 120, b"x");
        for raw in [
            [&tiff[..], &plain].concat(),
            [b"....ftypcrx CMT1", &tiff[..], &plain].concat(),
        ] {
            let out = found(&raw).unwrap();
            assert_eq!(out.len(), plain.len() + 36);
            assert!(out.ends_with(&plain[2..]));
            assert_eq!(out[..12], *b"\xff\xd8\xff\xe1\x00\x22Exif\0\0");
            assert_eq!(out[30..32], [0, 6]);
            // What came out is a picture that tells its orientation itself.
            assert_eq!(found(&out).unwrap(), out);
        }
    }

    #[test]
    fn a_hostile_file_ends_the_search() {
        // Every place looks like the start of a picture that never ends.
        let start = [0xff, 0xd8, 0xff, 0xda, 0, 2];
        let raw = start.repeat(400_000);
        let begin = std::time::Instant::now();
        assert!(found(&raw).is_err());
        assert!(begin.elapsed().as_secs() < 30);
    }
}
