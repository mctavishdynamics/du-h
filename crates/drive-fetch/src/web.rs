//! Reads files from the public web, and from nowhere else. Every address that
//! a name resolves to is checked, and the connection goes to the checked
//! address, so that a name cannot change its mind in between. Each redirect
//! is a new request with the same checks.

use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use drive_archive::names;
use url::Url;

/// One of `drive_protocol::fetch::REASONS`.
pub type Reason = &'static str;

const REDIRECTS: usize = 5;
const STILL: Duration = Duration::from_secs(60);
/// How often it goes on after a break without any progress.
const ATTEMPTS: u32 = 8;

/// Whether everybody on the internet reaches the same thing at this address.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public4(ip),
        IpAddr::V6(ip) => public6(ip),
    }
}

fn public4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !matches!(
        (a, b, c),
        (0 | 10 | 127, ..)
            | (100, 64..=127, _)
            | (169, 254, _)
            | (172, 16..=31, _)
            | (192, 0, 0 | 2)
            | (192, 88, 99)
            | (192, 168, _)
            | (198, 18 | 19, _)
            | (198, 51, 100)
            | (203, 0, 113)
            | (224..=255, ..)
    )
}

fn public6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return public4(v4);
    }
    let s = ip.segments();
    // Only the range that is given out, without the parts of it that carry
    // an IPv4 address, are examples, or are for protocols.
    s[0] & 0xe000 == 0x2000
        && !(s[0] == 0x2001 && s[1] < 0x200)
        && !(s[0] == 0x2001 && s[1] == 0xdb8)
        && s[0] != 0x2002
        && !(s[0] == 0x3fff && s[1] < 0x1000)
}

/// Tests serve their files on this computer. A release holds no such way.
fn local() -> bool {
    #[cfg(debug_assertions)]
    return std::env::var_os("DRIVE_TEST_FETCH_LOCAL").is_some();
    #[cfg(not(debug_assertions))]
    return false;
}

fn checked(netloc: &str) -> io::Result<Vec<SocketAddr>> {
    let mut all: Vec<SocketAddr> = netloc.to_socket_addrs()?.collect();
    let any = !all.is_empty();
    all.retain(|a| is_public(a.ip()) || local());
    if any && all.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "no public address",
        ));
    }
    Ok(all)
}

/// Checks everything of a link but where its name leads.
fn parse(link: &str) -> Result<Url, Reason> {
    let url = Url::parse(link.trim()).map_err(|_| "badLink")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none_or(str::is_empty)
    {
        return Err("badLink");
    }
    if !matches!(url.port_or_known_default(), Some(80 | 443)) && !local() {
        return Err("privateAddress");
    }
    Ok(url)
}

pub struct Web {
    agent: ureq::Agent,
}

/// What a website answered.
pub struct Answer {
    pub reader: Box<dyn Read + Send + Sync>,
    /// The length of the whole file.
    pub size: Option<u64>,
    /// Where this answer starts, when the website sends parts.
    pub part: Option<u64>,
    pub mark: Option<String>,
    pub content_type: String,
    pub name: String,
    pub mtime_ns: i64,
}

impl Default for Web {
    fn default() -> Self {
        Self::new()
    }
}

impl Web {
    pub fn new() -> Self {
        Self {
            agent: ureq::AgentBuilder::new()
                .resolver(checked)
                .redirects(0)
                .try_proxy_from_env(false)
                .max_idle_connections(0)
                .timeout_connect(Duration::from_secs(15))
                .timeout_read(STILL)
                .timeout_write(STILL)
                .user_agent("Mozilla/5.0 (compatible; drive-fetch/1)")
                .build(),
        }
    }

    /// Asks for a file from a place on. An answer may still be the whole file.
    pub fn get(&self, link: &str, from: u64) -> Result<Answer, Reason> {
        let mut url = parse(link)?;
        let mut range = true;
        let mut hops = 0;
        loop {
            let mut ask = self
                .agent
                .request_url("GET", &url)
                .set("accept", "*/*")
                .set("accept-encoding", "identity");
            if range {
                ask = ask.set("range", &format!("bytes={from}-"));
            }
            let answer = match ask.call() {
                Ok(a) | Err(ureq::Error::Status(_, a)) => a,
                Err(ureq::Error::Transport(t)) => {
                    let io = std::error::Error::source(&t)
                        .and_then(|s| s.downcast_ref::<io::Error>())
                        .map(io::Error::kind);
                    return Err(match io {
                        Some(io::ErrorKind::PermissionDenied) => "privateAddress",
                        _ => "notReached",
                    });
                }
            };
            match answer.status() {
                301 | 302 | 303 | 307 | 308 => {
                    hops += 1;
                    if hops > REDIRECTS {
                        return Err("tooManyRedirects");
                    }
                    let to = answer.header("location").ok_or("linkFailed")?;
                    let to = url.join(to).map_err(|_| "linkFailed")?;
                    if url.scheme() == "https" && to.scheme() != "https" {
                        return Err("linkFailed");
                    }
                    url = parse(to.as_str())?;
                }
                200 | 206 => return understand(&url, answer),
                // An empty file has no part that starts at 0.
                416 if range && from == 0 => range = false,
                404 | 410 => return Err("linkGone"),
                401 | 403 | 407 | 451 => return Err("linkRefused"),
                _ => return Err("linkFailed"),
            }
        }
    }
}

impl Web {
    /// Whether the website sends parts of this file. Some send the whole file
    /// for the part that starts at 0, and only another place tells.
    pub fn sends_parts(&self, link: &str, a: &Answer) -> bool {
        let Some(last) = a.size.and_then(|n| n.checked_sub(1)) else {
            return false;
        };
        a.part.is_some()
            || self
                .get(link, last)
                .is_ok_and(|b| b.part == Some(last) && b.size == a.size && b.mark == a.mark)
    }
}

fn understand(url: &Url, a: ureq::Response) -> Result<Answer, Reason> {
    let number = |t: &str| t.trim().parse::<u64>().ok();
    let (part, size) = match a.status() {
        206 => {
            // bytes 0-99/1234
            let range = a.header("content-range").unwrap_or("");
            let range = range.trim().strip_prefix("bytes").ok_or("linkFailed")?;
            let (at, size) = range.trim().split_once('/').ok_or("linkFailed")?;
            let first = at.split('-').next().and_then(number).ok_or("linkFailed")?;
            (Some(first), number(size))
        }
        _ => (None, a.header("content-length").and_then(number)),
    };
    let mark = a.header("etag").or_else(|| a.header("last-modified"));
    Ok(Answer {
        size,
        part: part.filter(|_| size.is_some()),
        mark: mark.filter(|m| m.len() < 1000).map(Into::into),
        content_type: {
            let t = a.header("content-type").unwrap_or("");
            let t = t.split(';').next().unwrap_or("").trim();
            t.chars().take(100).collect::<String>().to_ascii_lowercase()
        },
        name: name_of(url, a.header("content-disposition").unwrap_or("")),
        mtime_ns: a.header("last-modified").and_then(date).unwrap_or(0),
        reader: a.into_reader(),
    })
}

fn unescape(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: Option<&u8>| c.and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(b.get(i + 1)), hex(b.get(i + 2))) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The name that the website gives, or else the end of the address.
fn name_of(url: &Url, disposition: &str) -> String {
    let mut plain = None;
    let mut wide = None;
    for part in disposition.split(';') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        match key.trim().to_ascii_lowercase().as_str() {
            "filename" => plain = Some(value.to_string()),
            "filename*" => wide = value.splitn(3, '\'').nth(2).map(unescape),
            _ => {}
        }
    }
    let end = || {
        let mut parts = url.path_segments().into_iter().flatten().rev();
        parts.find(|p| !p.is_empty()).map(unescape)
    };
    let named = wide.or(plain).filter(|n| !n.trim().is_empty());
    clean(&named.or_else(end).unwrap_or_default())
}

/// A name that a vault takes.
fn clean(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let name: String = last.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim();
    let (stem, end) = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 20 => name.split_at(i),
        _ => (name, ""),
    };
    let mut room = 255 - end.len();
    room = room.min(stem.len());
    while !stem.is_char_boundary(room) {
        room -= 1;
    }
    let name = format!("{}{end}", &stem[..room]);
    match names::check(name.as_bytes()) {
        Ok(_) => name,
        Err(_) => "download".into(),
    }
}

/// Days since 1970 of a day in the Gregorian calendar.
pub fn days(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let of_era = y - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// `Sun, 06 Nov 1994 08:49:37 GMT`, in nanoseconds since 1970.
fn date(text: &str) -> Option<i64> {
    let mut w = text.split_whitespace().skip(1);
    let day: i64 = w.next()?.parse().ok()?;
    let month = w.next()?;
    let month = "JanFebMarAprMayJunJulAugSepOctNovDec".find(month)? as i64 / 3 + 1;
    let year: i64 = w.next()?.parse().ok()?;
    let mut t = w.next()?.split(':').map(|n| n.parse::<i64>().ok());
    let (h, m, s) = (t.next()??, t.next()??, t.next()??);
    if !(1970..2262).contains(&year) || !(1..=31).contains(&day) {
        return None;
    }
    ((days(year, month, day) * 24 + h) * 3600 + m * 60 + s).checked_mul(1_000_000_000)
}

/// Carries a reason through a reader.
#[derive(Debug)]
pub struct Told(pub Reason);

impl std::fmt::Display for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Told {}

pub fn tell(reason: Reason) -> io::Error {
    io::Error::other(Told(reason))
}

/// The reason in an error, or `other` when it is of another kind.
pub fn told(e: &io::Error, other: Reason) -> Reason {
    let inner = e.get_ref().and_then(|e| e.downcast_ref::<Told>());
    inner.map_or(other, |t| t.0)
}

/// A file on the web, read from any place on. After a break it goes on where
/// it was, when the website sends parts and the file is the same.
pub struct Far<'a> {
    pub web: &'a Web,
    pub link: &'a str,
    pub size: u64,
    pub mark: Option<String>,
    pub parts: bool,
    pub stop: &'a AtomicBool,
    pub at: u64,
    pub now: Option<Box<dyn Read + Send + Sync>>,
}

impl Far<'_> {
    fn reopen(&mut self) -> Result<(), Reason> {
        let a = self.web.get(self.link, self.at)?;
        if a.part != Some(self.at) {
            return Err("broken");
        }
        if a.size != Some(self.size) || a.mark != self.mark {
            return Err("changed");
        }
        self.now = Some(a.reader);
        Ok(())
    }

    fn wait(&self, tries: u32) -> Result<(), Reason> {
        let quick = local();
        let steps = if quick { 1 } else { 10 << tries.min(6) };
        for _ in 0..steps {
            if self.stop.load(Ordering::Relaxed) {
                return Err("stopped");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }
}

impl Read for Far<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let left = self.size - self.at;
        if left == 0 || out.is_empty() {
            return Ok(0);
        }
        let most = out.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let mut tries = 0;
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Err(tell("stopped"));
            }
            let trouble = match &mut self.now {
                Some(r) => match r.read(&mut out[..most]) {
                    Ok(n) if n > 0 => {
                        self.at += n as u64;
                        return Ok(n);
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Ok(_) => "tooShort",
                    Err(_) => "broken",
                },
                None => match self.reopen() {
                    Ok(()) => continue,
                    Err(r @ ("notReached" | "linkFailed")) => r,
                    Err(r) => return Err(tell(r)),
                },
            };
            self.now = None;
            // Without a mark nobody knows whether the rest is of the same file.
            if !self.parts || self.mark.is_none() || tries >= ATTEMPTS {
                return Err(tell(trouble));
            }
            self.wait(tries).map_err(tell)?;
            tries += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses_are_public() {
        for no in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "203.0.113.9",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::7f00:1",
            "64:ff9b::7f00:1",
            "fc00::1",
            "fd00::1",
            "fe80::1",
            "ff02::1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:1::1",
            "100::1",
            "3fff::1",
        ] {
            assert!(!is_public(no.parse().unwrap()), "{no}");
        }
        for yes in [
            "1.1.1.1",
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "2606:4700::1111",
            "2a00:1450::1",
        ] {
            assert!(is_public(yes.parse().unwrap()), "{yes}");
        }
    }

    #[test]
    fn a_link_that_is_none_or_leads_inside_is_refused() {
        for (link, why) in [
            ("ftp://example.org/a", "badLink"),
            ("file:///etc/passwd", "badLink"),
            ("example.org/a", "badLink"),
            ("https://user:secret@example.org/a", "badLink"),
            ("https://example.org:22/a", "privateAddress"),
            ("http://127.0.0.1/a", "privateAddress"),
            ("http://2130706433/a", "privateAddress"),
            ("http://0x7f.1/a", "privateAddress"),
            ("http://[::1]/a", "privateAddress"),
            ("http://[::ffff:10.0.0.1]/a", "privateAddress"),
            ("http://localhost/a", "privateAddress"),
        ] {
            assert_eq!(Web::new().get(link, 0).err(), Some(why), "{link}");
        }
    }

    #[test]
    fn a_name_fits_a_vault() {
        let of = |u: &str, d: &str| name_of(&Url::parse(u).unwrap(), d);
        let u = "https://example.org/files/My%20film.mkv?x=1";
        assert_eq!(of(u, ""), "My film.mkv");
        assert_eq!(of(u, "attachment; filename=\"a.zip\""), "a.zip");
        assert_eq!(
            of(u, "attachment; filename=x; filename*=UTF-8''%C3%A9.zip"),
            "é.zip"
        );
        assert_eq!(of(u, "attachment; filename=\"../../etc/passwd\""), "passwd");
        assert_eq!(of("https://example.org/", ""), "download");
        assert_eq!(of("https://example.org/%2e%2e", ""), "download");
        let long = of(
            &format!("https://example.org/{}.tar.gz", "é".repeat(200)),
            "",
        );
        assert!(long.len() <= 255 && long.ends_with(".gz"), "{long}");
    }

    #[test]
    fn a_date_of_a_website() {
        assert_eq!(
            date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777_000_000_000)
        );
        assert_eq!(date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(date("yesterday"), None);
    }
}
