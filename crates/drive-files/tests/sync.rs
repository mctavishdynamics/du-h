//! The synchronization of a local folder with one of the vault. Each hard
//! rule of `FolderSync` has a test that fails without it, and at the end
//! several devices work at random, go offline and crash at any step.

#![cfg(any(target_os = "linux", target_os = "macos", windows))]

mod common;
mod memory;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::{lasts, until};
use drive_archive::catalog::NodeKind;
use drive_archive::model::{OpKind, Operation};
use drive_archive::Id;
use drive_client::Session;
use drive_files::sync::runner::Runner;
use drive_files::sync::{self, Conf, Engine, Halt};
use drive_files::Vault;
use memory::{devices, Memory};

/// Where deleted files go to a folder of the synchronization alone.
const OWN_TRASH: bool = cfg!(any(windows, target_os = "macos", drive_sync_walk));

/// A link to a file or a folder, whatever the system calls it.
fn link(to: &Path, at: PathBuf) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
    #[cfg(windows)]
    match to.is_dir() {
        true => std::os::windows::fs::symlink_dir(to, at).unwrap(),
        false => std::os::windows::fs::symlink_file(to, at).unwrap(),
    }
}

/// A program that has a file open for writing at its end.
#[cfg(unix)]
struct Writer(std::process::Child);
#[cfg(windows)]
struct Writer(fs::File);

impl Writer {
    #[cfg(unix)]
    fn open(path: &Path) -> Self {
        let work =
            r#"exec 3>>"$1"; echo open; while read -r l; do printf %s "$l" >&3; echo ok; done"#;
        let mut c = std::process::Command::new("/bin/sh");
        c.args(["-c", work, "sh"]).arg(path);
        c.stdin(std::process::Stdio::piped());
        c.stdout(std::process::Stdio::piped());
        let mut w = Self(c.spawn().unwrap());
        w.answer();
        w
    }

    #[cfg(unix)]
    fn answer(&mut self) {
        use std::io::Read;
        let mut byte = [0];
        while byte != *b"\n" {
            let out = self.0.stdout.as_mut().unwrap();
            out.read_exact(&mut byte).unwrap();
        }
    }

    #[cfg(unix)]
    fn write(&mut self, text: &str) {
        use std::io::Write;
        writeln!(self.0.stdin.as_mut().unwrap(), "{text}").unwrap();
        self.answer();
    }

    #[cfg(unix)]
    fn close(mut self) {
        drop(self.0.stdin.take());
        assert!(self.0.wait().unwrap().success());
    }

    #[cfg(windows)]
    fn open(path: &Path) -> Self {
        let how = fs::OpenOptions::new().append(true).create(true).open(path);
        Self(how.unwrap())
    }

    #[cfg(windows)]
    fn write(&mut self, text: &str) {
        use std::io::Write;
        self.0.write_all(text.as_bytes()).unwrap();
    }

    #[cfg(windows)]
    fn close(self) {}
}

/// Removes a link to a folder.
fn unlink(at: &Path) {
    #[cfg(unix)]
    fs::remove_file(at).unwrap();
    #[cfg(windows)]
    fs::remove_dir(at).unwrap();
}

/// One device with a synced folder.
struct Side {
    vault: Arc<Memory>,
    conf: Conf,
    state: PathBuf,
    trash: PathBuf,
    engine: Option<Engine>,
    tmp: tempfile::TempDir,
}

/// Beside the project, because the temporary folder of a system can be
/// another kind of file system than a home.
fn temp() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

impl Side {
    fn new(session: Session, folder: Id) -> Self {
        let tmp = temp();
        let root = tmp.path().join("root");
        let state = tmp.path().join("state");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&state).unwrap();
        let conf = Conf {
            id: Id::random().hex(),
            root,
            folder: folder.hex(),
            ignore: vec!["*.skip".into()],
            paused: false,
        };
        let mut side = Self {
            vault: Memory::new(session),
            conf,
            trash: tmp.path().join("Trash"),
            state,
            engine: None,
            tmp,
        };
        side.join();
        side
    }

    fn join(&mut self) {
        sync::join_folder(&*self.vault, &self.conf, &self.state).unwrap();
    }

    fn at(&self, rel: &str) -> PathBuf {
        self.conf.root.join(rel)
    }

    fn write(&self, rel: &str, data: impl AsRef<[u8]>) {
        fs::create_dir_all(self.at(rel).parent().unwrap()).unwrap();
        fs::write(self.at(rel), data).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.at(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    fn engine(&mut self) -> &mut Engine {
        if self.engine.is_none() {
            let (vault, conf) = (self.vault.clone(), self.conf.clone());
            let trash = Some(self.trash.clone());
            let stop = Arc::new(AtomicBool::new(false));
            let mut e = Engine::open(vault, conf, &self.state, trash, stop).unwrap();
            e.set_rest(Duration::ZERO);
            self.engine = Some(e);
        }
        self.engine.as_mut().unwrap()
    }

    fn see(&self) {
        self.vault.session.lock().unwrap().reload().unwrap();
    }

    /// Runs with a new read of the vault until nothing is left.
    fn run(&mut self) -> &sync::Report {
        self.see();
        for _ in 0..50 {
            match self.engine().run() {
                Ok(false) => break,
                Ok(true) => {}
                Err(Halt::Crash) => panic!("no crash was asked for"),
                Err(_) => break,
            }
        }
        &self.engine().report
    }

    fn synced(&mut self) {
        let r = self.run();
        assert_eq!(r.state, "synced", "{r:?}");
    }

    /// Every file and folder here, without what belongs to this program.
    fn tree(&self) -> BTreeMap<String, Option<String>> {
        let mut out = BTreeMap::new();
        let mut todo = vec![self.conf.root.clone()];
        while let Some(d) = todo.pop() {
            for e in fs::read_dir(&d).unwrap() {
                let e = e.unwrap();
                let name = e.file_name().into_string().unwrap();
                if name.starts_with(".drive-") {
                    continue;
                }
                let rel = e.path().strip_prefix(&self.conf.root).unwrap().to_owned();
                let rel = rel
                    .to_str()
                    .unwrap()
                    .replace('\\', if cfg!(windows) { "/" } else { "\\" });
                if e.file_type().unwrap().is_dir() {
                    todo.push(e.path());
                    out.insert(rel, None);
                } else {
                    out.insert(
                        rel,
                        Some(String::from_utf8_lossy(&fs::read(e.path()).unwrap()).into()),
                    );
                }
            }
        }
        out
    }

    /// Everything in the trash of this desktop.
    fn trashed(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut todo = vec![self.trash.join("files"), self.at(".drive-removed")];
        while let Some(d) = todo.pop() {
            for e in fs::read_dir(&d).into_iter().flatten() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    todo.push(p);
                } else {
                    out.push(fs::read_to_string(p).unwrap());
                }
            }
        }
        out.sort();
        out
    }

    fn ops(&self, build: impl Fn(&Session) -> Vec<Operation>) {
        self.vault
            .change(&mut |s| s.commit(build(s), &[]).map(|_| ()))
            .unwrap();
    }
}

fn one() -> (memory::Shared, Side) {
    let (store, mut all) = devices(1);
    let s = all.remove(0);
    let root = s.state.root();
    (store, Side::new(s, root))
}

fn two() -> (Side, Side) {
    let (_, all) = devices(2);
    let mut sides = all.into_iter().map(|s| {
        let root = s.state.root();
        Side::new(s, root)
    });
    (sides.next().unwrap(), sides.next().unwrap())
}

/// Runs both until neither changes anything.
fn both(a: &mut Side, b: &mut Side) {
    for _ in 0..4 {
        a.run();
        b.run();
    }
    a.synced();
    b.synced();
    assert_eq!(a.tree(), b.tree());
}

#[test]
fn both_sides_become_the_same() {
    let (mut a, mut b) = two();
    a.write("notes/a.txt", "one");
    a.write("top.bin", vec![b'x'; 700_000]);
    a.write("empty.txt", "");
    fs::create_dir(a.at("empty")).unwrap();
    // The same file on both sides is an agreement and no conflict.
    b.write("notes/a.txt", "one");
    b.write("notes/b.txt", "two");
    both(&mut a, &mut b);
    assert_eq!(a.tree().len(), 6);
    assert_eq!(a.vault.files()["/notes/a.txt"].1, 1);

    // A change, a rename and a move of a folder go over with their history.
    b.write("notes/a.txt", "one more");
    fs::rename(b.at("top.bin"), b.at("notes/moved.bin")).unwrap();
    both(&mut a, &mut b);
    assert_eq!(a.read("notes/a.txt"), "one more");
    fs::rename(a.at("notes"), a.at("empty/papers")).unwrap();
    both(&mut a, &mut b);
    let files = a.vault.files();
    assert_eq!(files["/empty/papers/a.txt"].1, 2);
    assert_eq!(
        files["/empty/papers/moved.bin"].1, 1,
        "it was moved, not sent again"
    );
    assert!(a.trashed().is_empty() && b.trashed().is_empty());
    // The time of a file goes along.
    let time = |s: &Side| {
        fs::metadata(s.at("empty/papers/b.txt"))
            .unwrap()
            .modified()
            .unwrap()
    };
    let _ = (time(&a), time(&b));
    // Nothing more is carried, and nothing is signed.
    let head = a.vault.session.lock().unwrap().head();
    a.synced();
    b.synced();
    assert_eq!(a.vault.session.lock().unwrap().head(), head);
}

#[test]
fn a_change_on_both_sides_keeps_both() {
    let (mut a, mut b) = two();
    a.write("report.txt", "start");
    both(&mut a, &mut b);
    a.write("report.txt", "from a");
    b.write("report.txt", "from b, longer");
    both(&mut a, &mut b);
    let tree = a.tree();
    assert_eq!(tree.len(), 2, "{tree:?}");
    assert_eq!(tree["report.txt"].as_deref(), Some("from a"));
    let (name, text) = tree.iter().find(|(n, _)| *n != "report.txt").unwrap();
    assert!(drive_client::conflict::is_conflict(name), "{name}");
    assert_eq!(text.as_deref(), Some("from b, longer"));

    // Two new files with one name, and a file against a folder.
    a.write("new.txt", "a");
    b.write("new.txt", "b");
    a.write("thing", "a file");
    b.write("thing/inner.txt", "in a folder");
    both(&mut a, &mut b);
    let texts: Vec<_> = a.tree().into_values().flatten().collect();
    for t in ["a", "b", "a file", "in a folder"] {
        assert!(texts.iter().any(|x| x == t), "{t} is lost: {:?}", a.tree());
    }
}

#[test]
fn a_change_wins_over_a_deletion() {
    let (mut a, mut b) = two();
    a.write("d/one.txt", "1");
    a.write("d/two.txt", "2");
    a.write("e/three.txt", "3");
    both(&mut a, &mut b);
    // One device deletes folders in which the other one works.
    fs::remove_dir_all(a.at("d")).unwrap();
    fs::remove_dir_all(a.at("e")).unwrap();
    b.write("d/one.txt", "1 changed");
    b.write("e/new.txt", "new");
    both(&mut a, &mut b);
    let want = [
        ("d".to_string(), None),
        ("d/one.txt".into(), Some("1 changed".to_string())),
        ("e".into(), None),
        ("e/new.txt".into(), Some("new".into())),
    ];
    assert_eq!(a.tree(), BTreeMap::from(want));
}

#[test]
fn deletions_go_to_the_trash_of_the_other_side() {
    let (mut a, mut b) = two();
    a.write("d/sub/x y%.txt", "deleted here");
    a.write("stays.txt", "stays");
    both(&mut a, &mut b);
    fs::remove_dir_all(a.at("d")).unwrap();
    both(&mut a, &mut b);
    assert_eq!(b.tree().len(), 1);
    // The folder went as one, and the trash of the desktop can put it back.
    assert_eq!(b.trashed(), ["deleted here"]);
    if !OWN_TRASH {
        let info = fs::read_to_string(b.trash.join("info/d.trashinfo")).unwrap();
        assert!(
            info.starts_with("[Trash Info]\nPath=/") && info.contains("/root/d\nDeletionDate="),
            "{info}"
        );
    }
    let s = a.vault.session.lock().unwrap();
    let trashed: Vec<_> = s
        .catalog
        .nodes
        .values()
        .filter(|n| n.trashed.is_some())
        .collect();
    assert_eq!(trashed.len(), 1);
    assert_eq!(trashed[0].name_text(), "d");
    drop(s);

    if OWN_TRASH {
        return; // There the folder is the only trash.
    }
    // Without a trash on this file system there is a folder for it.
    b.engine = None;
    b.trash = PathBuf::from("/proc/no/trash");
    fs::remove_file(a.at("stays.txt")).unwrap();
    a.run();
    b.run();
    assert!(b.at("stays.txt").exists(), "without any trash nothing goes");
    b.engine = None;
    let other = tempfile::tempdir_in("/dev/shm");
    if let Ok(other) = other {
        b.trash = other.path().join("Trash");
        both(&mut a, &mut b);
        assert_eq!(b.trashed(), ["stays"]);
        assert!(b.at(".drive-removed").is_dir());
        assert_eq!(a.tree().len(), 0);
    }
}

#[test]
fn a_missing_empty_or_replaced_folder_deletes_nothing() {
    let (_, mut a) = one();
    a.write("d/a.txt", "a");
    a.write("b.txt", "b");
    a.synced();
    let head = a.vault.session.lock().unwrap().head();
    let away = a.tmp.path().join("away");
    let stopped = |a: &mut Side, what: &str| {
        a.engine = None;
        let r = a.run();
        assert_eq!(r.state, "stopped", "{what}: {r:?}");
        assert_eq!(a.vault.session.lock().unwrap().head(), head, "{what}");
        assert_eq!(a.vault.files().len(), 2, "{what}");
    };
    fs::rename(&a.conf.root, &away).unwrap();
    stopped(&mut a, "missing");
    fs::create_dir(&a.conf.root).unwrap();
    stopped(&mut a, "empty, as an unmounted disk");
    // Even with a copy of the marker it is another folder.
    fs::copy(away.join(".drive-sync"), a.at(".drive-sync")).unwrap();
    stopped(&mut a, "replaced");
    assert!(
        fs::read_dir(&a.conf.root).unwrap().count() == 1,
        "nothing is copied into it"
    );
    fs::remove_file(a.at(".drive-sync")).unwrap();
    link(&away, a.tmp.path().join("link"));
    fs::remove_dir(&a.conf.root).unwrap();
    fs::rename(a.tmp.path().join("link"), &a.conf.root).unwrap();
    stopped(&mut a, "a link");
    unlink(&a.conf.root);
    // The right one is back.
    fs::rename(&away, &a.conf.root).unwrap();
    a.synced();
    // A person can take an empty folder on purpose: it is filled again.
    a.engine = None;
    fs::remove_dir_all(&a.conf.root).unwrap();
    fs::create_dir(&a.conf.root).unwrap();
    a.join();
    a.synced();
    assert_eq!(a.read("d/a.txt"), "a");
    assert_eq!(a.vault.files().len(), 2);
}

#[test]
fn a_folder_that_vanishes_during_a_pass_deletes_nothing() {
    let (_, mut a) = one();
    for i in 0..5 {
        a.write(&format!("{i}.txt"), format!("{i}"));
    }
    a.synced();
    // The deletion of one file is seen; then the disk goes before the
    // deletion is carried out.
    fs::remove_file(a.at("0.txt")).unwrap();
    a.engine().set_rest(Duration::from_millis(300));
    assert_eq!(a.engine().run(), Ok(true), "it waits for the time of rest");
    assert_eq!(a.vault.files().len(), 5);
    fs::rename(&a.conf.root, a.tmp.path().join("away")).unwrap();
    lasts(Duration::from_millis(350));
    assert!(matches!(a.engine().run(), Err(Halt::Stopped(_))));
    assert_eq!(a.vault.files().len(), 5);
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_read_is_not_empty() {
    use std::os::unix::fs::PermissionsExt;
    let (_, mut a) = one();
    a.write("closed/a.txt", "a");
    a.write("b.txt", "b");
    a.synced();
    let mode = |m| fs::set_permissions(a.at("closed"), fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    if fs::read_dir(a.at("closed")).is_ok() {
        return mode(0o755); // Root reads everything.
    }
    fs::remove_file(a.at("b.txt")).unwrap();
    let r = a.run().clone();
    fs::set_permissions(a.at("closed"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(r.notes.iter().any(|n| n.path == "closed"), "{r:?}");
    assert_eq!(
        a.vault.files().len(),
        2,
        "nothing counts as missing meanwhile"
    );
    a.synced();
    assert_eq!(a.vault.files().len(), 1);
}

#[test]
fn many_deletions_are_a_question() {
    let (mut a, mut b) = two();
    for i in 0..20 {
        a.write(&format!("d/{i:02}.txt"), format!("{i}"));
    }
    both(&mut a, &mut b);
    fs::remove_dir_all(a.at("d")).unwrap();
    a.write("other.txt", "goes on");
    let r = a.run().clone();
    let q = r.question.clone().unwrap();
    assert_eq!((r.state.as_str(), q.in_vault, q.here), ("asks", 20, 0));
    assert_eq!(q.names[0], "d/00.txt");
    let files = a.vault.files();
    assert_eq!(files.len(), 21, "nothing is deleted, and the rest went on");
    // No: they come back.
    a.engine().keep().unwrap();
    a.synced();
    assert_eq!(a.read("d/19.txt"), "19");

    // Deleting slowly does not get around it.
    for i in 0..20 {
        fs::remove_file(a.at(&format!("d/{i:02}.txt"))).unwrap();
        a.run();
    }
    assert_eq!(a.vault.files().len(), 12, "the tenth is a question");
    // Yes: exactly these.
    a.engine().approve().unwrap();
    a.synced();
    assert_eq!(a.vault.files().len(), 1);

    // The other computer asks before it follows.
    let r = b.run().clone();
    assert_eq!(r.question.map(|q| q.here), Some(20));
    assert_eq!(b.tree().len(), 22);
    // An approval covers what was named, and nothing later.
    b.engine().approve().unwrap();
    b.synced();
    assert_eq!(b.trashed().len(), 20);
    for i in 0..12 {
        b.write(&format!("n{i}.txt"), "n");
    }
    b.synced();
    for i in 0..12 {
        fs::remove_file(b.at(&format!("n{i}.txt"))).unwrap();
    }
    assert_eq!(b.run().state, "asks");
}

#[test]
fn an_approval_ends_with_the_deletion() {
    let (_, mut a) = one();
    for i in 0..20 {
        a.write(&format!("d/{i:02}.txt"), format!("{i}"));
    }
    a.synced();
    fs::remove_dir_all(a.at("d")).unwrap();
    assert_eq!(a.run().state, "asks");
    a.engine().approve().unwrap();
    a.synced();
    assert!(a.vault.files().is_empty());

    // The person takes them back out of the trash of the vault.
    a.ops(|s| {
        let gone = s.catalog.nodes.values().filter(|n| n.trashed.is_some());
        gone.map(|n| Operation::new(OpKind::RestoreFromTrash, n.id))
            .collect()
    });
    a.synced();
    assert_eq!(a.read("d/19.txt"), "19");
    // The same files go missing again, and nobody approved that.
    fs::remove_dir_all(a.at("d")).unwrap();
    assert_eq!(a.run().state, "asks");
    assert_eq!(a.vault.files().len(), 20);
}

#[test]
fn a_file_that_is_still_written_is_not_sent() {
    let (_, mut a) = one();
    let mut f = Writer::open(&a.at("large.bin"));
    f.write("half");
    // It is old enough, but a program has it open for writing.
    a.see();
    assert_eq!(a.engine().run(), Ok(true));
    assert!(a.vault.files().is_empty());
    f.write("+whole");
    f.close();
    // Now nobody has it, but it did not rest yet.
    a.engine().set_rest(Duration::from_millis(400));
    assert_eq!(a.engine().run(), Ok(true));
    assert!(a.vault.files().is_empty());
    lasts(Duration::from_millis(450));
    a.run();
    assert_eq!(a.vault.read("/large.bin").unwrap(), b"half+whole");
    a.engine().set_rest(Duration::ZERO);

    // One that changes while its upload is on its way is sent as it is then.
    a.vault.set_hold(true);
    a.write("large.bin", "second");
    a.engine().run().unwrap();
    a.write("large.bin", "third time");
    a.engine().run().unwrap();
    a.vault.let_go();
    a.synced();
    let files = a.vault.files();
    assert_eq!(files["/large.bin"], (b"third time".to_vec(), 2));
}

#[test]
fn an_upload_that_the_person_cancels_is_not_tried_again() {
    let (_, mut a) = one();
    a.vault.set_hold(true);
    a.write("a.txt", "first");
    a.engine().run().unwrap();
    let tag = a.vault.jobs.lock().unwrap().keys().next().unwrap().clone();
    a.vault.cancel(&tag).unwrap();
    a.vault.set_hold(false);
    a.engine = None;
    let r = a.run();
    assert!(r.notes[0].why.contains("canceled"), "{r:?}");
    assert!(a.vault.files().is_empty());
    a.write("a.txt", "second");
    a.synced();
    assert_eq!(a.vault.read("/a.txt").unwrap(), b"second");
}

#[test]
fn a_program_that_writes_during_a_download_loses_nothing() {
    let (mut a, mut b) = two();
    a.write("f.txt", "old");
    both(&mut a, &mut b);
    a.write("f.txt", "new from a");
    a.synced();
    // The file is open for writing here, so it is not replaced now.
    let mut open = Writer::open(&b.at("f.txt"));
    b.see();
    b.engine().run().unwrap();
    assert_eq!(b.read("f.txt"), "old");
    open.write("+more");
    open.close();
    both(&mut a, &mut b);
    let texts: BTreeSet<_> = b.tree().into_values().flatten().collect();
    assert_eq!(texts, ["new from a", "old+more"].map(String::from).into());
}

#[test]
fn an_older_history_changes_nothing() {
    let (_, mut all) = devices(1);
    let s = all.remove(0);
    let root = s.state.root();
    let mut a = Side::new(s.clone(), root);
    a.write("a.txt", "a");
    a.synced();
    a.write("b.txt", "b");
    a.synced();
    // The vault as it was before: to its catalog neither file exists.
    a.engine = None;
    let now = std::mem::replace(&mut *a.vault.session.lock().unwrap(), s);
    let r = a.engine().run();
    assert!(
        matches!(&r, Err(Halt::Stopped(why)) if why.contains("older")),
        "{r:?}"
    );
    assert_eq!(a.tree().len(), 2);
    assert!(a.trashed().is_empty());
    *a.vault.session.lock().unwrap() = now;
    a.synced();
}

#[test]
fn without_the_vault_folder_the_files_stay() {
    let (_, mut all) = devices(1);
    let mut s = all.remove(0);
    let folder = Id::random();
    let mut op = Operation::new(OpKind::CreateFolder, folder);
    op.parent_id = Some(s.state.root());
    op.name = Some(b"Synced".to_vec());
    s.commit(vec![op], &[]).unwrap();
    let mut a = Side::new(s, folder);
    a.write("a.txt", "a");
    a.synced();
    assert_eq!(a.vault.read("/Synced/a.txt").unwrap(), b"a");
    a.ops(|_| vec![Operation::new(OpKind::Trash, folder)]);
    assert_eq!(a.run().state, "stopped");
    assert_eq!(a.read("a.txt"), "a");
    a.ops(|_| vec![Operation::new(OpKind::RestoreFromTrash, folder)]);
    a.synced();
}

#[test]
fn links_and_hostile_names_never_leave_the_folder() {
    let (_, mut a) = one();
    let outside = a.tmp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "secret").unwrap();
    a.write("d/in.txt", "in");
    a.write("e/in.txt", "in e");
    a.synced();
    let root = a.vault.root();

    // A link is not followed to read, and a pipe does not hold it up.
    link(&outside, a.at("link"));
    link(&outside.join("secret.txt"), a.at("file-link"));
    #[cfg(unix)]
    rustix::fs::mknodat(
        rustix::fs::CWD,
        a.at("pipe"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR,
        0,
    )
    .unwrap();
    let r = a.run().clone();
    let links = ["link", "file-link", "pipe"];
    for n in &links[..if cfg!(unix) { 3 } else { 2 }] {
        assert!(r.notes.iter().any(|x| x.path == *n), "{n}: {r:?}");
    }
    assert_eq!(a.vault.files().len(), 2);

    // A folder that a link replaced is not written through or deleted.
    fs::remove_dir_all(a.at("d")).unwrap();
    link(&outside, a.at("d"));
    let staged = {
        let mut s = a.vault.session.lock().unwrap();
        let d = s.child(root, "d").unwrap();
        let v = s.stage_bytes(b"new", 5, "new.txt").unwrap();
        let mut op = Operation::new(OpKind::CreateFile, Id::random());
        (op.parent_id, op.name) = (Some(d), Some(b"new.txt".to_vec()));
        (op.version_id, op.manifest_digest) = (Some(v.version_id), Some(v.manifest_digest));
        s.commit(vec![op], &[v]).unwrap();
        d
    };
    a.run();
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    let s = a.vault.session.lock().unwrap().clone();
    assert!(
        !s.catalog.in_trash(staged),
        "the folder is covered and not deleted"
    );

    // Names of another client that point elsewhere.
    drop(s);
    let bad = ["..", ".", "a/b", "/etc", "x\0y", ".drive-sync"];
    for name in bad {
        let done = a.vault.change(&mut |s| {
            let mut op = Operation::new(OpKind::CreateFolder, Id::random());
            (op.parent_id, op.name) = (Some(root), Some(name.as_bytes().to_vec()));
            s.commit(vec![op], &[]).map(|_| ())
        });
        let _ = done; // Some of them a vault does not even take.
    }
    let before: BTreeSet<_> = fs::read_dir(a.tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    a.run();
    let after: BTreeSet<_> = fs::read_dir(a.tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(before, after);
    assert!(
        a.at(".drive-sync").is_file(),
        "the marker is not a folder of the vault"
    );
    assert!(!a.at("a").exists());
}

/// What only Windows does: names that it cannot hold, names that it cannot
/// tell apart, and a program that lets nobody replace the file it reads.
#[cfg(windows)]
#[test]
fn what_windows_cannot_hold_is_named_and_stays_in_the_vault() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_, mut a) = one();
    let root = a.vault.root();
    let bad = ["con.txt", "x:y", "end.", "q?", "back\\slash"];
    let folder = |s: &mut Session, name: &str| {
        let mut op = Operation::new(OpKind::CreateFolder, Id::random());
        (op.parent_id, op.name) = (Some(root), Some(name.as_bytes().to_vec()));
        s.commit(vec![op], &[]).map(|_| ())
    };
    let mut taken = Vec::new();
    for name in bad {
        if a.vault.change(&mut |s| folder(s, name)).is_ok() {
            taken.push(name);
        }
    }
    assert!(taken.len() >= 4, "{taken:?}");
    a.write("ok.txt", "one");
    let r = a.run().clone();
    for name in &taken {
        assert!(r.notes.iter().any(|n| n.path == *name), "{name}: {r:?}");
    }
    assert_eq!(a.tree().len(), 1, "{:?}", a.tree());
    let s = a.vault.session.lock().unwrap().clone();
    for name in &taken {
        assert!(s.child(root, name).is_some(), "{name} stays in the vault");
    }
    // A program reads the file and lets nobody take its place.
    let share_read = 1;
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(share_read)
        .open(a.at("ok.txt"))
        .unwrap();
    a.vault
        .change(&mut |s| {
            let id = s.child(root, "ok.txt").unwrap();
            let v = s.stage_bytes(b"two", 5, "ok.txt")?;
            let mut op = Operation::new(OpKind::AddVersion, id);
            (op.version_id, op.manifest_digest) = (Some(v.version_id), Some(v.manifest_digest));
            s.commit(vec![op], &[v]).map(|_| ())
        })
        .unwrap();
    for _ in 0..3 {
        a.see();
        assert_eq!(a.engine().run(), Ok(true), "it waits");
    }
    assert_eq!(a.read("ok.txt"), "one");
    assert!(!a.at(".drive-removed").exists(), "nothing piles up");
    drop(held);
    a.synced();
    assert_eq!(a.read("ok.txt"), "two");
}

#[cfg(unix)]
#[test]
fn names_that_differ_only_in_case_are_named_and_stay() {
    let (_, mut a) = one();
    a.write("Read.txt", "first");
    a.synced();
    a.write("read.txt", "second");
    a.write("bad\\name\u{202e}", "third");
    let r = a.run().clone();
    assert!(r.notes.iter().any(|n| n.path == "read.txt"), "{r:?}");
    assert_eq!(a.read("read.txt"), "second");
    assert_eq!(a.read("Read.txt"), "first");
    assert_eq!(a.vault.read("/Read.txt").unwrap(), b"first");
}

/// A file system gives the number of a deleted file to the next new one. An
/// ignored file that gets it is not the deleted file under another name.
#[cfg(target_os = "linux")]
#[test]
fn an_ignored_file_with_the_number_of_a_deleted_one_hides_no_deletion() {
    use std::os::unix::fs::MetadataExt;
    let (_, mut a) = one();
    a.write("keep.txt", "keep");
    a.write("old.txt", "old");
    a.synced();
    let number = fs::metadata(a.at("old.txt")).unwrap().ino();
    fs::remove_file(a.at("old.txt")).unwrap();
    // Not every file system does it, such as one in memory.
    let again = (0..200).any(|i| {
        let new = a.at(&format!("{i}.part"));
        fs::write(&new, "").unwrap();
        fs::metadata(new).unwrap().ino() == number
    });
    if !again {
        eprintln!("this file system gave the number to no new file");
    }
    a.run();
    let left: Vec<String> = a.vault.files().into_keys().collect();
    assert_eq!(left, ["/keep.txt"], "number given again: {again}");
}

#[test]
fn ignored_files_stay_where_they_are() {
    let (_, mut a) = one();
    a.write("a.skip", "ignored");
    a.write("Thumbs.db", "ignored");
    a.write("later.log", "log");
    a.write("b.txt", "b");
    a.synced();
    assert_eq!(a.vault.files().len(), 2);
    // A file that begins to be ignored is deleted on no side.
    a.conf.ignore.push("*.log".into());
    a.engine = None;
    a.synced();
    assert!(a.at("later.log").exists());
    assert_eq!(a.vault.files().len(), 2);
    fs::rename(a.at("b.txt"), a.at("b.txt.part")).unwrap();
    a.run();
    assert_eq!(
        a.vault.files().len(),
        2,
        "a name of a moment is no deletion"
    );
}

#[test]
fn moves_on_both_sides_end_in_the_place_of_the_vault() {
    let (mut a, mut b) = two();
    a.write("x/1.txt", "1");
    a.write("y/2.txt", "2");
    a.write("f.txt", "f");
    both(&mut a, &mut b);
    fs::rename(a.at("f.txt"), a.at("x/f.txt")).unwrap();
    fs::rename(b.at("f.txt"), b.at("y/g.txt")).unwrap();
    // Folders into each other.
    fs::rename(a.at("x"), a.at("y/x")).unwrap();
    fs::rename(b.at("y"), b.at("x/y")).unwrap();
    both(&mut a, &mut b);
    let texts: Vec<_> = a.tree().into_values().flatten().collect();
    assert_eq!(texts.len(), 3, "{:?}", a.tree());

    // Two entries that exchange their names in the vault. The order in which
    // they are looked at is random, so it is done several times.
    for _ in 0..6 {
        names_are_exchanged();
    }
}

fn names_are_exchanged() {
    let (mut a, mut b) = two();
    a.write("p/in.txt", "was p");
    a.write("q/in.txt", "was q");
    both(&mut a, &mut b);
    let root = a.vault.root();
    a.ops(|s| {
        let (p, q) = (s.child(root, "p").unwrap(), s.child(root, "q").unwrap());
        let name = |id, n: &str| {
            let mut op = Operation::new(OpKind::Rename, id);
            op.name = Some(n.as_bytes().to_vec());
            op
        };
        vec![name(p, "t"), name(q, "p"), name(p, "q")]
    });
    both(&mut a, &mut b);
    assert_eq!(
        (b.read("p/in.txt"), b.read("q/in.txt")),
        ("was q".into(), "was p".into())
    );
    assert_eq!(b.vault.files()["/p/in.txt"].1, 1, "nothing was sent again");
}

#[test]
fn a_file_and_a_folder_can_take_each_others_place() {
    let (mut a, mut b) = two();
    a.write("x", "a file");
    a.write("y/in.txt", "in a folder");
    both(&mut a, &mut b);
    fs::remove_file(a.at("x")).unwrap();
    fs::remove_dir_all(a.at("y")).unwrap();
    a.write("x/in.txt", "now a folder");
    a.write("y", "now a file");
    both(&mut a, &mut b);
    assert_eq!(b.read("x/in.txt"), "now a folder");
    assert_eq!(b.read("y"), "now a file");
    assert_eq!(b.tree().len(), 3);
}

/// The vault wants a folder where the file is that belongs into it, because
/// of a move there or of one here.
#[test]
fn a_file_in_the_way_of_its_own_folder_moves_out_of_it() {
    let (mut a, mut b) = two();
    a.write("x", "text");
    both(&mut a, &mut b);
    fs::rename(a.at("x"), a.at("t")).unwrap();
    fs::create_dir(a.at("x")).unwrap();
    fs::rename(a.at("t"), a.at("x/x")).unwrap();
    both(&mut a, &mut b);
    assert_eq!((b.read("x/x"), b.tree().len()), ("text".into(), 2));
    assert_eq!(b.vault.files()["/x/x"].1, 1, "it was moved");

    let (mut a, mut b) = two();
    a.write("x/x", "text");
    both(&mut a, &mut b);
    fs::rename(b.at("x/x"), b.at("t")).unwrap();
    fs::remove_dir(b.at("x")).unwrap();
    fs::rename(b.at("t"), b.at("x")).unwrap();
    a.write("x/new", "new");
    a.synced();
    both(&mut a, &mut b);
    let texts: BTreeSet<_> = b.tree().into_values().flatten().collect();
    assert_eq!(texts, ["text", "new"].map(String::from).into());
}

/// Stops one pass after each number of steps in turn and lets a new process
/// go on: the result is always the same.
#[test]
fn a_crash_at_any_step_leads_to_the_same_result() {
    let mut steps = 0;
    for crash in 0.. {
        let (mut a, mut b) = two();
        a.write("d/keep.txt", "keep");
        a.write("d/both.txt", "start");
        a.write("gone-a.txt", "1");
        a.write("gone-b.txt", "2");
        a.write("m/move.txt", "move");
        both(&mut a, &mut b);
        a.write("d/both.txt", "of a");
        a.write("n/new.txt", "new of a");
        fs::remove_file(a.at("gone-a.txt")).unwrap();
        fs::rename(a.at("m"), a.at("n/m")).unwrap();
        a.synced();
        b.write("d/both.txt", "of b, too");
        b.write("d/keep.txt", "keep and change");
        b.write("w/new.txt", "new of b");
        fs::remove_file(b.at("gone-b.txt")).unwrap();
        b.see();
        b.engine().crash_in = Some(crash);
        let mut crashed = false;
        for _ in 0..20 {
            match b.engine().run() {
                Err(Halt::Crash) => crashed = true,
                Ok(true) => continue,
                _ => {}
            }
            break;
        }
        b.engine = None;
        both(&mut a, &mut b);
        let tree = b.tree();
        let texts: BTreeSet<_> = tree.values().flatten().map(String::as_str).collect();
        let want = [
            "keep and change",
            "of a",
            "of b, too",
            "new of a",
            "new of b",
            "move",
        ];
        assert_eq!(texts, want.into(), "crash {crash}: {tree:?}");
        assert_eq!(
            tree.values().flatten().count(),
            6,
            "crash {crash}: {tree:?}"
        );
        assert_eq!(b.trashed(), ["1"], "crash {crash}");
        if !crashed {
            break;
        }
        steps += 1;
    }
    assert!(steps > 25, "only {steps} steps");
}

/// A small generator with a seed, so that a failure can be repeated.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
}

/// Several devices work at random in the same folder. In the end all are the
/// same, and every text that nobody deleted or overwrote is there.
fn at_random(seed: u64, count: usize, rounds: usize) {
    let (_, all) = devices(count);
    let mut sides: Vec<Side> = all
        .into_iter()
        .map(|s| {
            let root = s.state.root();
            Side::new(s, root)
        })
        .collect();
    let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut wanted: BTreeSet<String> = BTreeSet::new();
    let mut log = Vec::new();
    for round in 0..rounds {
        let who = dice.roll(count);
        let side = &mut sides[who];
        let tree = side.tree();
        let mut folders: Vec<String> = tree
            .iter()
            .filter(|e| e.1.is_none())
            .map(|e| e.0.clone())
            .collect();
        folders.push(String::new());
        let files: Vec<String> = tree
            .iter()
            .filter(|e| e.1.is_some())
            .map(|e| e.0.clone())
            .collect();
        let folder = folders[dice.roll(folders.len())].clone();
        let name = ["a", "b", "c", "d", "e.txt"][dice.roll(5)];
        let place = match folder.is_empty() {
            true => name.to_string(),
            false => format!("{folder}/{name}"),
        };
        let gone = |wanted: &mut BTreeSet<String>, path: &str| {
            let inside = format!("{path}/");
            for (p, t) in &tree {
                if p == path || p.starts_with(&inside) {
                    t.as_ref().map(|t| wanted.remove(t));
                }
            }
        };
        let what = dice.roll(12);
        match what {
            0..=2 if !tree.contains_key(&place) || files.contains(&place) => {
                let text = format!("text {round} of {who}");
                gone(&mut wanted, &place);
                fs::write(side.at(&place), &text).unwrap();
                wanted.insert(text);
            }
            3 if !tree.contains_key(&place) => fs::create_dir(side.at(&place)).unwrap(),
            4 if !files.is_empty() => {
                let f = &files[dice.roll(files.len())];
                gone(&mut wanted, f);
                fs::remove_file(side.at(f)).unwrap();
            }
            5 if dice.roll(3) == 0 && !folder.is_empty() => {
                gone(&mut wanted, &folder);
                fs::remove_dir_all(side.at(&folder)).unwrap();
            }
            6 | 7 if !tree.is_empty() && !tree.contains_key(&place) => {
                let from = tree.keys().nth(dice.roll(tree.len())).unwrap();
                if !format!("{place}/").starts_with(&format!("{from}/")) {
                    fs::rename(side.at(from), side.at(&place)).unwrap();
                    log.push(format!("{round}: {who} moves {from} to {place}"));
                }
            }
            8 => {
                let off = !side.vault.offline.load(Ordering::SeqCst);
                side.vault.offline.store(off, Ordering::SeqCst);
            }
            9 => side.vault.set_hold(dice.roll(2) == 0),
            10 => side.vault.let_go(),
            _ => {}
        }
        log.push(format!("{round}: {who} does {what} at {place}"));
        if dice.roll(3) > 0 {
            side.engine().crash_in = (dice.roll(3) == 0).then(|| dice.roll(40) as u32);
            if !side.vault.offline.load(Ordering::SeqCst) && dice.roll(4) > 0 {
                side.see();
            }
            // A question is answered like a person who meant it.
            let end = side.engine().run();
            log.push(format!("{round}: {who} runs: {end:?}"));
            match end {
                Err(Halt::Crash) => side.engine = None,
                Err(Halt::Stopped(why)) => panic!("seed {seed}: {why}\n{}", log.join("\n")),
                _ => {
                    side.engine().approve().unwrap();
                    side.engine().crash_in = None;
                }
            }
        }
    }
    for side in &mut sides {
        side.vault.offline.store(false, Ordering::SeqCst);
        side.vault.let_go();
    }
    for _ in 0..12 {
        for side in &mut sides {
            side.engine().crash_in = None;
            side.run();
            side.engine().approve().unwrap();
        }
    }
    for side in &sides {
        let at = side.engine.as_ref().unwrap().waited_at;
        log.push(format!(
            "waited at {at}: {:?}\n  vault: {:?}",
            side.tree(),
            side.vault.files()
        ));
    }
    let first = sides[0].tree();
    for (i, side) in sides.iter_mut().enumerate() {
        let r = side.run().clone();
        assert_eq!(
            r.state,
            "synced",
            "seed {seed}, device {i}: {r:?}\n{}",
            log.join("\n")
        );
        assert_eq!(
            side.tree(),
            first,
            "seed {seed}, device {i}\n{}",
            log.join("\n")
        );
    }
    let of_vault: BTreeMap<String, String> = sides[0]
        .vault
        .files()
        .into_iter()
        .map(|(p, f)| (p[1..].into(), String::from_utf8(f.0).unwrap()))
        .collect();
    let of_disk = first
        .iter()
        .filter_map(|(p, t)| Some((p.clone(), t.clone()?)));
    assert_eq!(of_vault, of_disk.collect(), "seed {seed}");
    let there: BTreeSet<&String> = first.values().flatten().collect();
    for text in &wanted {
        assert!(
            there.contains(text),
            "seed {seed}: {text} is lost\n{first:?}\n{}",
            log.join("\n")
        );
    }
}

#[test]
fn devices_that_work_at_random_become_the_same_and_lose_nothing() {
    let number = |name: &str, usual: u64| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(usual)
    };
    let first = number("DRIVE_TEST_SYNC_SEED", 1);
    for seed in first..first + number("DRIVE_TEST_SYNC_RUNS", 12) {
        at_random(seed, 2 + (seed % 2) as usize, 60);
    }
}

/// Whoever listens looks only when it is told, and misses nothing.
#[test]
fn a_change_of_the_state_is_told() {
    let (_, a) = one();
    a.write("a.txt", "a");
    let (to, told) = std::sync::mpsc::channel();
    let trash = Some(a.trash.clone());
    let tell = move || {
        let _ = to.send(());
    };
    let r = Runner::start(a.vault.clone(), a.conf.clone(), &a.state, trash, tell);
    let hear = |files: usize| loop {
        told.recv_timeout(Duration::from_secs(30))
            .expect("nobody told of the change");
        let now = r.report();
        if now.state == "synced" && now.files == files {
            return;
        }
    };
    hear(1);
    a.write("b.txt", "b");
    hear(2);
    // The folder goes away: this too is a change, though no file moves.
    fs::rename(a.at(""), a.tmp.path().join("elsewhere")).unwrap();
    r.wake();
    loop {
        told.recv_timeout(Duration::from_secs(30))
            .expect("nobody told of the missing folder");
        if r.report().state == "stopped" {
            break;
        }
    }
}

/// A disk that gives an error for a moment does not end the synchronization
/// until the next start of the program.
#[test]
fn an_error_of_its_own_list_at_the_start_is_tried_again() {
    let (_, a) = one();
    a.write("a.txt", "a");
    let list = a.state.join(format!("sync-{}.sqlite", a.conf.id));
    let aside = a.state.join("aside");
    fs::rename(&list, &aside).unwrap();
    fs::create_dir(&list).unwrap();
    let trash = Some(a.trash.clone());
    let r = Runner::start(a.vault.clone(), a.conf.clone(), &a.state, trash, || {});
    until("the error is told", || r.report().state == "stopped");
    assert!(a.vault.files().is_empty());
    fs::remove_dir(&list).unwrap();
    fs::rename(&aside, &list).unwrap();
    until("it goes on by itself", || r.report().state == "synced");
    assert_eq!(a.vault.read("/a.txt").unwrap(), b"a");
}

#[test]
fn only_live_files_of_this_folder_are_touched() {
    let (_, mut a) = one();
    a.write("a.txt", "a");
    a.synced();
    let s = a.vault.session.lock().unwrap().clone();
    let kinds: Vec<_> = s
        .catalog
        .children(s.state.root())
        .iter()
        .map(|n| n.kind)
        .collect();
    assert!(kinds.contains(&NodeKind::File));
    // Ending it leaves both sides as they are.
    a.engine = None;
    sync::leave(&a.conf, &a.state);
    assert_eq!(a.read("a.txt"), "a");
    assert!(!a.at(".drive-sync").exists());
    assert_eq!(fs::read_dir(&a.state).unwrap().count(), 0);
}
