//! The dialogs, one at a time. Each has a number, an error and a busy mark
//! of its own, so that an answer reaches only the dialog that asked. What
//! needs attention while another is open waits for its turn.

use std::collections::VecDeque;
use std::path::PathBuf;

use serde_json::Value;

/// An incoming file whose name is taken in the folder `dest`.
#[derive(Clone, Debug, PartialEq)]
pub struct Clash {
    pub path: PathBuf,
    pub dest: String,
    pub existing: String,
    pub same: bool,
    pub folder: bool,
    /// Size and time of what is there and of what comes in.
    pub facts: [String; 2],
}

#[derive(Debug, PartialEq)]
pub enum Modal {
    /// `items` are what moves, by identifier and name; `from` is the folder
    /// that holds all of them, if one does. `way` leads from the vault to
    /// the chosen folder, and `shown` are the folders that the filter leaves.
    /// With `job` it is an upload that needs another folder: its number and
    /// its name.
    Move { items: Vec<(String, String)>, from: Option<String>, tree: super::list::Folders, way: Vec<String>, shown: Option<Vec<String>>, job: Option<(i64, String)> },
    Versions { id: String, name: String, list: Vec<Value> },
    /// The storage for the new files of a folder: `now` is what holds, and
    /// `to` what is chosen here, none to follow the folder above.
    Place { id: String, name: String, now: Value, to: Option<String> },
    /// `problems` are the items of the same upload that cannot be sent.
    Clashes { list: Vec<Clash>, all: bool, problems: Vec<String> },
    /// `request` deletes what `title` and `about` name.
    Purge { request: Value, title: String, about: String, done: String },
    /// What a cleanup would delete, before it does.
    Cleanup(Value),
    /// Some items of a move have a name that the folder has already.
    Taken { items: Vec<(String, String)>, from: Option<String>, to: String, taken: Vec<(String, String)> },
    /// An item of the trash cannot simply go back: its name is taken, or
    /// the folder is `gone` that held it. `with` is what was chosen so far.
    Back { ids: Vec<String>, name: String, with: Value, gone: bool },
    /// The kit of a new vault, which the owner opens again from where it
    /// was saved. `ring` says why the keyring does not unlock.
    Prove { kit: PathBuf, pass: Quiet, ring: Option<String> },
    /// `known` is the name of an enrolled device that asks to own the
    /// vault; `owner` is the choice of full access, where the request asks.
    /// `person` is who asks to join a shared folder: name and role.
    Approve { request: String, asks: Vec<String>, known: Option<String>, owner: Option<bool>, person: Option<(String, String)> },
    Revoke { device: String, label: String },
    /// The limits of a worker: which kinds of work it takes; the fields hold
    /// the rest.
    WorkerLimits { device: String, label: String, kinds: [bool; 3] },
    /// The storage or the closure of the account.
    Own(super::account::Own),
    AddAccess,
    /// A file that the server downloads into `folder`; `found` is what the
    /// server saw at the link.
    /// With `zip`, the id and the name of a ZIP file of the vault, there is
    /// no link.
    Link { zip: Option<(String, String)>, found: Option<Value>, folder: String, unzip: bool },
    AddSync,
    /// A new unlock passphrase.
    Passphrase,
    /// Whether the server may convert one video, to so many lines.
    Lend { path: String, lines: u64 },
    /// A lock would stop work that goes on.
    Lock,
    /// The unlock passphrase is forgotten.
    Forgot,
    Limits,
    /// How many earlier versions stay: all, last or days. `shown` is what
    /// the rule would take, once that was looked at.
    VersionLimit { keep: String, shown: Option<Value> },
    Keys,
    /// A new recovery kit in place of a lost one.
    NewKit,
    /// The chosen kit has a passphrase of its own.
    KitPass { use_: KitUse, path: PathBuf },
    /// This device waits to become an owner device.
    AskOwner { request: String, code: String, expires: i64 },
    /// The words that confirm a decision about the history. `lost` is an
    /// end that only another device saw.
    Decide { keep: Value, lost: Value, confirm: String, gone: String },
    /// Another device warns about the history: its end, as it shows it.
    LostEnd,
    /// Another server, or a vault that was set aside.
    Leave { to: Option<Value> },
    Note { title: String, lines: Vec<String> },
    /// A new shared folder; `from` is the folder of the own vault that it
    /// takes in, by identifier and name. `pass` asks for the passphrase.
    NewShare { from: Option<(String, String)>, pass: bool },
    /// `offers` are the folders of the account that are not here yet.
    JoinShare { offers: Vec<Value>, pass: bool },
    /// A shared folder that is not open: the code to tell, or why.
    ShareState { vault: String },
    Invite { role: &'static str },
    /// The code of an invitation, which shows only once.
    Invited { name: String, code: String, service: String, expires: i64 },
    Sure(super::shares::Sure),
    /// Who can read what is put into a shared folder, before the upload.
    Told { vault: String, chosen: Vec<PathBuf>, folder: String },
    /// The vault that the items go to; none is the own one.
    ToVault { ids: Vec<String>, to: Vec<(Option<String>, String)>, copy: bool },
    /// Who gains access by a move, before it starts.
    Audience { request: Value, plan: Value },
}

/// A passphrase that no debug output shows.
#[derive(Clone, PartialEq)]
pub struct Quiet(pub Option<String>);

impl std::fmt::Debug for Quiet {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("(not shown)")
    }
}

/// What a kit file is opened for.
#[derive(Clone, Debug, PartialEq)]
pub enum KitUse {
    Test,
    Renew(PathBuf),
    Finish,
    /// A recovery drill through the read path of this name.
    Drill(String),
}

impl Modal {
    /// What has to be said after an upload; nothing when all went well.
    pub fn after_upload(list: Vec<Clash>, problems: Vec<String>) -> Option<Self> {
        if !list.is_empty() {
            Some(Modal::Clashes { list, all: false, problems })
        } else if !problems.is_empty() {
            Some(Modal::Note { title: "Some items were not uploaded".into(), lines: problems })
        } else {
            None
        }
    }

    /// The rows that the arrow keys go through.
    fn rows(&self) -> usize {
        match self {
            Modal::Move { shown, .. } => shown.as_ref().map_or(0, Vec::len),
            Modal::Versions { list, .. } => list.len(),
            _ => 0,
        }
    }
}

#[derive(Debug)]
pub struct Open {
    pub number: u64,
    pub modal: Modal,
    pub error: String,
    pub busy: bool,
    /// The row under the keyboard, where the dialog is a list.
    pub on: usize,
}

#[derive(Default)]
pub struct Dialogs {
    open: Option<Open>,
    waiting: VecDeque<Modal>,
    count: u64,
}

impl Dialogs {
    /// The only way to a dialog: it opens now, or after those before it.
    pub fn show(&mut self, modal: Modal) {
        self.waiting.push_back(modal);
        self.next();
    }

    fn next(&mut self) {
        if self.open.is_none()
            && let Some(modal) = self.waiting.pop_front()
        {
            self.count += 1;
            self.open = Some(Open { number: self.count, modal, error: String::new(), busy: false, on: 0 });
        }
    }

    pub fn open(&self) -> Option<&Open> {
        self.open.as_ref()
    }

    pub fn open_mut(&mut self) -> Option<&mut Open> {
        self.open.as_mut()
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn number(&self) -> Option<u64> {
        self.open.as_ref().map(|o| o.number)
    }

    fn mine(&mut self, number: u64) -> Option<&mut Open> {
        self.open.as_mut().filter(|o| o.number == number)
    }

    /// Marks the dialog `number` as waiting for an answer.
    pub fn work(&mut self, number: u64) {
        if let Some(o) = self.mine(number) {
            o.busy = true;
            o.error.clear();
        }
    }

    /// Says why in the dialog `number`; false when it is no longer open.
    pub fn fail(&mut self, number: u64, why: String) -> bool {
        let Some(o) = self.mine(number) else { return false };
        o.busy = false;
        o.error = why;
        true
    }

    /// Closes the dialog `number` and nothing else.
    pub fn close(&mut self, number: u64) {
        if self.mine(number).is_some() {
            self.open = None;
            self.next();
        }
    }

    /// Takes the dialog `number` away, to show it again later.
    pub fn take(&mut self, number: u64) -> Option<Modal> {
        self.mine(number)?;
        let modal = self.open.take().map(|o| o.modal);
        self.next();
        modal
    }

    /// Escape and the button that says no. Uploads that were not decided
    /// are named, since nobody else would say that they are missing.
    pub fn dismiss(&mut self) {
        let Some(o) = self.open.take() else { return };
        if let Modal::Clashes { list, mut problems, .. } = o.modal {
            problems.extend(list.iter().map(|c| format!("{}: its name is taken", c.path.display())));
            self.waiting.extend(Modal::after_upload(Vec::new(), problems));
        }
        self.next();
    }

    /// Takes the collisions that this choice decides. After the last one
    /// the items that could not be sent are named.
    pub fn decide(&mut self, new_version: bool) -> Vec<Clash> {
        let Some(Open { modal: Modal::Clashes { list, all, problems }, .. }) = &mut self.open else {
            return Vec::new();
        };
        let mut now = vec![list.remove(0)];
        if *all {
            // A folder has no versions, so it is asked about by itself.
            let (go, stay): (Vec<_>, Vec<_>) = std::mem::take(list).into_iter().partition(|c| !new_version || !c.folder);
            now.extend(go);
            *list = stay;
        }
        if list.is_empty() {
            let note = Modal::after_upload(Vec::new(), std::mem::take(problems));
            self.open = None;
            self.waiting.extend(note);
            self.next();
        }
        now
    }

    /// Moves the row under the keyboard; none when there are no rows.
    pub fn step(&mut self, key: &str) -> Option<usize> {
        let o = self.open.as_mut()?;
        let last = o.modal.rows().checked_sub(1)?;
        o.on = match key {
            "down" => o.on + 1,
            "up" => o.on.saturating_sub(1),
            "pagedown" => o.on + 8,
            "pageup" => o.on.saturating_sub(8),
            "home" => 0,
            "end" => last,
            _ => return None,
        }
        .min(last);
        Some(o.on)
    }

    pub fn forget(&mut self) {
        self.open = None;
        self.waiting.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clash(name: &str) -> Clash {
        Clash { path: name.into(), dest: "f".into(), existing: name.into(), same: true, folder: false, facts: Default::default() }
    }

    fn clashes(names: &[&str], problems: &[&str]) -> Modal {
        Modal::after_upload(names.iter().map(|n| clash(n)).collect(), problems.iter().map(|p| p.to_string()).collect()).unwrap()
    }

    fn note(d: &Dialogs) -> &[String] {
        match &d.open().expect("a dialog").modal {
            Modal::Note { lines, .. } => lines,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn what_was_not_uploaded_is_said_after_the_last_collision() {
        let mut d = Dialogs::default();
        d.show(clashes(&["alpha.txt", "beta.txt"], &["link: a link is not uploaded"]));
        assert_eq!(d.decide(false), [clash("alpha.txt")]);
        assert_eq!(d.decide(false), [clash("beta.txt")]);
        assert_eq!(note(&d), ["link: a link is not uploaded"]);
        d.dismiss();
        assert!(!d.is_open());
    }

    #[test]
    fn escape_names_the_files_that_were_left_out() {
        let mut d = Dialogs::default();
        d.show(clashes(&["a", "b", "c"], &["link"]));
        d.decide(false);
        d.dismiss();
        assert_eq!(note(&d), ["link", "b: its name is taken", "c: its name is taken"]);
    }

    #[test]
    fn two_uploads_in_a_row_are_both_asked_about() {
        let mut d = Dialogs::default();
        d.show(clashes(&["first"], &[]));
        d.show(clashes(&["second"], &[]));
        assert_eq!(d.decide(false), [clash("first")]);
        assert_eq!(d.decide(false), [clash("second")]);
        assert!(!d.is_open());
    }

    #[test]
    fn an_answer_reaches_only_the_dialog_that_asked() {
        let mut d = Dialogs::default();
        d.show(Modal::AddAccess);
        let asked = d.number().unwrap();
        d.work(asked);
        d.dismiss();
        d.show(Modal::Keys);
        d.close(asked);
        assert!(!d.fail(asked, "no".into()));
        let o = d.open().unwrap();
        assert_eq!((&o.modal, o.error.as_str(), o.busy), (&Modal::Keys, "", false));
    }

    #[test]
    fn a_choice_for_all_leaves_folders_to_be_asked_about() {
        let mut d = Dialogs::default();
        let folder = Clash { folder: true, ..clash("dir") };
        d.show(Modal::Clashes { list: vec![clash("a"), folder.clone(), clash("b")], all: true, problems: vec![] });
        assert_eq!(d.decide(true), [clash("a"), clash("b")]);
        assert_eq!(d.decide(false), [folder]);
        assert!(!d.is_open());
    }

    #[test]
    fn the_arrows_reach_the_oldest_of_many_versions() {
        let mut d = Dialogs::default();
        assert_eq!(d.step("down"), None);
        d.show(Modal::Versions { id: String::new(), name: String::new(), list: vec![Value::Null; 40] });
        assert_eq!((d.step("down"), d.step("end"), d.step("down")), (Some(1), Some(39), Some(39)));
        assert_eq!((d.step("x"), d.step("home")), (None, Some(0)));
    }
}
