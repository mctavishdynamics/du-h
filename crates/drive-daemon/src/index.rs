//! The content index on this device: the fragments that the devices of the
//! vault extracted, opened in memory for the search. The sealed records stay
//! on this disk as they came, and each is checked again whenever it is
//! opened. Everything here runs beside the search, which uses the former
//! index until the new one is there.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_archive::catalog::VersionEntry;
use drive_archive::model::{caps, Sidecar};
use drive_archive::Id;
use drive_client::content::{extract_for, versions, Added, ContentIndex, CONTENT_INDEX};
use drive_client::view::has_caps;
use serde_json::{json, Value};

use crate::daemon::Daemon;
use crate::paths::write_private;

/// How often a search looks for new fragments.
const LOOK_EVERY: Duration = Duration::from_secs(30);
/// While fragments are on their way.
const LOOK_SOON: Duration = Duration::from_secs(5);

/// What the index is doing, for the search view and the settings.
#[derive(Default)]
pub(crate) struct Indexing {
    /// The fragments of the disk are in memory.
    loaded: bool,
    looked: Option<Instant>,
    /// Files whose fragments may come from another device.
    incomplete: bool,
    head: u64,
    /// A rebuild runs: files done and in all.
    rebuild: Option<(usize, usize)>,
    /// The versions whose fragments a rebuild asked for.
    waiting: HashSet<Id>,
    /// Those of them that a device tried in vain.
    failed: usize,
    error: Option<String>,
}

impl Daemon {
    fn fragments(&self, vault: Id) -> PathBuf {
        self.paths.state.join("index").join(vault.hex())
    }

    /// Looks for new fragments beside everything else, when that is due.
    pub(crate) fn index_due(self: &Arc<Self>) {
        let due = {
            let i = self.indexing.lock().expect("indexing");
            let every = if i.waiting.is_empty() && !i.incomplete {
                LOOK_EVERY
            } else {
                LOOK_SOON
            };
            let head = self.last().map(|s| s.head().0).unwrap_or(i.head);
            !i.loaded || i.head != head || i.looked.is_none_or(|t| t.elapsed() > every)
        };
        if due && self.last().is_ok() {
            self.beside("index", |me| me.look_at_index(false));
        }
    }

    /// Something was published here: the next search sees it.
    pub(crate) fn index_changed(&self) {
        self.indexing.lock().expect("indexing").looked = None;
    }

    fn look_at_index(self: &Arc<Self>, rebuild: bool) {
        let r = self.read_index(rebuild);
        let incomplete = {
            let mut views = self.views.lock().expect("views");
            self.last().is_ok_and(|s| {
                let c = views.search_index(&s).coverage();
                c.content_indexed < c.content
            })
        };
        let mut i = self.indexing.lock().expect("indexing");
        i.incomplete = incomplete;
        i.looked = Some(Instant::now());
        i.rebuild = None;
        if let Err(e) = &r {
            if !self.is_locked() {
                eprintln!("content index: {e}");
            }
        }
        i.error = r.err();
    }

    /// Reads the fragments and exchanges the index when it is complete. A
    /// rebuild begins with nothing and asks for every fragment that is
    /// missing; the former index and its files stay until it is through.
    fn read_index(self: &Arc<Self>, rebuild: bool) -> Result<(), String> {
        let (vault, mut all, mut head) =
            self.reading(|s, _| Ok((s.state.vault(), versions(s), s.head().0)))?;
        let place = self.fragments(vault);
        let loaded = self.indexing.lock().expect("indexing").loaded;
        let fresh = place.with_extension("new");
        let to = if rebuild {
            let _ = fs::remove_dir_all(&fresh);
            fresh.clone()
        } else {
            place.clone()
        };
        private_dir(&to)?;
        let mut content = ContentIndex::default();
        let mut cursor = String::new();
        if !rebuild {
            cursor = fs::read_to_string(place.join("cursor")).unwrap_or_default();
            if loaded {
                content = self.views.lock().expect("views").content().clone();
            } else {
                let s = self.last()?;
                for e in fs::read_dir(&place).into_iter().flatten().flatten() {
                    if e.file_name() == "cursor" {
                        continue;
                    }
                    if self.is_locked() {
                        return Err(crate::held::LOCKED.into());
                    }
                    let record = fs::read(e.path()).unwrap_or_default();
                    // One whose signer lost its right, or that is damaged.
                    if content.add(&s, &all, &record) != Added::New {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
        let mut changed = !loaded || rebuild;
        loop {
            if crate::hook!("DRIVE_TEST_INDEX_SLOW").is_some() && rebuild {
                std::thread::sleep(Duration::from_millis(3000));
            }
            let page = self
                .device_remote()?
                .fragments(vault, &cursor)
                .map_err(|e| e.message)?;
            // The history after the page: it holds every version of the page.
            let s = if page.sidecars.is_empty() {
                self.last()?
            } else {
                self.reading(|s, _| {
                    (all, head) = (versions(s), s.head().0);
                    Ok(())
                })?;
                self.last()?
            };
            for r in &page.sidecars {
                if content.add(&s, &all, &r.record) == Added::New {
                    changed = true;
                    let of = Sidecar::open(&r.record).map_err(|e| e.message)?;
                    write_private(&to.join(of.sidecar.source_version.hex()), &r.record)?;
                }
            }
            if rebuild {
                let mut i = self.indexing.lock().expect("indexing");
                let total = i.rebuild.map_or(0, |r| r.1);
                i.rebuild = Some((content.len().min(total), total));
            }
            if page.next == cursor || page.next.is_empty() {
                break;
            }
            cursor = page.next;
            write_private(&to.join("cursor"), cursor.as_bytes())?;
            if !page.more {
                break;
            }
        }
        let before = content.len();
        content.retain(&all);
        changed |= before != content.len();
        for e in fs::read_dir(&to).into_iter().flatten().flatten() {
            let name = e.file_name();
            let id = name.to_str().and_then(|n| Id::parse_hex(n).ok());
            if name != "cursor" && id.is_none_or(|id| !all.contains_key(&id)) {
                let _ = fs::remove_file(e.path());
            }
        }
        if rebuild {
            let _ = fs::remove_dir_all(&place);
            fs::rename(&fresh, &place).map_err(|e| e.to_string())?;
        }
        if changed {
            // In this order a lock that comes now still drops what this keeps.
            let mut views = self.views.lock().expect("views");
            self.last()?;
            views.set_content(content.clone());
        }
        {
            let mut i = self.indexing.lock().expect("indexing");
            // A lock that comes now drops what this says.
            let s = self.last()?;
            i.loaded = true;
            i.head = head;
            i.waiting
                .retain(|v| all.get(v).is_some_and(|v| content.of(&s, v).is_none()));
        }
        if rebuild {
            self.ask_for_fragments(&content)?;
        }
        Ok(())
    }

    /// Asks for the fragments that no device made yet, and makes them here
    /// when this device can.
    fn ask_for_fragments(self: &Arc<Self>, content: &ContentIndex) -> Result<(), String> {
        let missing: Vec<VersionEntry> = {
            let s = self.last()?;
            if !has_caps(&s, caps::CONTRIBUTE) {
                return Ok(());
            }
            let live = s.catalog.nodes.values().filter(|n| {
                !n.purged
                    && !n.is_system()
                    && !s.catalog.in_trash(n.id)
                    && extract_for(&n.name).is_some()
            });
            live.filter_map(|n| n.current_version())
                .filter(|v| content.of(&s, v).is_none())
                .cloned()
                .collect()
        };
        let mut failed = 0;
        for v in &missing {
            let job = self.reading(|s, remote| {
                remote
                    .request_derivatives(s, v, CONTENT_INDEX)
                    .map_err(|e| e.message)
            })?;
            let mut i = self.indexing.lock().expect("indexing");
            if job.state == "failed" {
                failed += 1;
            } else {
                i.waiting.insert(v.version_id);
            }
            i.failed = failed;
        }
        if !missing.is_empty() && crate::media::media_enabled() {
            self.catching_up.store(true, Ordering::SeqCst);
            *self.own_work.lock().expect("own work") = Instant::now();
            self.wake();
        }
        Ok(())
    }

    /// Builds the content index again from the fragments of all devices, and
    /// asks for those that are missing. It returns at once.
    pub fn rebuild_index(self: &Arc<Self>) -> Result<Value, String> {
        let total = {
            // The session first, so that a locked device says so.
            let s = self.last()?;
            let mut views = self.views.lock().expect("views");
            views.search_index(&s).coverage().content
        };
        {
            let mut i = self.indexing.lock().expect("indexing");
            if i.rebuild.is_some() {
                drop(i);
                return self.index_state();
            }
            i.rebuild = Some((0, total));
            i.waiting.clear();
            i.failed = 0;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            // A look for new fragments that runs now ends first.
            let end = Instant::now() + Duration::from_secs(600);
            while !me.beside("index", |me| me.look_at_index(true)) {
                if Instant::now() > end {
                    me.indexing.lock().expect("indexing").rebuild = None;
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        self.index_state()
    }

    /// What the index holds and what it is doing.
    pub fn index_state(self: &Arc<Self>) -> Result<Value, String> {
        self.index_due();
        let c = {
            let mut views = self.views.lock().expect("views");
            let s = self.last()?;
            views.search_index(&s).coverage()
        };
        let mut v = json!({ "coverage": drive_client::view::coverage(&c) });
        v["index"] = self.indexing();
        Ok(v)
    }

    /// The part of an answer that says whether the index is being built.
    pub(crate) fn indexing(&self) -> Value {
        let busy = self.beside.lock().expect("beside").contains("index");
        let i = self.indexing.lock().expect("indexing");
        let working =
            self.catching_up.load(Ordering::SeqCst) || self.working.load(Ordering::SeqCst);
        json!({
            // Files that this device still reads from the storage.
            "reading": busy || !i.loaded,
            "rebuilding": i.rebuild.is_some() || (!i.waiting.is_empty() && working),
            "done": i.rebuild.map(|r| r.0),
            "total": i.rebuild.map(|r| r.1),
            // Asked of a device and not there yet, and tried in vain.
            "waiting": i.waiting.len(),
            "failed": i.failed,
            "error": i.error,
        })
    }

    /// Waits a moment for fragments that are being read, for an answer that
    /// nobody asks for again.
    pub(crate) fn index_settles(self: &Arc<Self>, most: Duration) {
        self.index_due();
        let end = Instant::now() + most;
        while Instant::now() < end && self.beside.lock().expect("beside").contains("index") {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn private_dir(dir: &std::path::Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))
}
