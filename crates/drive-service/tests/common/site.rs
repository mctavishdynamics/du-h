//! A website for tests, on this computer.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How the website gives a file.
#[derive(Clone, Default)]
pub struct Page {
    pub data: Arc<Vec<u8>>,
    /// It answers a request for a part with the part.
    pub parts: bool,
    /// It sends the whole file for the part that starts at 0, as some do.
    pub first_whole: bool,
    /// It breaks a connection after so many bytes, so many times.
    pub breaks: (usize, usize),
    /// It waits so long after each 64 KiB.
    pub slow: Duration,
    /// It sends the visitor on.
    pub to: Option<String>,
}

type Pages = Arc<Mutex<HashMap<String, Page>>>;

pub struct Site {
    pub url: String,
    pages: Pages,
    /// The path and the start of each request.
    pub asked: Arc<Mutex<Vec<(String, u64)>>>,
}

impl Site {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let this = Self {
            url,
            pages: Pages::default(),
            asked: Arc::default(),
        };
        let (pages, asked) = (this.pages.clone(), this.asked.clone());
        std::thread::spawn(move || {
            for c in listener.incoming().flatten() {
                let (pages, asked) = (pages.clone(), asked.clone());
                std::thread::spawn(move || answer(c, &pages, &asked));
            }
        });
        this
    }

    /// Puts a page at a path and returns its link.
    pub fn put(&self, path: &str, page: Page) -> String {
        self.pages.lock().unwrap().insert(path.into(), page);
        format!("{}{path}", self.url)
    }

    pub fn file(&self, path: &str, data: &[u8]) -> String {
        let data = Arc::new(data.to_vec());
        self.put(
            path,
            Page {
                data,
                parts: true,
                ..Page::default()
            },
        )
    }
}

fn answer(c: TcpStream, pages: &Pages, asked: &Mutex<Vec<(String, u64)>>) -> Option<()> {
    let mut from = BufReader::new(c.try_clone().ok()?);
    let mut first = String::new();
    from.read_line(&mut first).ok()?;
    let path = first.split(' ').nth(1)?.to_string();
    let (mut at, mut last) = (None, None);
    loop {
        let mut l = String::new();
        from.read_line(&mut l).ok()?;
        let l = l.trim().to_ascii_lowercase();
        if l.is_empty() {
            break;
        }
        if let Some(r) = l.strip_prefix("range: bytes=") {
            let (a, b) = r.split_once('-')?;
            (at, last) = (a.parse::<usize>().ok(), b.parse::<usize>().ok());
        }
    }
    let mut c = c;
    let page = {
        let mut all = pages.lock().unwrap();
        let Some(p) = all.get_mut(&path) else {
            let _ =
                c.write_all(b"HTTP/1.1 404 -\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            return None;
        };
        let page = p.clone();
        p.breaks.1 = p.breaks.1.saturating_sub(1);
        page
    };
    asked.lock().unwrap().push((path, at.unwrap_or(0) as u64));
    if let Some(to) = &page.to {
        return write!(
            c,
            "HTTP/1.1 302 -\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .ok();
    }
    let all = page.data.len();
    let head = "Content-Type: application/octet-stream\r\nETag: \"one\"\r\nConnection: close";
    let part = match at.filter(|a| page.parts && *a < all && !(page.first_whole && *a == 0)) {
        Some(a) => {
            let end = last.map_or(all, |l| (l + 1).min(all));
            write!(
                c,
                "HTTP/1.1 206 -\r\nContent-Range: bytes {a}-{}/{all}\r\nContent-Length: {}\r\n{head}\r\n\r\n",
                end - 1,
                end - a
            )
            .ok()?;
            a..end
        }
        None => {
            write!(
                c,
                "HTTP/1.1 200 -\r\nContent-Length: {all}\r\n{head}\r\n\r\n"
            )
            .ok()?;
            0..all
        }
    };
    let mut sent = 0;
    for piece in page.data[part].chunks(64 << 10) {
        if page.breaks.1 > 0 && sent >= page.breaks.0 {
            return None;
        }
        c.write_all(piece).ok()?;
        sent += piece.len();
        std::thread::sleep(page.slow);
    }
    Some(())
}
