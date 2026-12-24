//! The first page of a PDF, drawn by pdftoppm of Poppler in the sandbox of
//! every decoder. It gets one page, a fixed size whatever the page claims,
//! and little memory and time; it runs no script of the document. What it
//! leaves is raw pixels, checked here before FFmpeg makes the previews.

use std::fs;
use std::io::Write;
use std::path::Path;

use drive_client::media::PREVIEW_PIXELS;

use crate::media::{has_tool, left, private_file, sandboxed, tool, Limits};

/// What a PDF without a preview is told as.
pub const NO_PAGE: &str = "the first page of this PDF cannot be drawn";
/// What every PDF is told as on a computer without Poppler.
pub const NO_TOOL: &str =
    "the browser can show this PDF; with poppler-utils installed, this computer makes previews";

/// The most that a page takes as raw pixels, with its header.
const MOST: u64 = (PREVIEW_PIXELS as u64).pow(2) * 3 + 64;

const PAGE: Limits = Limits {
    memory: 1 << 30,
    seconds: 20,
    cpu: 20,
    file: MOST,
    background: false,
};

pub fn available() -> bool {
    crate::hook!("DRIVE_NO_PDFTOPPM").is_none() && has_tool("pdftoppm")
}

/// Puts a picture of the first page in the place of the PDF `work/in`.
pub(crate) fn first_page(work: &Path, stop: &dyn Fn() -> bool) -> Result<(), String> {
    let edge = PREVIEW_PIXELS.to_string();
    let args = [
        "-q",
        "-f",
        "1",
        "-l",
        "1",
        "-singlefile",
        "-cropbox",
        "-scale-to",
        &edge,
        "/work/in",
        "/work/page",
    ]
    .map(String::from);
    let (from, page) = (work.join("in"), work.join("page.ppm"));
    let made =
        sandboxed(work, &tool("pdftoppm"), &args, PAGE, stop).and_then(|_| left(&page, MOST));
    let _ = fs::remove_file(&page);
    let pixels = match made {
        Ok(b) if is_page(&b) => b,
        _ if stop() => return Err("the work was stopped".into()),
        // Not the fault of the file.
        Err(e) if e.starts_with("cannot start") => return Err(e),
        _ => return Err(NO_PAGE.into()),
    };
    // A new file, not one that the decoder could have prepared.
    fs::remove_file(&from).map_err(|e| e.to_string())?;
    private_file(&from)?
        .write_all(&pixels)
        .map_err(|e| e.to_string())
}

/// Whether these are the raw pixels of one picture within the size of a
/// preview, exactly as many as the header says.
fn is_page(bytes: &[u8]) -> bool {
    let mut parts = bytes.splitn(4, |b| *b == b'\n');
    let mut line = || parts.next().and_then(|l| std::str::from_utf8(l).ok());
    let (Some("P6"), Some(size), Some("255")) = (line(), line(), line()) else {
        return false;
    };
    let Some((w, h)) = size.split_once(' ') else {
        return false;
    };
    let edge = |s: &str| {
        s.parse::<usize>()
            .ok()
            .filter(|n| (1..=PREVIEW_PIXELS as usize).contains(n))
    };
    match (edge(w), edge(h), parts.next()) {
        (Some(w), Some(h), Some(pixels)) => pixels.len() == w * h * 3,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    /// A PDF of these objects, the first of which is its catalog.
    fn pdf(objects: &[&str]) -> Vec<u8> {
        let mut out = String::from("%PDF-1.7\n");
        let mut at = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            at.push(out.len());
            out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let start = out.len();
        out += &format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
        for a in at {
            out += &format!("{a:010} 00000 n \n");
        }
        let n = objects.len() + 1;
        out += &format!("trailer\n<</Size {n}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF\n");
        out.into_bytes()
    }

    fn one_page(catalog: &str, media_box: &str, content: &str) -> Vec<u8> {
        pdf(&[
            &format!("<</Type/Catalog/Pages 2 0 R{catalog}>>"),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>",
            &format!(
                "<</Type/Page/Parent 2 0 R/MediaBox[{media_box}]/Contents 4 0 R\
                 /Resources<</Font<</F 5 0 R>>/XObject<</X 6 0 R>>>>>>"
            ),
            &format!("<</Length {}>>stream\n{content}\nendstream", content.len()),
            "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>",
            // It draws itself, twice.
            "<</Type/XObject/Subtype/Form/BBox[0 0 9 9]/Resources<</XObject<</X 6 0 R>>>>\
             /Length 11>>stream\n/X Do /X Do\nendstream",
        ])
    }

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// What becomes of a PDF: the size of the picture and its pixels.
    fn drawn(bytes: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
        let dir = std::env::temp_dir().join(format!("drive-pdf-{}", drive_archive::Id::random()));
        fs::create_dir_all(&dir).unwrap();
        let work = Scratch(dir);
        fs::write(work.0.join("in"), bytes).unwrap();
        let began = Instant::now();
        let r = first_page(&work.0, &|| false);
        assert!(began.elapsed() < Duration::from_secs(PAGE.seconds + 5));
        assert!(!work.0.join("page.ppm").exists());
        r?;
        let b = fs::read(work.0.join("in")).unwrap();
        assert!(is_page(&b));
        let mut parts = b.splitn(4, |b| *b == b'\n').skip(1);
        let size = String::from_utf8(parts.next().unwrap().to_vec()).unwrap();
        let (w, h) = size.split_once(' ').unwrap();
        let pixels = parts.nth(1).unwrap().to_vec();
        Ok((w.parse().unwrap(), h.parse().unwrap(), pixels))
    }

    fn ready() -> bool {
        let ready = available() && Path::new("/usr/bin/bwrap").exists();
        if !ready {
            eprintln!("skipped: bubblewrap or pdftoppm is missing");
        }
        ready
    }

    #[test]
    fn a_page_becomes_a_picture_of_a_fixed_size() {
        if !ready() {
            return;
        }
        let red = one_page("", "0 0 600 800", "1 0 0 rg 0 400 600 400 re f");
        let (w, h, px) = drawn(&red).unwrap();
        assert_eq!((w, h), (1200, 1600));
        assert_eq!(px[..3], [255, 0, 0]);
        assert_eq!(px[px.len() - 3..], [255, 255, 255]);
        // The fonts of the system stand in for one that is not inside.
        let text = one_page("", "0 0 600 800", "BT /F 90 Tf 50 400 Td (Hello) Tj ET");
        let (_, _, px) = drawn(&text).unwrap();
        assert!(px.iter().filter(|b| **b < 60).count() > 3000, "no letters");
        // A page that claims to be huge is drawn as small as any other.
        let (w, h, _) = drawn(&one_page("", "0 0 900000000 900000000", "")).unwrap();
        assert_eq!((w, h), (1600, 1600));
    }

    #[test]
    fn a_hostile_file_ends_without_a_preview_or_with_a_plain_page() {
        if !ready() {
            return;
        }
        let no = |b: &[u8]| assert_eq!(drawn(b).unwrap_err(), NO_PAGE);
        no(b"");
        no(b"not a PDF at all");
        let whole = one_page("", "0 0 600 800", "");
        no(&whole[..40]);
        // Its pages are the list of its pages.
        no(&pdf(&[
            "<</Type/Catalog/Pages 2 0 R>>",
            "<</Type/Pages/Kids[2 0 R 2 0 R]/Count 2000000000>>",
        ]));
        // A page as thin as a hair, one without a size and one that is not
        // a number end somehow, within the limits.
        for size in ["0 0 900000000 1", "0 0 0 0", "0 0 1e99 nan"] {
            let _ = drawn(&one_page("", size, ""));
        }
        // A script and a launch at opening are not run; the page is drawn.
        let script = one_page(
            "/OpenAction<</S/JavaScript/JS(while\\(true\\){})/Next<</S/Launch/F(/usr/bin/touch)>>>>",
            "0 0 600 800",
            "",
        );
        assert_eq!(drawn(&script).unwrap().0, 1200);
        // A form that draws itself without end.
        let _ = drawn(&one_page("", "0 0 600 800", "/X Do"));
        // More work than the time allows.
        let long = "0 0 600 800 re 1 1 599 799 re f* ".repeat(3_000_000);
        no(&one_page("", "0 0 600 800", &long));
    }

    #[test]
    fn only_whole_pixels_of_a_bounded_size_are_a_page() {
        let page = |head: &str, n: usize| [head.as_bytes(), &vec![b'\n'; n]].concat();
        assert!(is_page(&page("P6\n2 3\n255\n", 18)));
        for (head, n) in [
            ("P6\n2 3\n255\n", 17),
            ("P6\n2 3\n255\n", 19),
            ("P5\n2 3\n255\n", 18),
            ("P6\n0 3\n255\n", 0),
            ("P6\n1601 1\n255\n", 4803),
            ("P6\n2 3\n65535\n", 36),
            ("P6\n2\n255\n", 6),
            ("", 0),
        ] {
            assert!(!is_page(&page(head, n)), "{head:?} {n}");
        }
    }

    #[test]
    fn a_link_or_a_large_file_is_not_what_a_decoder_leaves() {
        let dir = std::env::temp_dir().join(format!("drive-left-{}", drive_archive::Id::random()));
        fs::create_dir_all(&dir).unwrap();
        let work = Scratch(dir);
        let (file, link) = (work.0.join("a"), work.0.join("b"));
        fs::write(&file, b"12345").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&file, &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&file, &link).unwrap();
        assert_eq!(left(&file, 5).unwrap(), b"12345");
        assert!(left(&file, 4).is_err());
        assert!(left(&link, 5).is_err());
        assert!(left(&work.0, 5).is_err());
    }
}
