//! A real mount over a vault in memory. Programs are the standard library
//! of this test. Without FUSE on the machine the tests say so and pass.

#![cfg(target_os = "linux")]

mod memory;

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_files::mount::Desk;
use drive_files::{helper, Carried};
use memory::*;

struct Mounted {
    vault: Arc<Memory>,
    desk: Arc<Desk>,
    temp: tempfile::TempDir,
}

impl Mounted {
    fn on(vault: Arc<Memory>) -> Option<Self> {
        // Short enough to wait for, long enough for a rename after a close.
        std::env::set_var("DRIVE_TEST_MOUNT_REST_MS", "300");
        if !Path::new("/dev/fuse").exists()
            || std::process::Command::new("fusermount3").output().is_err()
        {
            eprintln!("skipped: this machine has no FUSE");
            return None;
        }
        let temp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        fs::create_dir(temp.path().join("vault")).unwrap();
        let desk = Desk::open(vault.clone(), &temp.path().join("state")).unwrap();
        let m = Self { vault, desk, temp };
        m.mount();
        Some(m)
    }

    fn new() -> Option<Self> {
        Self::on(Memory::new(devices(1).1.remove(0)))
    }

    fn mount(&self) {
        let none = Path::new("/nonexistent");
        self.desk.mount(&self.dir(), none, none, false).unwrap();
    }

    fn dir(&self) -> PathBuf {
        self.temp.path().join("vault")
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir().join(name)
    }

    /// Lets the desk work until nothing is staged any more.
    fn settle(&self) {
        let until = Instant::now() + Duration::from_secs(20);
        while self.desk.tick() {
            assert!(Instant::now() < until, "a staging file stays");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Everything that is on the disk beside the mount.
    fn state_bytes(&self) -> Vec<u8> {
        fn walk(dir: &Path, out: &mut Vec<u8>) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                match e.path().is_dir() {
                    true => walk(&e.path(), out),
                    false => out.extend(fs::read(e.path()).unwrap()),
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.temp.path().join("state"), &mut out);
        out
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        let _ = self.desk.close();
    }
}

fn code(r: std::io::Result<impl Sized>) -> i32 {
    r.err().expect("it worked").raw_os_error().unwrap_or(0)
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    let word = |i: usize| (i as u32).wrapping_mul(2654435761).rotate_left(seed.into());
    (0..len).map(|i| (word(i / 3) >> 8) as u8).collect()
}

macro_rules! mounted {
    ($e:expr) => {
        match $e {
            Some(m) => m,
            None => return,
        }
    };
}

/// The kernel gives the number of a mount that ended to the next one, and the
/// end of the first must not reach that.
#[test]
fn the_end_of_a_mount_leaves_every_other_one_alone() {
    let first = mounted!(Mounted::new());
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                let m = Mounted::new().unwrap();
                for i in 0..40 {
                    let name = m.at(&format!("{i}"));
                    fs::create_dir(&name).expect("this mount still works");
                    m.desk.unmount().unwrap();
                    m.mount();
                }
            });
        }
    });
    fs::create_dir(first.at("still there")).unwrap();
}

#[test]
fn programs_read_and_write_the_vault() {
    let m = mounted!(Mounted::new());
    fs::create_dir_all(m.at("a/b")).unwrap();
    let data = pattern(1_500_000, 1);
    fs::write(m.at("a/b/big.bin"), &data).unwrap();
    // It is there at once, and in the vault a moment later.
    assert_eq!(fs::read(m.at("a/b/big.bin")).unwrap(), data);
    m.settle();
    assert_eq!(m.vault.read("/a/b/big.bin").unwrap(), data);
    assert_eq!(fs::read(m.at("a/b/big.bin")).unwrap(), data);
    let mut f = File::open(m.at("a/b/big.bin")).unwrap();
    f.seek(SeekFrom::Start(777_777)).unwrap();
    let mut part = vec![0; 200_000];
    f.read_exact(&mut part).unwrap();
    assert_eq!(part, data[777_777..977_777]);

    // A change in the middle keeps the rest, as a new version.
    let f = OpenOptions::new()
        .write(true)
        .open(m.at("a/b/big.bin"))
        .unwrap();
    f.write_all_at(b"changed", 600_000).unwrap();
    drop(f);
    let mut f = OpenOptions::new()
        .append(true)
        .open(m.at("a/b/big.bin"))
        .unwrap();
    f.write_all(b"the end").unwrap();
    drop(f);
    let mut want = data.clone();
    want[600_000..600_007].copy_from_slice(b"changed");
    want.extend(b"the end");
    m.settle();
    let (now, versions) = m.vault.files().remove("/a/b/big.bin").unwrap();
    assert!(now == want && versions == 2, "{versions} versions");
    OpenOptions::new()
        .write(true)
        .open(m.at("a/b/big.bin"))
        .unwrap()
        .set_len(10)
        .unwrap();
    m.settle();
    assert_eq!(m.vault.read("/a/b/big.bin").unwrap(), data[..10]);

    fs::write(m.at("empty"), b"").unwrap();
    m.settle();
    assert_eq!(m.vault.read("/empty").unwrap(), b"");
    fs::rename(m.at("a/b"), m.at("c")).unwrap();
    assert!(m.vault.read("/c/big.bin").is_some());
    assert_eq!(code(fs::remove_dir(m.at("c"))), libc::ENOTEMPTY);
    fs::remove_file(m.at("c/big.bin")).unwrap();
    fs::remove_dir(m.at("c")).unwrap();
    let mut names: Vec<_> = fs::read_dir(m.dir())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["a", "empty"]);
    // A deletion is in the trash and not gone.
    let s = m.vault.session.lock().unwrap();
    assert!(s
        .catalog
        .nodes
        .values()
        .any(|n| n.name == b"big.bin" && n.versions.len() == 3 && !n.purged));
}

#[test]
fn a_file_saved_over_another_becomes_its_next_version() {
    let m = mounted!(Mounted::new());
    fs::write(m.at("letter.txt"), "one").unwrap();
    m.settle();
    for text in ["two", "three"] {
        fs::write(m.at(".letter.tmp"), text).unwrap();
        fs::rename(m.at(".letter.tmp"), m.at("letter.txt")).unwrap();
        assert_eq!(fs::read_to_string(m.at("letter.txt")).unwrap(), text);
        m.settle();
        assert_eq!(fs::read_to_string(m.at("letter.txt")).unwrap(), text);
    }
    let files = m.vault.files();
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(files["/letter.txt"], (b"three".to_vec(), 3));

    // The temporary file is in the vault already: the old one goes to trash.
    fs::write(m.at("late.tmp"), "four").unwrap();
    m.settle();
    fs::rename(m.at("late.tmp"), m.at("letter.txt")).unwrap();
    let files = m.vault.files();
    assert_eq!(
        (files.len(), &files["/letter.txt"].0[..]),
        (1, &b"four"[..])
    );

    // What is deleted before it was sent never gets there.
    let head = m.vault.session.lock().unwrap().head();
    fs::write(m.at("lock~"), "x").unwrap();
    fs::remove_file(m.at("lock~")).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    m.settle();
    assert_eq!(m.vault.session.lock().unwrap().head(), head);

    // An open file outlives its name.
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(m.at("open"))
        .unwrap();
    f.write_all(b"still here").unwrap();
    fs::remove_file(m.at("open")).unwrap();
    f.write_all(b" and there").unwrap();
    f.rewind().unwrap();
    let mut all = String::new();
    f.read_to_string(&mut all).unwrap();
    assert_eq!(all, "still here and there");
    drop(f);
    std::thread::sleep(Duration::from_millis(400));
    m.settle();
    assert_eq!(m.vault.session.lock().unwrap().head(), head);
    let left = fs::read_dir(m.temp.path().join("state/staging"))
        .unwrap()
        .count();
    assert_eq!(left, 0);
}

#[test]
fn a_file_that_does_not_verify_gives_no_byte() {
    let (store, mut all) = devices(1);
    let s = &mut all[0];
    let root = s.state.root();
    store::file(s, root, "good", &pattern(600_000, 2));
    let bad = store::file(s, root, "bad", &pattern(600_000, 3));
    let version = s.catalog.nodes[&bad].current_version().unwrap().clone();
    let segments: Vec<String> = {
        let m = s.archive.version_manifest(&version, &s.history).unwrap();
        m.manifest
            .segments
            .iter()
            .map(|x| x.object_id.hex())
            .collect()
    };
    let damaged = Shared::new();
    for (key, mut bytes) in store.memory.objects() {
        if segments.iter().any(|x| key.ends_with(x.as_str())) {
            let at = bytes.len() / 2;
            bytes[at] ^= 1;
        }
        damaged.memory.load([(key, bytes)]).unwrap();
    }
    damaged.take_on(s.head().1);
    let s = store::open(&damaged, s.state.clone());
    let m = mounted!(Mounted::on(Memory::new(s)));
    assert_eq!(fs::read(m.at("good")).unwrap(), pattern(600_000, 2));
    assert_eq!(fs::metadata(m.at("bad")).unwrap().len(), 600_000);
    let mut f = File::open(m.at("bad")).unwrap();
    let mut buf = [0; 100];
    assert_eq!(code(f.read(&mut buf)), libc::EIO);
    assert_eq!(buf, [0; 100]);
    // Nor is half of it taken as the ground of a change.
    let f = OpenOptions::new().write(true).open(m.at("bad")).unwrap();
    assert_eq!(code(f.write_all_at(b"x", 5)), libc::EIO);
    drop(f);
    assert!(!m.desk.tick());
}

#[test]
fn without_the_service_or_room_a_program_gets_an_error() {
    let m = mounted!(Mounted::new());
    fs::write(m.at("old"), "old").unwrap();
    m.settle();
    let mut open = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(m.at("open"))
        .unwrap();
    m.vault.offline.store(true, Ordering::SeqCst);
    assert_eq!(code(File::create(m.at("new"))), libc::ENETUNREACH);
    assert_eq!(
        code(OpenOptions::new().write(true).open(m.at("old"))),
        libc::ENETUNREACH
    );
    assert_eq!(code(fs::create_dir(m.at("dir"))), libc::ENETUNREACH);
    assert_eq!(code(fs::rename(m.at("old"), m.at("x"))), libc::ENETUNREACH);
    assert_eq!(code(fs::remove_file(m.at("old"))), libc::ENETUNREACH);
    // A file that was open is written, and waits.
    open.write_all(b"kept").unwrap();
    open.sync_all().unwrap();
    drop(open);
    std::thread::sleep(Duration::from_millis(400));
    assert!(m.desk.tick());
    assert_eq!(fs::read(m.at("open")).unwrap(), b"kept");
    m.vault.offline.store(false, Ordering::SeqCst);
    m.vault.let_go();
    m.settle();
    assert_eq!(m.vault.read("/open").unwrap(), b"kept");

    *m.vault.room.lock().unwrap() = Some(100_000);
    let mut f = File::create(m.at("large")).unwrap();
    f.write_all(&[1; 60_000]).unwrap();
    assert_eq!(code(f.write_all(&[1; 60_000])), libc::EDQUOT);
}

#[test]
fn a_lock_ends_the_mount_and_keeps_what_was_written_sealed() {
    let mut m = mounted!(Mounted::new());
    fs::write(m.at("sent"), "SECRET-A").unwrap();
    m.settle();
    m.vault.set_hold(true);
    fs::write(m.at("waits"), "SECRET-B").unwrap();
    std::thread::sleep(Duration::from_millis(400));
    m.desk.tick();
    let mut open = File::create(m.at("unfinished")).unwrap();
    open.write_all(b"SECRET-C").unwrap();
    let mut reading = File::open(m.at("sent")).unwrap();
    m.desk.close().unwrap();
    assert!(!helper::is_ours(&m.dir()));
    assert_eq!(fs::read_dir(m.dir()).unwrap().count(), 0);
    assert!(open.write_all(b"more").is_err());
    assert!(reading.read(&mut [0; 8]).is_err());
    assert_eq!(m.desk.staged(), 2);
    let disk = m.state_bytes();
    assert!(
        !disk.windows(7).any(|w| w == b"SECRET-"),
        "plaintext on the disk"
    );
    assert!(
        !disk.windows(10).any(|w| w == b"unfinished"),
        "a name on the disk"
    );

    // The next unlock goes on with both.
    m.desk = Desk::open(m.vault.clone(), &m.temp.path().join("state")).unwrap();
    m.mount();
    assert_eq!(fs::read(m.at("unfinished")).unwrap(), b"SECRET-C");
    m.vault.let_go();
    m.settle();
    assert_eq!(m.vault.read("/waits").unwrap(), b"SECRET-B");
    assert_eq!(m.vault.read("/unfinished").unwrap(), b"SECRET-C");
    let left = fs::read_dir(m.temp.path().join("state/staging"))
        .unwrap()
        .count();
    assert_eq!(left, 0);
    // An end of the process between the row and the queue sends it once.
    fs::write(m.at("again"), "x").unwrap();
    std::thread::sleep(Duration::from_millis(400));
    m.vault.set_hold(true);
    m.desk.tick();
    m.vault
        .jobs
        .lock()
        .unwrap()
        .retain(|_, j| j.1 != Carried::Moving);
    m.desk.close().unwrap();
    m.vault.set_hold(false);
    m.desk = Desk::open(m.vault.clone(), &m.temp.path().join("state")).unwrap();
    m.settle();
    assert_eq!(m.vault.files()["/again"], (b"x".to_vec(), 1));
}

#[test]
fn no_version_mixes_two_states_of_a_file() {
    let m = mounted!(Mounted::new());
    let write = |text: &str| fs::write(m.at("f"), text).unwrap();
    let send = || {
        std::thread::sleep(Duration::from_millis(400));
        m.desk.tick();
    };
    m.vault.set_hold(true);
    write("first");
    send();
    // On its way, and then written again: only the new state is sent.
    write("second");
    send();
    // It is being published: that one stays whole, the next comes after it.
    m.vault.publishing.store(true, Ordering::SeqCst);
    write("third!");
    assert_eq!(fs::read(m.at("f")).unwrap(), b"third!");
    send();
    // The two could overtake each other, so the next one is not even queued.
    assert_eq!(m.vault.jobs.lock().unwrap().len(), 2);
    m.vault.let_go();
    m.settle();
    assert_eq!(fs::read(m.at("f")).unwrap(), b"third!");
    assert_eq!(m.vault.files()["/f"], (b"third!".to_vec(), 2));
    let jobs = m.vault.jobs.lock().unwrap();
    let canceled = jobs.values().filter(|j| j.1 == Carried::Canceled).count();
    assert_eq!((jobs.len(), canceled), (3, 1));
}

#[test]
fn a_save_during_an_upload_keeps_what_was_there() {
    let m = mounted!(Mounted::new());
    m.vault.set_hold(true);
    fs::write(m.at("a.txt"), "first ").unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while m.vault.jobs.lock().unwrap().is_empty() {
        assert!(Instant::now() < until, "nothing is sent");
        m.desk.tick();
        std::thread::sleep(Duration::from_millis(20));
    }
    // The write takes the file back from its upload, and the desk goes on
    // working meanwhile. It must not take that for a person who gave it up.
    m.vault.slow_cancel.store(true, Ordering::SeqCst);
    let (desk, done) = (
        m.desk.clone(),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    let ends = done.clone();
    let works = std::thread::spawn(move || {
        while !ends.load(Ordering::SeqCst) {
            desk.tick();
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let mut f = OpenOptions::new().append(true).open(m.at("a.txt")).unwrap();
    let wrote = f.write_all(b"second");
    drop(f);
    done.store(true, Ordering::SeqCst);
    works.join().unwrap();
    wrote.unwrap();
    m.vault.slow_cancel.store(false, Ordering::SeqCst);
    m.vault.let_go();
    m.settle();
    assert_eq!(m.vault.read("/a.txt").unwrap(), b"first second");
}

#[test]
fn a_change_of_another_device_stays_beside_mine() {
    let (_, mut all) = devices(2);
    let root = all[0].state.root();
    let id = store::file(&mut all[1], root, "plan.txt", b"base");
    let other = all.pop().unwrap();
    let m = mounted!(Mounted::on(Memory::new(all.remove(0))));
    let other = Memory::new(other);
    m.vault.files();
    let mut reading = File::open(m.at("plan.txt")).unwrap();
    let mut mine = OpenOptions::new()
        .write(true)
        .open(m.at("plan.txt"))
        .unwrap();
    {
        let mut s = other.session.lock().unwrap();
        s.reload().unwrap();
        let v = s.stage_bytes(b"theirs", 9, "plan.txt").unwrap();
        let mut op =
            drive_archive::model::Operation::new(drive_archive::model::OpKind::AddVersion, id);
        op.version_id = Some(v.version_id);
        op.manifest_digest = Some(v.manifest_digest);
        s.commit(vec![op], &[v]).unwrap();
    }
    m.vault.files();
    // An open file stays what it was.
    let mut text = String::new();
    reading.read_to_string(&mut text).unwrap();
    assert_eq!(text, "base");
    mine.write_all(b"mine").unwrap();
    drop(mine);
    m.settle();
    let files = m.vault.files();
    assert_eq!(files["/plan.txt"].0, b"theirs");
    let beside = files
        .iter()
        .find(|(p, _)| p.contains("conflict from"))
        .unwrap();
    assert_eq!(files.len(), 2);
    assert!(beside.1 .0.starts_with(b"mine"), "{files:?}");
}

#[test]
fn names_that_break_a_rule_are_not_shown_and_not_deleted_unseen() {
    let (_, mut all) = devices(1);
    let root = all[0].state.root();
    let dir = store::folder(&mut all[0], root, "dir");
    store::file(&mut all[0], dir, "../../escape", b"x");
    let m = mounted!(Mounted::on(Memory::new(all.remove(0))));
    assert_eq!(fs::read_dir(m.at("dir")).unwrap().count(), 0);
    assert_eq!(code(fs::remove_dir(m.at("dir"))), libc::ENOTEMPTY);
    fs::write(m.at("Photo.jpg"), "1").unwrap();
    assert_eq!(code(File::create(m.at("photo.JPG"))), libc::EEXIST);
    m.settle();
    assert_eq!(code(File::create(m.at("photo.JPG"))), libc::EEXIST);
    assert_eq!(code(fs::create_dir(m.at("PHOTO.jpg"))), libc::EEXIST);
    // The case of a name can still be changed.
    fs::rename(m.at("Photo.jpg"), m.at("photo.jpg")).unwrap();
    assert!(std::os::unix::fs::symlink("/etc", m.at("link")).is_err());
    assert!(fs::hard_link(m.at("photo.jpg"), m.at("other")).is_err());
    let who = std::os::unix::fs::MetadataExt::mode(&fs::metadata(m.at("photo.jpg")).unwrap());
    assert_eq!(who & 0o777, 0o600);
}

#[test]
fn a_mount_left_by_a_crash_is_cleaned_up() {
    let m = mounted!(Mounted::new());
    let e = m
        .desk
        .mount(&m.dir(), Path::new("/x"), Path::new("/x"), false);
    assert!(e.unwrap_err().contains("is mounted at"));
    helper::clean_dead(&m.dir()).unwrap();
    assert!(helper::is_ours(&m.dir()), "a live mount stays");
    assert!(helper::touches_ours(&m.at("sub")) && helper::touches_ours(m.temp.path()));
    // The kernel ends the connection, as after the death of a daemon.
    let dev = std::os::unix::fs::MetadataExt::dev(&fs::metadata(m.dir()).unwrap());
    let abort = format!("/sys/fs/fuse/connections/{}/abort", rustix::fs::minor(dev));
    fs::write(abort, "1").unwrap();
    assert_eq!(code(fs::read_dir(m.dir())), libc::ENOTCONN);
    helper::clean_dead(&m.dir()).unwrap();
    assert!(fs::read_dir(m.dir()).is_ok());
    // A folder with something in it is never covered.
    fs::write(m.at("own"), "x").unwrap();
    let e = m
        .desk
        .mount(&m.dir(), Path::new("/x"), Path::new("/x"), false);
    assert!(e.unwrap_err().contains("not empty"));
}
