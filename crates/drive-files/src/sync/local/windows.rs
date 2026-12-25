//! The local side of a synchronization on Windows. Every path is walked from
//! the opened folder, one plain name at a time and over no link, so that no
//! name and no link of anybody leads outside. A mounted disk is a link there
//! as well.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use drive_system::windows::at::{is_link, name_problem, Dir};
use drive_system::windows::file;

use super::{join, split, Local, Scan, Stat, BESIDE, MARKER, REMOVED};
use crate::sync::ignore::Ignore;

pub struct Root {
    dir: Dir,
    /// The number of a file never comes back on this disk. The time when a
    /// file was made says no more then, and programs can change it.
    unique: bool,
    pub path: PathBuf,
}

/// What an open entry is: a folder, a file or, as nothing, something else.
fn looked(f: &File, unique: bool) -> io::Result<(Option<bool>, Stat)> {
    use std::os::windows::fs::MetadataExt;
    let (i, m) = (file::of(f)?, f.metadata()?);
    let stat = Stat {
        ino: i.number,
        born_ns: match unique {
            true => 0,
            false => file::since_1970(m.creation_time() as i64),
        },
        size: if m.is_dir() { 0 } else { i.size },
        mtime_ns: i.modified_ns,
        ctime_ns: i.changed_ns,
    };
    let kind = match is_link(f)? {
        true => None,
        false => Some(m.is_dir()),
    };
    Ok((kind, stat))
}

impl Root {
    pub fn open(path: &Path) -> io::Result<Self> {
        let dir = Dir::open(path)?;
        let volume = dir.volume()?;
        Ok(Self {
            unique: ["NTFS", "ReFS"].iter().any(|k| volume.ends_with(k)),
            dir,
            path: path.into(),
        })
    }

    /// Why this system cannot hold a name that the vault can.
    pub fn name_problem(name: &str) -> Option<&'static str> {
        name_problem(name)
    }

    /// What makes this folder this one: its number and its volume.
    pub fn identity(&self) -> io::Result<(Stat, String)> {
        let (_, stat) = looked(self.dir.file(), self.unique)?;
        Ok((stat, self.dir.volume()?))
    }

    /// Runs a step in the folder at a place.
    fn within<T>(&self, rel: &str, f: impl FnOnce(&Dir) -> io::Result<T>) -> io::Result<T> {
        let mut now: Option<Dir> = None;
        for name in rel.split('/').filter(|_| !rel.is_empty()) {
            now = Some(now.as_ref().unwrap_or(&self.dir).dir(name)?);
        }
        f(now.as_ref().unwrap_or(&self.dir))
    }

    /// The entry at a place, or nothing. A link or a special file is an error.
    pub fn look(&self, rel: &str) -> io::Result<Option<Local>> {
        let (above, name) = split(rel);
        match self.within(above, |d| looked(&d.look(name)?, self.unique)) {
            Ok((Some(dir), stat)) => Ok(Some(Local { dir, stat })),
            Ok((None, _)) => Err(io::Error::other("it is a link or a special file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Everything below `top`, without following anything.
    pub fn scan(&self, top: &str, ignore: &Ignore) -> io::Result<Scan> {
        let mut out = Scan::default();
        let mut todo = vec![top.to_string()];
        while let Some(rel) = todo.pop() {
            let read = self.within(&rel, |d| {
                let mut all = Vec::new();
                for name in d.names()? {
                    let seen = match &name {
                        Ok(n) if name_problem(n).is_none() => match d.look(n) {
                            Ok(f) => Some(looked(&f, self.unique)),
                            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                            Err(e) => Some(Err(e)),
                        },
                        _ => None,
                    };
                    all.push((name, seen));
                }
                Ok(all)
            });
            let all = match read {
                Ok(r) => r,
                Err(e) if rel == top => return Err(e),
                // It went since its folder was read.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    out.items.remove(&rel);
                    continue;
                }
                Err(e) => {
                    out.blind = true;
                    out.items.remove(&rel);
                    out.covered.insert(rel.clone());
                    out.notes.push((rel, format!("it cannot be read: {e}")));
                    continue;
                }
            };
            for (name, seen) in all {
                let (name, seen) = match (name, seen) {
                    (Ok(name), Some(seen)) => (name, seen),
                    // Another system can put such a name on the disk.
                    (name, _) => {
                        let shown = name.as_ref().unwrap_or_else(|shown| shown);
                        let why = name.as_ref().map_or("its name is not valid text", |n| {
                            name_problem(n).unwrap_or("it cannot be opened")
                        });
                        let path = join(&rel, shown);
                        out.covered.insert(path.clone());
                        out.notes.push((path, why.into()));
                        continue;
                    }
                };
                let path = join(&rel, &name);
                let (dir, stat) = match seen {
                    Ok(s) => s,
                    // A program can keep an entry to itself: it is there.
                    Err(e) => {
                        if !ignore.covers(&path) {
                            out.blind = true;
                            out.covered.insert(path.clone());
                            out.notes.push((path, format!("it cannot be read: {e}")));
                        }
                        continue;
                    }
                };
                if ignore.covers(&path) {
                    out.ignored.insert(stat.identity());
                    continue;
                }
                let Some(dir) = dir else {
                    let why = "links and special files are not synchronized";
                    out.covered.insert(path.clone());
                    out.notes.push((path, why.into()));
                    continue;
                };
                if dir {
                    todo.push(path.clone());
                }
                out.items.insert(path, Local { dir, stat });
            }
        }
        Ok(out)
    }

    pub fn read(&self, rel: &str) -> io::Result<File> {
        let (above, name) = split(rel);
        self.within(above, |d| d.read(name))
    }

    /// Whether nobody has the file open for writing.
    pub fn unwritten(&self, rel: &str) -> io::Result<bool> {
        let (above, name) = split(rel);
        self.within(above, |d| d.unwritten(name))
    }

    /// Whether every program that has the file open lets go of its name.
    pub fn replaceable(&self, rel: &str) -> io::Result<bool> {
        let (above, name) = split(rel);
        self.within(above, |d| d.replaceable(name))
    }

    /// The digest of a file and what it was during the whole reading, or
    /// nothing when it changed meanwhile.
    pub fn digest(&self, rel: &str) -> io::Result<Option<([u8; 32], Stat)>> {
        let mut f = self.read(rel)?;
        let (_, before) = looked(&f, self.unique)?;
        let mut hash = blake3::Hasher::new();
        let mut buf = vec![0; 1 << 20];
        loop {
            match f.read(&mut buf)? {
                0 => break,
                n => hash.update(&buf[..n]),
            };
        }
        let (_, after) = looked(&f, self.unique)?;
        let now = self.look(rel)?.map(|l| l.stat);
        Ok((before == after && now == Some(after)).then(|| (*hash.finalize().as_bytes(), after)))
    }

    pub fn mkdir(&self, rel: &str) -> io::Result<()> {
        let (above, name) = split(rel);
        self.within(above, |d| d.mkdir(name))
    }

    /// Moves an entry. It never replaces another one.
    pub fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let ((a, x), (b, y)) = (split(from), split(to));
        self.within(a, |a| self.within(b, |b| a.rename(x, b, y)))
    }

    /// Puts the new version `new` in the place of a file, and the file in the
    /// place of the new version. Windows cannot exchange two files, but it
    /// can replace one in one step. The old file gets a second name before
    /// that, so that it is there at every moment and whatever happens.
    pub fn exchange(&self, new: &str, old: &str) -> io::Result<()> {
        let ((a, x), (b, y)) = (split(new), split(old));
        let kept = format!("{x}-old");
        self.within(a, |a| {
            self.within(b, |b| {
                match b.link(y, a, &kept) {
                    Ok(()) => {
                        if let Err(e) = a.replace(x, b, y) {
                            let _ = a.remove(&kept);
                            return Err(e);
                        }
                    }
                    // A disk without second names, such as FAT: a moment
                    // without a file.
                    Err(e) if drive_system::place::unknown_here(&e) => {
                        b.rename(y, a, &kept)?;
                        a.rename(x, b, y)?;
                    }
                    Err(e) => return Err(e),
                }
                a.rename(&kept, a, x)
            })
        })
    }

    /// A new file takes its access over from its folder.
    pub fn like(&self, _: &str, _: &str) -> io::Result<()> {
        Ok(())
    }

    /// A new file in the private folder beside, for a download. It stays as
    /// open to others as the files around, because it becomes one of them.
    pub fn part(&self, name: &str) -> io::Result<File> {
        self.folder(BESIDE)?;
        self.within(BESIDE, |d| d.write(name, true))
    }

    fn folder(&self, rel: &str) -> io::Result<()> {
        match self.mkdir(rel) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            r => r,
        }
    }

    /// Removes a file that this program made beside.
    pub fn drop_part(&self, name: &str) -> io::Result<()> {
        self.within(BESIDE, |d| d.remove(name))
    }

    pub fn parts(&self) -> Vec<String> {
        let names = self.within(BESIDE, |d| d.names()).unwrap_or_default();
        names.into_iter().flatten().collect()
    }

    pub fn marker(&self) -> Option<String> {
        let mut text = String::new();
        let f = self.dir.read(MARKER).ok()?;
        f.take(200).read_to_string(&mut text).ok()?;
        Some(text.lines().next()?.trim().to_string())
    }

    pub fn mark(&self, id: &str) -> io::Result<()> {
        let mut f = self.dir.write(MARKER, false)?;
        writeln!(f, "{id}")?;
        writeln!(
            f,
            "Drive keeps this folder and a folder of the vault the same. Without this file it stops."
        )?;
        f.sync_all()
    }

    /// Whether this disk tells `a` from `A`; asked with the marker.
    pub fn tells_case(&self) -> bool {
        self.dir.look(&MARKER.to_uppercase()).is_err()
    }

    /// Moves an entry to a folder here. The recycle bin of Windows takes
    /// only paths, which somebody could turn to another file at that moment.
    pub fn discard(&self, rel: &str, _: Option<&Path>) -> io::Result<()> {
        let (above, name) = split(rel);
        self.folder(REMOVED)?;
        let day = join(REMOVED, &drive_system::clock::local().day_text());
        self.folder(&day)?;
        self.within(above, |from| {
            self.within(&day, |to| {
                for i in 1..10_000 {
                    let new = match i {
                        1 => name.to_string(),
                        i => {
                            let end = (0..=name.len().min(230)).rev();
                            let end = end.into_iter().find(|i| name.is_char_boundary(*i));
                            let head = name[..end.unwrap_or(0)].trim_end_matches(['.', ' ']);
                            format!("{head} {i}")
                        }
                    };
                    match from.rename(name, to, &new) {
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                        r => return r,
                    }
                }
                Err(io::Error::other("no free name in the trash"))
            })
        })
    }
}
