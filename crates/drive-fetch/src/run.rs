//! Looks at a link, and carries out one order: it reads from the website,
//! encrypts for the public keys of the order, and gives the service encrypted
//! segments only. Everything is in memory and goes with the order.

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use drive_archive::crypto::Recipient;
use drive_archive::{Digest, Id};
use drive_client::{seal_segment_for, SealedSegment, SourceHasher};
use drive_protocol::fetch::{self, Facts, Found, Listing, SegmentFacts, SEGMENT_BYTES};

use crate::stored::Stored;
use crate::unzip::{self, Raw};
use crate::web::{tell, told, Answer, Far, Reason, Web};
use crate::Job;

/// What it holds of a file whose length or list it cannot learn otherwise.
const HELD: u64 = 64 << 20;
/// A look ends within this time, or without the list of a ZIP file.
const PATIENCE: Duration = Duration::from_secs(60);
const LONGEST: Duration = Duration::from_secs(24 * 3600);
/// So many bytes of a ZIP file are read over rather than asked for anew.
const GAP: u64 = 1 << 20;
/// Segments of one file that are on their way to the service at once.
const SENDERS: usize = 2;

/// Reads a whole answer when it is small enough.
fn hold(a: Answer, until: Instant) -> Result<Vec<u8>, Reason> {
    let (mut out, size) = (Vec::new(), a.size);
    let mut from = a.reader.take(HELD + 1);
    let mut some = vec![0; 256 << 10];
    loop {
        match from.read(&mut some) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&some[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Err("broken"),
        }
        if out.len() as u64 > HELD || Instant::now() > until {
            return Err("sizeUnknown");
        }
    }
    match size {
        Some(n) if n != out.len() as u64 => Err("tooShort"),
        _ => Ok(out),
    }
}

fn is_zip(a: &Answer) -> bool {
    let ends = a.name.to_ascii_lowercase();
    // Documents and programs are ZIP files too, and nobody wants them open.
    ends.ends_with(".zip")
        || !ends.contains('.')
            && matches!(
                &*a.content_type,
                "application/zip" | "application/x-zip-compressed"
            )
}

type Listed = (Listing, Vec<Raw>);

fn list_far(web: &Web, link: &str, size: u64, mark: &Option<String>) -> Result<Listed, Reason> {
    unzip::list(size, &mut |at, n| {
        let a = web.get(link, at)?;
        if a.part != Some(at) || a.size != Some(size) || a.mark != *mark {
            return Err("changed");
        }
        let mut out = vec![0; n];
        a.reader
            .take(n as u64)
            .read_exact(&mut out)
            .map_err(|_| "broken")?;
        Ok(out)
    })
}

fn list_held(all: &[u8]) -> Result<Listed, Reason> {
    unzip::list(all.len() as u64, &mut |at, n| {
        let at = at as usize;
        all.get(at..at + n)
            .map(<[u8]>::to_vec)
            .ok_or("archiveDamaged")
    })
}

/// What a ZIP file of the vault holds.
pub fn look_stored(of: Result<Stored, Reason>) -> Found {
    let mut found = Found::default();
    let list = of.and_then(|s| {
        found.size = s.size();
        unzip::list(s.size(), &mut |at, n| s.read(at, n as u64))
    });
    match list {
        Ok((l, _)) => found.take_list(l),
        Err("storedUnread") => found.problem = Some("storedUnread".into()),
        Err(why) => found.closed = Some(why.into()),
    }
    found
}

/// What is at a link. A problem is an answer too, which only the client reads.
pub fn look(web: &Web, link: &str) -> Found {
    let found = (|| {
        let a = web.get(link, 0)?;
        let until = Instant::now() + PATIENCE;
        let mut found = Found {
            url: link.trim().into(),
            name: a.name.clone(),
            size: a.size.unwrap_or(0),
            content_type: a.content_type.clone(),
            mark: a.mark.clone(),
            page: matches!(&*a.content_type, "text/html" | "application/xhtml+xml"),
            ..Found::default()
        };
        let zip = is_zip(&a);
        let parts = zip && web.sends_parts(link, &a);
        let list = match (a.size, parts) {
            (Some(size), true) => {
                drop(a.reader);
                Some(list_far(web, link, size, &found.mark))
            }
            (Some(size), _) if zip && size > HELD => Some(Err("noParts")),
            (Some(_), _) if zip => Some(match hold(a, until) {
                Ok(all) => list_held(&all),
                // It took too long, which says nothing about its size.
                Err(_) => Err("noParts"),
            }),
            (Some(_), _) => None,
            (None, _) => {
                let all = hold(a, until)?;
                found.size = all.len() as u64;
                zip.then(|| list_held(&all))
            }
        };
        match list {
            None => {}
            Some(Ok((l, _))) => found.take_list(l),
            Some(Err(why)) => found.closed = Some(why.into()),
        }
        Ok(found)
    })();
    found.unwrap_or_else(|why: Reason| Found {
        problem: Some(why.into()),
        url: link.into(),
        ..Found::default()
    })
}

/// Where the bytes of an order come from.
enum Place<'a> {
    Far(Box<Far<'a>>),
    Held { all: Vec<u8>, at: usize },
    Stored(Box<Stored<'a>>),
}

impl Place<'_> {
    /// Moves on to a place, or back to one.
    fn go(&mut self, to: u64) -> Result<(), Reason> {
        match self {
            Self::Held { at, .. } => *at = to as usize,
            Self::Stored(s) => s.at = to,
            Self::Far(f) => {
                if f.now.is_some() && to >= f.at && to - f.at <= GAP {
                    let gap = to - f.at;
                    let n = io::copy(&mut Read::take(&mut **f, gap), &mut io::sink());
                    return match n {
                        Ok(n) if n == gap => Ok(()),
                        Ok(_) => Err("tooShort"),
                        Err(e) => Err(told(&e, "broken")),
                    };
                }
                f.now = None;
                f.at = to;
            }
        }
        Ok(())
    }
}

impl Read for Place<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Far(f) => f.read(out),
            Self::Stored(s) => s.read_some(out),
            Self::Held { all, at } => {
                let rest = all.get(*at..).unwrap_or(&[]);
                let n = rest.len().min(out.len());
                out[..n].copy_from_slice(&rest[..n]);
                *at += n;
                Ok(n)
            }
        }
    }
}

/// Counts what came, and ends when the order does.
struct Watched<'a> {
    from: &'a mut dyn Read,
    job: &'a Job,
    failed: &'a AtomicBool,
}

impl Read for Watched<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.job.stop.load(Ordering::Relaxed) || self.failed.load(Ordering::Relaxed) {
            return Err(tell("stopped"));
        }
        if self.job.began.elapsed() > LONGEST {
            return Err(tell("tooLong"));
        }
        let n = self.from.read(out)?;
        self.job.bytes.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// Encrypts one file into its session and tells its facts.
fn store(
    job: &Job,
    n: usize,
    window: u64,
    from: &mut dyn Read,
    mtime_ns: i64,
) -> Result<(), Reason> {
    let file = &job.order.files[n];
    let to = Recipient::parse(&file.recipient).map_err(|_| "stopped")?;
    let mut hasher = SourceHasher::new(window);
    let mut segments = Vec::new();
    let failed = AtomicBool::new(false);
    let trouble: Mutex<Option<Reason>> = Mutex::default();
    let read = {
        let mut from = Watched {
            from,
            job,
            failed: &failed,
        };
        let (give, take) = sync_channel::<(u64, SealedSegment)>(1);
        let take = Mutex::new(take);
        std::thread::scope(|s| {
            let give = give;
            let one = file.size <= SEGMENT_BYTES as u64;
            for _ in 0..if one { 1 } else { SENDERS } {
                s.spawn(|| loop {
                    let next = take.lock().expect("segments").recv();
                    let Ok((index, segment)) = next else { return };
                    // After a failure it only empties the line.
                    if failed.load(Ordering::Relaxed) {
                        continue;
                    }
                    if let Err(why) = send(job, n, index, &segment) {
                        failed.store(true, Ordering::Relaxed);
                        trouble.lock().expect("trouble").get_or_insert(why);
                    }
                });
            }
            let mut room =
                vec![0; SEGMENT_BYTES.min(usize::try_from(file.size).unwrap_or(usize::MAX))];
            let mut left = file.size;
            while left > 0 {
                let part =
                    &mut room[..SEGMENT_BYTES.min(usize::try_from(left).unwrap_or(usize::MAX))];
                from.read_exact(part).map_err(|e| told(&e, "tooShort"))?;
                hasher.update(part);
                left -= part.len() as u64;
                let sealed = seal_segment_for(&to, part);
                segments.push(SegmentFacts::new(&sealed.reference, &sealed.secret));
                give.send((segments.len() as u64 - 1, sealed))
                    .map_err(|_| "stopped")?;
            }
            // Nothing follows, and a file of a ZIP file has its checksum.
            match from.read(&mut [0]) {
                Ok(0) => Ok(()),
                Ok(_) => Err("changed"),
                Err(e) => Err(told(&e, "broken")),
            }
        })
    };
    if let Some(why) = trouble.into_inner().expect("trouble") {
        return Err(why);
    }
    read?;
    let hashes = hasher.finish();
    let facts = Facts {
        segments,
        size: hashes.size,
        digest: hashes.file_digest.hex(),
        windows: hashes.window_hashes,
        mtime_ns,
    };
    let sealed = fetch::seal(&facts, &to);
    job.tell("POST", &format!("/{n}/facts"), &sealed)
}

fn send(job: &Job, n: usize, index: u64, s: &SealedSegment) -> Result<(), Reason> {
    let r = &s.reference;
    let path = format!(
        "/{n}/segments/{index}?attempt={}&object={}&length={}&digest={}",
        Id::random(),
        r.object_id,
        r.ciphertext_length,
        Digest::of(&s.object).hex(),
    );
    job.tell("PUT", &path, &s.object)
}

/// Carries out an order.
pub fn carry(web: &Web, job: &Job) -> Result<(), Reason> {
    let o = &job.order;
    if o.segment_bytes != SEGMENT_BYTES as u64 || !o.window_bytes.is_power_of_two() {
        return Err("stopped");
    }
    if let Some(from) = &o.stored {
        let s = Stored::open(from, |path, most| job.read(path, most))?;
        if s.size() != o.size || o.unzip.is_none() {
            return Err("changed");
        }
        return unpack(web, job, &mut Place::Stored(Box::new(s)));
    }
    let a = web.get(&o.url, 0)?;
    let parts = web.sends_parts(&o.url, &a);
    let mtime_ns = a.mtime_ns;
    let same = a.mark == o.mark && a.size.is_none_or(|n| n == o.size);
    if !same {
        return Err("changed");
    }
    // Without a length, or parts of a ZIP file, it is a small one.
    let far = a.size.is_some() && (o.unzip.is_none() || parts);
    let mut place = if far {
        Place::Far(Box::new(Far {
            web,
            link: &o.url,
            size: o.size,
            mark: o.mark.clone(),
            parts,
            stop: &job.stop,
            at: 0,
            now: Some(a.reader),
        }))
    } else {
        let all = hold(a, job.began + LONGEST)?;
        if all.len() as u64 != o.size {
            return Err("changed");
        }
        Place::Held { all, at: 0 }
    };
    if o.unzip.is_some() {
        return unpack(web, job, &mut place);
    }
    let [_] = &o.files[..] else {
        return Err("stopped");
    };
    store(job, 0, o.window_bytes, &mut place, mtime_ns)
}

/// Stores the files of a ZIP file.
fn unpack(web: &Web, job: &Job, place: &mut Place) -> Result<(), Reason> {
    let o = &job.order;
    let (list, raws) = match &*place {
        Place::Held { all, .. } => list_held(all)?,
        Place::Stored(s) => unzip::list(o.size, &mut |at, n| s.read(at, n as u64))?,
        Place::Far(_) => list_far(web, &o.url, o.size, &o.mark)?,
    };
    // The person agreed to this list.
    let mut files = Vec::new();
    for (n, f) in o.files.iter().enumerate() {
        let e = list
            .entries
            .iter()
            .find(|e| e.index == f.index && !e.folder);
        let e = e.filter(|e| e.size == f.size).ok_or("changed")?;
        files.push((n, e.mtime_ns, &raws[e.index as usize]));
    }
    if Some(list.count) != o.unzip {
        return Err("changed");
    }
    files.sort_by_key(|(_, _, raw)| raw.at);
    for (n, mtime_ns, raw) in files {
        place.go(raw.at)?;
        let mut file = unzip::contents(raw, place).map_err(|e| told(&e, "broken"))?;
        store(job, n, o.window_bytes, &mut file, mtime_ns)?;
    }
    Ok(())
}
