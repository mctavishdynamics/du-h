//! What the file list holds: the folder or the matches of a search, the
//! changes that show before they are saved, the order, and the selection.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::ui::text;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum By {
    Name,
    Size,
    Time,
}

/// A change that shows at once, while the daemon saves it.
pub enum Change {
    Add { folder: String, id: String, name: String },
    Rename { id: String, name: String },
    /// Gone from the list, except from the folder that they went to.
    Hide { ids: Vec<String>, to: Option<String> },
}

struct Edit {
    number: usize,
    change: Change,
    /// Saved or refused: the next reading of the list replaces it.
    done: bool,
}

pub fn key(e: &Value) -> String {
    format!("{}/{}", text(e, "id"), text(e, "version"))
}

pub fn is_folder(e: &Value) -> bool {
    e["kind"] == "folder"
}

/// A file on its way into this folder, which the vault does not hold yet.
pub fn is_job(e: &Value) -> bool {
    e["kind"] == "job"
}

pub struct List {
    /// The folder that is open; empty for the top until it was read.
    pub folder: String,
    /// What the daemon said of it, null until then.
    pub listing: Value,
    /// Why it could not be read.
    pub failed: String,
    pub found: Option<Value>,
    /// The order that a heading gave to the matches.
    found_sort: Option<(By, bool)>,
    /// The uploads that have not ended well, of every folder.
    coming: Vec<Value>,
    /// The uploads that ended, or failed before a later one of the same file.
    /// Their rows stay while the pointer is there.
    arrived: Vec<Value>,
    /// The pointer is over the list, and aims at a row.
    pointed: bool,
    /// Where rows keep their places until the pointer leaves.
    held: Option<String>,
    /// The uploads whose rows their files took meanwhile.
    filled: HashSet<String>,
    /// What was typed to go to a name, and when.
    typed: String,
    typed_at: Option<Instant>,
    /// The rows as they show; see `arrange`.
    pub rows: Vec<Value>,
    edits: Vec<Edit>,
    edit_count: usize,
    pub sort: (By, bool),
    pub facts: HashMap<String, Value>,
    pub asked: HashSet<String>,
    pub selected: HashSet<String>,
    pub cursor: usize,
    anchor: usize,
    /// The row to select as soon as it is there, after Back.
    pub wanted: Option<String>,
    /// The first row is to be selected as soon as there are some.
    first: bool,
    /// The row that the keyboard was on when this folder was left.
    pub resume: Option<String>,
}

impl Default for List {
    fn default() -> Self {
        Self {
            folder: String::new(),
            listing: Value::Null,
            failed: String::new(),
            found: None,
            found_sort: None,
            coming: Vec::new(),
            arrived: Vec::new(),
            pointed: false,
            held: None,
            filled: HashSet::new(),
            typed: String::new(),
            typed_at: None,
            rows: Vec::new(),
            edits: Vec::new(),
            edit_count: 0,
            sort: (By::Name, false),
            facts: HashMap::new(),
            asked: HashSet::new(),
            selected: HashSet::new(),
            cursor: 0,
            anchor: 0,
            wanted: None,
            first: false,
            resume: None,
        }
    }
}

/// Names in the order that people expect: without case, numbers by value.
pub fn natural(name: &str) -> Vec<(u8, u64, String)> {
    let mut out: Vec<(u8, u64, String)> = Vec::new();
    for c in name.to_lowercase().chars() {
        match (c.to_digit(10), out.last_mut()) {
            (Some(d), Some((0, n, _))) => *n = n.saturating_mul(10).saturating_add(d as u64),
            (Some(d), _) => out.push((0, d as u64, String::new())),
            (None, Some((1, _, t))) => t.push(c),
            (None, _) => out.push((1, 0, c.to_string())),
        }
    }
    out
}

/// Puts items in this order, the folders first.
pub fn order(rows: &mut [Value], (by, down): (By, bool), facts: &HashMap<String, Value>) {
    let fact = |e: &Value| {
        let f = facts.get(&key(e));
        f.and_then(|f| f[if by == By::Size { "size" } else { "mtimeMs" }].as_i64()).unwrap_or(-1)
    };
    rows.sort_by_cached_key(|e| natural(text(e, "name")));
    if by != By::Name {
        rows.sort_by_cached_key(fact);
    }
    if down {
        rows.reverse();
    }
    rows.sort_by_key(|e| !is_folder(e));
}

impl List {
    /// Another folder: nothing of the one before stays, not even until the
    /// answer comes.
    pub fn open(&mut self, id: &str) {
        self.folder = id.to_string();
        self.listing = Value::Null;
        self.failed.clear();
        self.leave_search();
        self.selected.clear();
        self.first = false;
        self.resume = None;
        self.wanted = None;
        (self.cursor, self.anchor) = (0, 0);
        self.arrange();
    }

    /// True when the rows are those of the folder that is open.
    pub fn ready(&self) -> bool {
        !self.listing.is_null()
    }

    /// The answer about the folder `asked`; one about another is ignored.
    pub fn read(&mut self, asked: &str, r: Result<Value, String>) {
        if self.folder != asked {
            return;
        }
        match r {
            Ok(v) => {
                self.folder = text(&v, "id").to_string();
                self.listing = v;
                self.failed.clear();
                self.arrange();
                self.go_to_wanted();
            }
            // What was read before still shows.
            Err(e) => self.failed = e,
        }
        self.arrange();
    }

    fn go_to_wanted(&mut self) {
        let row = self.wanted.as_ref().and_then(|id| self.rows.iter().position(|e| text(e, "id") == id));
        if let Some(i) = row {
            self.wanted = None;
            self.first = false;
            self.select(i, false, false);
        } else if self.first && !self.rows.is_empty() {
            self.first = false;
            self.select(0, false, false);
        } else if self.selected.is_empty() && let Some(i) = self.resume.take().and_then(|id| self.rows.iter().position(|e| text(e, "id") == id)) {
            (self.cursor, self.anchor) = (i, i);
        }
    }

    /// Selects the first row, or does so once there is one.
    pub fn show_first(&mut self) {
        self.first = true;
        self.go_to_wanted();
    }

    /// Selects this item, or does so once it is there.
    pub fn show(&mut self, id: &str) {
        self.wanted = Some(id.to_string());
        self.go_to_wanted();
    }

    /// The query changed, so what was selected may be out of view.
    pub fn search_changes(&mut self) {
        if self.found.is_none() {
            self.cursor = 0;
        }
        self.selected.clear();
    }

    pub fn leave_search(&mut self) {
        self.found_sort = None;
        if self.found.take().is_some() {
            self.selected.clear();
            self.arrange();
        }
    }

    pub fn matches(&mut self, found: Value) {
        self.found = Some(found);
        self.arrange();
        self.go_to_wanted();
    }

    /// The rows that show: the folder or the matches, with the changes that
    /// are being saved, in the chosen order.
    /// The order of what shows, if it has one of these.
    pub fn order(&self) -> Option<(By, bool)> {
        if self.found.is_some() { self.found_sort } else { Some(self.sort) }
    }

    pub fn arrange(&mut self) {
        let at = self.rows.get(self.cursor).map(|e| text(e, "id").to_string());
        let source = self.found.as_ref().unwrap_or(&self.listing);
        let mut rows = source["entries"].as_array().cloned().unwrap_or_default();
        let here = self.found.is_none().then(|| text(&self.listing, "id"));
        for e in &self.edits {
            match &e.change {
                Change::Add { folder, id, name } => {
                    if here == Some(folder) && !rows.iter().any(|r| text(r, "name") == name) {
                        rows.push(json!({"id": id, "name": name, "kind": "folder", "saving": true}));
                    }
                }
                Change::Rename { id, name } => {
                    for r in rows.iter_mut().filter(|r| text(r, "id") == id) {
                        r["name"] = json!(name);
                        r["saving"] = json!(true);
                    }
                }
                Change::Hide { ids, to } => {
                    if to.is_none() || (here.is_some() && here != to.as_deref()) {
                        rows.retain(|r| !ids.iter().any(|i| i == text(r, "id")));
                    }
                }
            }
        }
        // Matches come in an order of their own until a heading sorts them.
        if let Some((by, down)) = self.order() {
            order(&mut rows, (by, down), &self.facts);
            if self.ready() && self.found.is_none() {
                let folder = self.folder_path();
                let at = rows.iter().take_while(|e| is_folder(e)).count();
                let coming = self.coming.iter().filter(|j| text(j, "dest") == folder).map(|j| {
                    json!({"id": format!("job-{}", j["job"]), "name": j["name"], "kind": "job", "job": j})
                });
                rows.splice(at..at, coming);
            }
        }
        self.rows = self.keep_still(rows);
        let last = self.rows.len().saturating_sub(1);
        self.cursor = at
            .and_then(|id| self.rows.iter().position(|e| text(e, "id") == id))
            .unwrap_or(self.cursor)
            .min(last);
        self.anchor = self.anchor.min(last);
    }

    /// The pointer came over the list, or left it. True when rows move now.
    pub fn point(&mut self, on: bool) -> bool {
        self.pointed = on;
        let held = !on && self.held.take().is_some();
        if held {
            self.arrange();
        }
        held
    }

    /// While uploads end under the pointer no row moves: a file takes the
    /// row of its upload, or follows the last one. All are in order once the
    /// pointer has left.
    fn keep_still(&mut self, now: Vec<Value>) -> Vec<Value> {
        let place = format!("{} {} {:?}", self.folder, self.found.is_some(), self.order());
        let uploads = self.rows.iter().any(is_job);
        let same = self.held.as_ref().map_or(uploads, |h| *h == place);
        if !self.pointed || !same || self.found.is_some() || !self.ready() {
            self.held = None;
            self.filled.clear();
            return now;
        }
        self.held = Some(place);
        let id = |e: &Value| text(e, "id").to_string();
        let had: HashSet<String> = self.rows.iter().map(id).collect();
        let mut left: HashMap<String, Value> = now.iter().map(|e| (id(e), e.clone())).collect();
        let mut taken = HashSet::new();
        let mut rows = Vec::with_capacity(now.len());
        for e in &self.rows {
            let still = left.remove(&id(e));
            if !is_job(e) {
                rows.extend(still);
            } else {
                // The folder can be read before the list of the transfers
                // says that this one ended.
                let file = now.iter().find(|n| !is_folder(n) && !is_job(n) && !had.contains(&id(n)) && !taken.contains(&id(n)) && n["name"] == e["name"]);
                if let Some(file) = file {
                    taken.insert(id(file));
                    self.filled.insert(id(e));
                    rows.push(file.clone());
                } else if let Some(e) = still {
                    rows.push(e);
                } else if let Some(j) = self.arrived.iter().find(|j| j["job"] == e["job"]["job"]) {
                    let mut e = e.clone();
                    e["job"] = j.clone();
                    rows.push(e);
                }
            }
        }
        // A new folder or upload is the work of a person, who looks for it in
        // its place.
        for (i, e) in now.iter().enumerate() {
            if had.contains(&id(e)) || taken.contains(&id(e)) || self.filled.contains(&id(e)) {
                continue;
            }
            let before = (is_folder(e) || is_job(e))
                .then(|| now[i + 1..].iter().find_map(|n| rows.iter().position(|r| id(r) == id(n))))
                .flatten();
            rows.insert(before.unwrap_or(rows.len()), e.clone());
        }
        rows
    }

    pub fn sort_by(&mut self, by: By) {
        let first = (by, by != By::Name);
        let next = |now: (By, bool)| if now.0 == by { (by, !now.1) } else { first };
        if self.found.is_some() {
            self.found_sort = Some(self.found_sort.map_or(first, next));
        } else {
            self.sort = next(self.sort);
        }
        self.arrange();
    }

    /// Notes the transfers; those into this folder show in it. True when a
    /// row changed.
    pub fn transfers(&mut self, jobs: &[Value]) -> bool {
        let uploads = || jobs.iter().filter(|j| text(j, "direction") == "upload");
        // What a later upload of the same file did replaces an earlier failure.
        let mut last: HashMap<(&str, &str), i64> = HashMap::new();
        for j in uploads() {
            let at = last.entry((text(j, "dest"), text(j, "name"))).or_default();
            *at = (*at).max(j["job"].as_i64().unwrap_or(0));
        }
        let over = |j: &&Value| matches!(text(j, "state"), "complete" | "canceled")
            || text(j, "state") == "failed" && last[&(text(j, "dest"), text(j, "name"))] > j["job"].as_i64().unwrap_or(0);
        let coming: Vec<Value> = uploads().filter(|j| !over(j) && j["name"].is_string()).cloned().collect();
        let arrived: Vec<Value> = uploads().filter(over).cloned().collect();
        let same = arrived == self.arrived;
        self.arrived = arrived;
        if coming == self.coming && (same || self.held.is_none()) {
            return false;
        }
        self.coming = coming;
        self.arrange();
        true
    }

    /// Goes to the next name that starts with what was typed within a
    /// second. The same letter again goes on to the one after.
    pub fn type_ahead(&mut self, letter: &str, now: Instant) -> bool {
        if self.typed_at.is_none_or(|at| now.duration_since(at) > Duration::from_secs(1)) {
            self.typed.clear();
        }
        self.typed_at = Some(now);
        self.typed += &letter.to_lowercase();
        let first = self.typed.chars().next();
        let same = self.typed.chars().all(|c| Some(c) == first);
        let want: String = if same { first.into_iter().collect() } else { self.typed.clone() };
        let n = self.rows.len();
        // The first letter leaves the present row, the ones after may stay.
        let from = if same && !self.selected.is_empty() { self.cursor + 1 } else { self.cursor };
        let hit = (0..n).map(|i| (from + i) % n).find(|i| text(&self.rows[*i], "name").to_lowercase().starts_with(&want));
        if let Some(i) = hit {
            self.select(i, false, false);
        }
        hit.is_some()
    }

    /// Whether letters are being typed now, so that a space is one of them.
    pub fn is_typing(&self, now: Instant) -> bool {
        self.typed_at.is_some_and(|at| now.duration_since(at) <= Duration::from_secs(1))
    }

    /// Shows a change before it is saved; `edit_ended` takes its number.
    pub fn edit(&mut self, change: Change) -> usize {
        self.edit_count += 1;
        self.edits.push(Edit { number: self.edit_count, change, done: false });
        self.selected.clear();
        self.arrange();
        self.edit_count
    }

    pub fn edit_ended(&mut self, number: usize) {
        for e in self.edits.iter_mut().filter(|e| e.number == number) {
            e.done = true;
        }
    }

    /// The saved changes that a reading of the list from now on contains.
    pub fn saved_edits(&self) -> Vec<usize> {
        self.edits.iter().filter(|e| e.done).map(|e| e.number).collect()
    }

    pub fn drop_edits(&mut self, saved: &[usize]) {
        self.edits.retain(|e| !saved.contains(&e.number));
    }

    // -- the selection ------------------------------------------------------------

    /// The selected items that are in view; no action reaches others.
    pub fn picked(&self) -> Vec<Value> {
        self.rows.iter().filter(|e| !is_job(e) && self.selected.contains(text(e, "id"))).cloned().collect()
    }

    /// The selected transfers, which are not in the vault yet.
    pub fn picked_jobs(&self) -> Vec<&Value> {
        self.rows.iter().filter(|e| is_job(e) && self.selected.contains(text(e, "id"))).map(|e| &e["job"]).collect()
    }

    /// The folder that holds all of these, if one does.
    pub fn parent_of(&self, items: &[Value]) -> Option<String> {
        let parent = |e: &Value| e["parent"].as_str().unwrap_or(&self.folder).to_string();
        let first = parent(items.first()?);
        items.iter().all(|e| parent(e) == first).then_some(first)
    }

    pub fn select(&mut self, i: usize, extend: bool, toggle: bool) {
        let Some(id) = self.rows.get(i).map(|e| text(e, "id").to_string()) else { return };
        if extend {
            let (a, b) = (self.anchor.min(i), self.anchor.max(i));
            self.selected = self.rows[a..=b].iter().map(|e| text(e, "id").to_string()).collect();
        } else if toggle {
            if !self.selected.remove(&id) {
                self.selected.insert(id);
            }
            self.anchor = i;
        } else {
            self.selected = HashSet::from([id]);
            self.anchor = i;
        }
        self.cursor = i;
    }

    pub fn select_all(&mut self) {
        self.selected = self.rows.iter().map(|e| text(e, "id").to_string()).collect();
    }

    /// Where a key goes when `across` items stand beside each other; none
    /// when it is not a key that moves. The first one selects the row under
    /// the cursor and does not pass it by.
    pub fn step(&self, key: &str, across: usize, grid: bool) -> Option<usize> {
        let at = self.cursor;
        let to = match key {
            "down" => at + across,
            "up" => at.checked_sub(across).unwrap_or(at),
            "right" if grid => at + 1,
            "left" if grid => at.saturating_sub(1),
            "home" => return Some(0),
            "end" => usize::MAX,
            "pagedown" => at + 15,
            "pageup" => at.saturating_sub(15),
            _ => return None,
        };
        let arrow = matches!(key, "down" | "up" | "left" | "right");
        Some(if arrow && self.selected.is_empty() { at } else { to.min(self.rows.len().saturating_sub(1)) })
    }

    // -- paths ----------------------------------------------------------------------

    pub fn folder_path(&self) -> String {
        let parts: Vec<&str> = self.listing["path"].as_array().map(|a| a.iter().map(|c| text(c, "name")).collect()).unwrap_or_default();
        format!("/{}", parts.join("/"))
    }

    /// The vault path of an entry, for the operations of the daemon.
    pub fn path_of(&self, e: &Value) -> String {
        if let Some(p) = e["path"].as_str() {
            return p.to_string();
        }
        let (base, name) = (self.folder_path(), text(e, "name"));
        if base == "/" { format!("/{name}") } else { format!("{base}/{name}") }
    }
}

/// The folders of the vault, with the way from each to those in it.
#[derive(Default, Debug, PartialEq)]
pub struct Folders {
    all: Vec<Value>,
    kids: HashMap<String, Vec<usize>>,
    at: HashMap<String, usize>,
}

impl Folders {
    pub fn new(all: Vec<Value>) -> Self {
        let mut kids: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, f) in all.iter().enumerate() {
            kids.entry(text(f, "parent").to_string()).or_default().push(i);
        }
        let at = all.iter().enumerate().map(|(i, f)| (text(f, "id").to_string(), i)).collect();
        Self { all, kids, at }
    }

    /// The folders below `top` in the order of the tree, each with its depth
    /// and whether it holds others. `open` says which show what they hold.
    pub fn below(&self, top: &str, open: impl Fn(&str) -> bool) -> Vec<(&Value, usize, bool)> {
        let mut out = Vec::new();
        let kids = |id: &str| self.kids.get(id).map(Vec::as_slice).unwrap_or_default();
        let mut work: Vec<(usize, usize)> = kids(top).iter().rev().map(|i| (*i, 0)).collect();
        while let Some((i, depth)) = work.pop() {
            let (f, id) = (&self.all[i], text(&self.all[i], "id"));
            let has = !kids(id).is_empty();
            out.push((f, depth, has));
            if has && open(id) {
                work.extend(kids(id).iter().rev().map(|i| (*i, depth + 1)));
            }
        }
        out
    }

    /// The folders right in this one.
    pub fn kids_of(&self, id: &str) -> Vec<&Value> {
        self.kids.get(id).into_iter().flatten().map(|i| &self.all[*i]).collect()
    }

    /// The names and identifiers from below the top to this folder.
    pub fn path(&self, id: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut at = id;
        while let Some(f) = self.at.get(at).map(|i| &self.all[*i]) {
            if text(f, "parent").is_empty() || out.len() > self.all.len() {
                break;
            }
            out.push((text(f, "name").to_string(), at.to_string()));
            at = text(f, "parent");
        }
        out.reverse();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, kind: &str) -> Value {
        json!({"id": id, "name": id, "kind": kind, "version": "v"})
    }

    fn folder(id: &str, names: &[&str]) -> Value {
        json!({"id": id, "path": [], "entries": names.iter().map(|n| entry(n, if n.starts_with('d') { "folder" } else { "file" })).collect::<Vec<_>>()})
    }

    fn list(names: &[&str]) -> List {
        let mut l = List::default();
        l.read("", Ok(folder("top", names)));
        l
    }

    fn names(l: &List) -> Vec<&str> {
        l.rows.iter().map(|e| text(e, "name")).collect()
    }

    #[test]
    fn folders_come_first_and_numbers_count() {
        let mut l = list(&["file 10", "File 9", "dir"]);
        assert_eq!(names(&l), ["dir", "File 9", "file 10"]);
        l.facts.insert("File 9/v".into(), json!({"size": 1}));
        l.facts.insert("file 10/v".into(), json!({"size": 2}));
        l.sort_by(By::Size);
        assert_eq!(names(&l), ["dir", "file 10", "File 9"]);
        l.sort_by(By::Size);
        assert_eq!(names(&l), ["dir", "File 9", "file 10"]);
    }

    #[test]
    fn no_row_moves_under_the_pointer_when_uploads_end() {
        let mut l = list(&["d", "b", "m"]);
        let job = |n: i64, name: &str, state: &str| json!({"job": n, "name": name, "state": state, "direction": "upload", "dest": "/"});
        l.transfers(&[job(1, "z", "transferring"), job(2, "a", "transferring")]);
        assert_eq!(names(&l), ["d", "z", "a", "b", "m"]);
        l.point(true);
        // The row waits for the file, and then is the file.
        l.transfers(&[job(1, "z", "complete"), job(2, "a", "transferring")]);
        assert_eq!(names(&l), ["d", "z", "a", "b", "m"]);
        l.read("top", Ok(folder("top", &["d", "b", "m", "z"])));
        assert_eq!(names(&l), ["d", "z", "a", "b", "m"]);
        assert!(!is_job(&l.rows[1]) && is_job(&l.rows[2]));
        // A file of another device follows; a folder has its place.
        l.transfers(&[job(2, "a", "complete")]);
        l.read("top", Ok(folder("top", &["d", "d2", "b", "m", "z", "a", "c"])));
        assert_eq!(names(&l), ["d", "z", "d2", "a", "b", "m", "c"]);
        assert!(l.point(false));
        assert_eq!(names(&l), ["d", "d2", "a", "b", "c", "m", "z"]);
        // The folder can be read first.
        l.transfers(&[job(3, "k", "transferring")]);
        l.point(true);
        l.read("top", Ok(folder("top", &["a", "k", "z"])));
        assert_eq!(names(&l), ["k", "a", "z"]);
        l.arrange();
        assert_eq!(names(&l), ["k", "a", "z"]);
        l.transfers(&[job(3, "k", "complete")]);
        assert_eq!(names(&l), ["k", "a", "z"]);
        l.point(false);
        assert_eq!(names(&l), ["a", "k", "z"]);
        // Without uploads, every row has its place at once.
        l.point(true);
        l.read("top", Ok(folder("top", &["b", "a"])));
        assert_eq!(names(&l), ["a", "b"]);
    }

    #[test]
    fn an_action_reaches_only_what_is_in_view() {
        let mut l = list(&["a", "b"]);
        l.search_changes();
        l.matches(json!({"entries": [{"id": "far", "name": "far", "parent": "x", "path": "/x/far"}]}));
        l.select(0, false, false);
        assert_eq!(l.picked().len(), 1);
        assert_eq!(l.parent_of(&l.picked()).as_deref(), Some("x"));
        l.leave_search();
        assert!(l.selected.is_empty());
        l.select(1, false, true);
        assert_eq!(l.picked().iter().map(|e| text(e, "id")).collect::<Vec<_>>(), ["b"]);
        assert_eq!(l.selected.len(), 1);
        // Another query, too, takes the selection away.
        l.search_changes();
        assert!(l.selected.is_empty());
    }

    #[test]
    fn an_opened_folder_shows_nothing_of_the_one_before() {
        let mut l = list(&["a"]);
        l.open("other");
        assert!(!l.ready() && l.rows.is_empty());
        // The late answer about the folder before is not of this one.
        l.read("top", Ok(folder("top", &["a"])));
        assert!(!l.ready());
        l.read("other", Err("away".into()));
        assert_eq!((l.ready(), l.failed.as_str()), (false, "away"));
        l.read("other", Ok(folder("other", &["b"])));
        assert_eq!((names(&l), l.failed.as_str()), (vec!["b"], ""));
        // A later failure keeps the rows.
        l.read("other", Err("away".into()));
        assert_eq!(names(&l), ["b"]);
    }

    #[test]
    fn a_change_shows_until_a_reading_contains_it() {
        let mut l = list(&["a", "b"]);
        let n = l.edit(Change::Hide { ids: vec!["a".into()], to: None });
        assert_eq!(names(&l), ["b"]);
        // A reading that began before the change was saved keeps it hidden.
        let early = l.saved_edits();
        l.edit_ended(n);
        l.drop_edits(&early);
        l.read("top", Ok(folder("top", &["a", "b"])));
        assert_eq!(names(&l), ["b"]);
        l.drop_edits(&l.saved_edits());
        l.read("top", Ok(folder("top", &["b", "c"])));
        assert_eq!(names(&l), ["b", "c"]);
    }

    #[test]
    fn the_first_arrow_selects_the_row_under_the_cursor() {
        let mut l = list(&["a", "b", "c"]);
        let press = |l: &mut List, key: &str, extend| {
            let to = l.step(key, 1, false).unwrap();
            l.select(to, extend, false);
            l.picked().iter().map(|e| text(e, "id").to_string()).collect::<String>()
        };
        assert_eq!(press(&mut l, "down", false), "a");
        assert_eq!(press(&mut l, "down", false), "b");
        assert_eq!(press(&mut l, "down", true), "bc");
        assert_eq!(press(&mut l, "down", false), "c");
        assert_eq!(press(&mut l, "home", false), "a");
        assert_eq!(l.step("right", 1, false), None);
        assert_eq!(l.step("end", 1, false), Some(2));
    }

    #[test]
    fn letters_go_to_a_name() {
        let mut l = list(&["alpha.txt", "beta.txt", "gamma.txt", "garden.txt"]);
        let now = Instant::now();
        let at = |l: &List| text(&l.rows[l.cursor], "name").to_string();
        assert!(l.type_ahead("g", now));
        assert!(l.type_ahead("a", now));
        assert_eq!(at(&l), "gamma.txt");
        assert!(l.type_ahead("r", now) && l.is_typing(now));
        assert_eq!(at(&l), "garden.txt");
        // After a second it is a new word; the same letter goes round.
        let later = now + Duration::from_secs(2);
        assert!(!l.is_typing(later));
        l.type_ahead("G", later);
        assert_eq!(at(&l), "gamma.txt");
        l.type_ahead("g", later);
        assert_eq!(at(&l), "garden.txt");
        assert!(!l.type_ahead("x", later + Duration::from_secs(3)));
        assert_eq!(at(&l), "garden.txt");
    }

    #[test]
    fn what_is_on_its_way_shows_below_the_folders() {
        let mut l = list(&["dir", "a"]);
        let job = |n: u64, dest: &str, state: &str| json!({"job": n, "name": format!("new{n}"), "dest": dest, "state": state, "direction": "upload"});
        assert!(l.transfers(&[job(1, "/", "transferring"), job(2, "/other", "queued"), job(3, "/", "complete"), job(4, "/", "failed")]));
        assert_eq!(names(&l), ["dir", "new1", "new4", "a"]);
        l.select_all();
        assert_eq!((l.picked().len(), l.picked_jobs().len()), (2, 2));
        assert!(!l.transfers(&[job(1, "/", "transferring"), job(2, "/other", "queued"), job(4, "/", "failed")]));
        assert!(l.transfers(&[]));
        assert_eq!(names(&l), ["dir", "a"]);
    }

    #[test]
    fn the_tree_of_many_folders_is_fast() {
        let mut all = vec![json!({"id": "top", "name": "", "parent": null})];
        all.extend((0..5000).map(|n| json!({"id": format!("f{n}"), "name": format!("n{n}"), "parent": "top"})));
        all.push(json!({"id": "deep", "name": "deep", "parent": "f1"}));
        let f = Folders::new(all);
        assert_eq!(f.path("deep"), [("n1".into(), "f1".into()), ("deep".into(), "deep".into())]);
        assert!(f.path("top").is_empty());
        // The best of ten, since a loaded machine may stop any one of them.
        let once = || {
            let start = std::time::Instant::now();
            std::hint::black_box(f.below("top", |id| id == "f1"));
            start.elapsed()
        };
        let took = (0..10).map(|_| once()).min().unwrap();
        println!("5000 folders: {took:?}");
        assert!(took < std::time::Duration::from_millis(if cfg!(debug_assertions) { 20 } else { 2 }), "{took:?}");
        let rows = f.below("top", |id| id == "f1");
        assert_eq!(rows.len(), 5001);
        assert_eq!((rows[1].2, text(rows[2].0, "id"), rows[2].1), (true, "deep", 1));
    }
}
