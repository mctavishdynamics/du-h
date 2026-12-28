//! drive: the command-line client of the daemon. It talks only to the
//! daemon, except `drive daemon`, which runs it.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use drive_daemon::paths::Paths;
use drive_daemon::{daemon, ipc, text};
use serde_json::{json, Value};

#[path = "../account_cli.rs"]
mod account_cli;
#[path = "../share_cli.rs"]
mod share_cli;

#[derive(Parser)]
#[command(version, about = "The drive: control the daemon")]
struct Cli {
    /// Print JSON lines instead of text.
    #[arg(long, global = true)]
    json: bool,
    /// Do it in this shared folder and not in the own vault: its name, its
    /// identifier or the beginning of that.
    #[arg(long = "in", global = true, value_name = "SHARED FOLDER")]
    shared: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum SyncCommand {
    /// Begin: both sides are merged, and nothing is deleted by it.
    Add {
        /// A folder of this computer.
        folder: PathBuf,
        /// A folder of the vault, such as /Documents. It is made when it is
        /// missing.
        to: String,
        /// Leave out what fits this pattern, such as "*.log" or "build". It
        /// can be given more than once.
        #[arg(long, value_name = "PATTERN")]
        ignore: Vec<String>,
    },
    /// List the synchronized folders with their state.
    List,
    /// The same as list.
    Status,
    /// Stop for now.
    Pause { folder: PathBuf },
    /// Go on after a pause.
    Resume { folder: PathBuf },
    /// End it. The files of both sides stay.
    Remove { folder: PathBuf },
    /// Let the deletions happen that it asks about.
    Approve { folder: PathBuf },
    /// Bring the files back that it asks about, where they were deleted.
    Keep { folder: PathBuf },
    /// Begin again with the folder that is there now, after a disk or a folder
    /// was replaced. Both sides are merged, and nothing is deleted by it.
    Rejoin { folder: PathBuf },
}

#[derive(Subcommand)]
enum FetchCommand {
    /// Begin one. The server sees the link and, while it passes through, the
    /// file. What it stores is encrypted, and it keeps no key to it.
    Start {
        /// A direct link to a file: https:// or http://.
        link: String,
        /// The vault folder.
        #[arg(default_value = "/")]
        folder: String,
        /// Another name than the website gives.
        #[arg(long)]
        name: Option<String>,
        /// Unzip a ZIP file into a new folder.
        #[arg(long)]
        unzip: bool,
        /// Keep a ZIP file as it is.
        #[arg(long, conflicts_with = "unzip")]
        keep_zip: bool,
        /// Wait until the files are in the vault, with the exit status of
        /// `drive wait`.
        #[arg(long)]
        wait: bool,
    },
    /// List those that run, wait or failed, of every device.
    List,
    /// Cancel one, or take one that failed off the list.
    Cancel { id: String },
    /// Try one again from the beginning.
    Again { id: String },
    /// Wait until one is in the vault, with the exit status of `drive wait`.
    Wait { id: String },
}

#[derive(Subcommand)]
enum Command {
    /// Run the daemon in the foreground.
    Daemon {
        /// Also take processing jobs while idle, as a headless client does.
        #[arg(long)]
        worker: bool,
        /// Start it without a window and go on.
        #[cfg(windows)]
        #[arg(long)]
        background: bool,
    },
    /// Convert videos beside a service, each for a person who allowed it.
    /// The container of the server runs this.
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    Convert {
        /// The address of the service inside the deployment.
        #[arg(long)]
        service: String,
        #[arg(long, default_value = "0.0.0.0:8090")]
        listen: String,
    },
    /// Show the state of the daemon, the vault and the jobs.
    Status,
    /// The account at the service: its state, your own storage, an export of
    /// everything that the service holds, and the closure.
    Account {
        #[command(subcommand)]
        command: Option<account_cli::AccountCommand>,
        #[command(flatten)]
        at: account_cli::At,
    },
    /// The shared folders: make one, invite people, join one, move files.
    #[command(subcommand)]
    Share(share_cli::ShareCommand),
    /// Sign in to the account of a service with the system browser. It
    /// identifies the account and never unlocks a vault.
    SignIn {
        #[arg(long)]
        service: String,
        /// Print the address instead of opening it.
        #[arg(long)]
        no_browser: bool,
    },
    /// End the account session on this computer. The keys stay protected.
    SignOut,
    /// Show the vault as a folder of this computer, now and after each
    /// unlock. Files that programs save there are uploaded.
    Mount {
        /// An empty folder, or the name of a new one.
        dir: PathBuf,
    },
    /// End the mount of the vault. Files that were saved there are still
    /// uploaded.
    Unmount,
    /// Keep a folder of this computer and one of the vault the same.
    Sync {
        #[command(subcommand)]
        what: SyncCommand,
    },
    #[command(hide = true)]
    MountHelper {
        socket: PathBuf,
        dir: PathBuf,
        #[arg(long)]
        read_only: bool,
    },
    /// List the vaults that this computer set aside.
    Vaults,
    /// Set the vault of this computer aside, to use another server. Nothing
    /// is deleted, and unfinished transfers go on when it comes back.
    SetAside,
    /// Go back to a vault that was set aside; the present one is set aside
    /// in the same way.
    UseVault {
        /// As `drive vaults` shows it, or its beginning.
        id: String,
    },
    /// Create a vault through the service and export its recovery kit.
    CreateVault {
        #[arg(long)]
        service: String,
        /// What the vault is called on every device; it can change later.
        #[arg(long)]
        name: Option<String>,
        /// A file with an account session, for scripts. Without it, the
        /// session of `drive sign-in`.
        #[arg(long)]
        token_file: Option<PathBuf>,
        #[arg(long, default_value = "desktop")]
        label: String,
        /// A file with the unlock passphrase, or - for a line of standard
        /// input. Without it you are asked.
        #[arg(long)]
        passphrase_file: Option<PathBuf>,
        /// Where to export the recovery kit; keep it apart from this device.
        #[arg(long)]
        kit_out: PathBuf,
        /// A file with a passphrase that protects the kit, or - for a line of
        /// standard input. Without it you are asked, when you type the unlock
        /// passphrase too.
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
        /// Unlock with the keyring of the desktop session from now on.
        #[arg(long)]
        keyring: bool,
        /// How the vault is deployed; `drive profile` explains the choices.
        /// Without it you are asked, when you type the unlock passphrase too.
        #[arg(long, value_name = "PROFILE")]
        profile: Option<String>,
        /// You know that recovery depends on whoever runs the service until
        /// a way to the storage of your own has passed its check.
        #[arg(long, requires = "profile")]
        accept_dependence: bool,
    },
    /// Show what changes, as it happens, until you end it: the state and
    /// each transfer. With --json, one event in a line, for programs.
    Watch,
    /// Show how the vault is deployed, what that promises, and whether its
    /// recovery depends on the service; or choose it.
    Profile {
        /// `selfHostedOwnerS3` for a bucket that you control, `localEncryptedStore` for the disk
        /// of the server. At a provider `hostedCustomerBucket`, `hostedWithMirror` or
        /// `hostedProviderOnly`, as `drive account` shows.
        profile: Option<String>,
        #[arg(long, requires = "profile")]
        accept_dependence: bool,
    },
    /// Reads a storage root with a kit alone, for the test of a kit. The
    /// daemon starts it.
    #[command(hide = true)]
    ReadRoot,
    /// Reads the text of a file inside the sandbox. The daemon starts it.
    #[command(hide = true)]
    Extract { how: String },
    /// Runs a decoder beside the bridge to the video that plays, inside of
    /// the sandbox.
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    PlayBridge {
        tool: String,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Starts a decoder in the sandbox of Windows.
    #[cfg(windows)]
    #[command(hide = true)]
    SandboxLaunch {
        #[arg(num_args = 5, required = true)]
        numbers: Vec<u64>,
        work: PathBuf,
        program: PathBuf,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Tries what the sandbox must not allow, inside of it.
    #[cfg(any(windows, target_os = "macos"))]
    #[command(hide = true)]
    SandboxProbe { port: String, secret: PathBuf },
    /// Start the daemon at each sign-in, on macOS and Windows. On Linux the
    /// service does it.
    Autostart {
        /// on, off or status
        #[arg(value_parser = ["on", "off", "status"])]
        what: String,
    },
    /// Test a saved recovery kit: it must restore a probe. With a read path
    /// to a storage root (see `drive access`) the root is read without the
    /// service; only then is recovery ready.
    TestKit {
        kit: PathBuf,
        /// The file that holds the passphrase of a protected kit.
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// Restores a sample of files with the kit alone, for a recovery drill.
    /// The daemon starts it.
    #[command(hide = true)]
    ReadSample,
    /// Practise the recovery: restore a sample of your files with a saved
    /// kit and the recovery reader, straight from a read path of your own
    /// (see `drive access`), without the service and without the keys of this
    /// computer. The files are compared with what this computer verified and
    /// then removed. Without a kit it shows the last drill. The exit status
    /// is 3 when the drill failed.
    Drill {
        kit: Option<PathBuf>,
        /// The name of the read path, when there are several.
        #[arg(long, value_name = "NAME", requires = "kit")]
        read_path: Option<String>,
        /// The file that holds the passphrase of a protected kit.
        #[arg(long, requires = "kit")]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// On a device with full access: replace the recovery key, also when no kit is
    /// left. Without a step it shows the keys and what is still to do.
    RecoveryKey {
        #[command(subcommand)]
        step: Option<RecoveryKeyCommand>,
    },
    /// Show what there is to decide when the history of the vault forks or
    /// lost its end. With --keep, sign the decision on a device with full access.
    History {
        /// The digest of the end that stays, as shown.
        #[arg(long, requires = "confirm")]
        keep: Option<String>,
        /// The words that confirm it, as shown, such as "abandon 12".
        #[arg(long)]
        confirm: Option<String>,
        /// An end that only another device saw: its revision and digest, as
        /// that device shows them under `last`.
        #[arg(long, num_args = 2, value_names = ["REVISION", "DIGEST"])]
        lost: Option<Vec<String>>,
    },
    /// Ask for full access for this device, which joined with less. A device
    /// with full access approves it.
    #[command(name = "full-access", alias = "become-owner")]
    BecomeOwner,
    /// Write the first recovery kit again, when its file was lost before a
    /// test. After the test the device keeps no copy.
    ExportKit {
        /// The new file; nothing is overwritten.
        #[arg(long)]
        out: PathBuf,
        /// A file with a passphrase that protects the kit.
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// Make a new kit file from a saved one, with the present storage
    /// locations. The key is the same and the old file keeps working.
    RefreshKit {
        kit: PathBuf,
        /// The new file; nothing is overwritten.
        #[arg(long)]
        out: PathBuf,
        /// The file that holds the passphrase of a protected kit.
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// Unlock the device keys.
    Unlock {
        /// With the keyring of the desktop session.
        #[arg(long, conflicts_with = "passphrase_file")]
        keyring: bool,
        /// A file with the unlock passphrase, or - for a line of standard
        /// input. Without it you are asked.
        #[arg(long)]
        passphrase_file: Option<PathBuf>,
    },
    /// Let the keyring of the desktop session unlock this computer, or stop
    /// that. The unlock passphrase always works.
    Keyring {
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Lock the vault whenever the screen of this computer locks, or stop
    /// that. When the screen opens again, only the keyring, if you let it,
    /// unlocks the vault by itself; see `drive keyring`.
    ScreenLock {
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Lock the device keys.
    Lock,
    /// Queue the upload of files, and of folders with all that they hold,
    /// into a vault folder. Links are not followed; what is left out is said.
    Upload {
        /// The files and folders, then the vault folder, which starts with
        /// a slash. Without one they go to the top of the vault.
        #[arg(required = true, value_name = "SOURCE... [/FOLDER]")]
        items: Vec<PathBuf>,
        /// The vault folder, when every other argument is a source.
        #[arg(long)]
        to: Option<String>,
        /// When the folder has a name already: ask, upload only what changed,
        /// make a new version, keep both, or skip the file. Without a
        /// terminal to ask at, a taken name is an error and nothing is queued.
        #[arg(long, value_parser = ["ask", "changed", "version", "keep-both", "skip"])]
        on_collision: Option<String>,
        /// Upload what is new and what changed, and leave out what the vault
        /// has already: to bring a folder up to date. Nothing in the vault is
        /// deleted.
        #[arg(long, conflicts_with = "on_collision")]
        changed: bool,
        /// Wait until the jobs end, with the exit status of `drive wait`.
        #[arg(long)]
        wait: bool,
    },
    /// Let the server download a link from the web straight into the vault,
    /// also while this computer is off.
    #[command(subcommand)]
    Fetch(FetchCommand),
    /// Let the server unzip a ZIP file of the vault into a new folder, also
    /// while this computer is off. For that the server gets the key of this
    /// one file and can read what is in it until it is done. The ZIP file
    /// stays, and `drive fetch` shows how far it is.
    Unzip {
        /// The ZIP file in the vault.
        path: String,
        /// The vault folder for the new one; without it, the one that holds
        /// the ZIP file.
        folder: Option<String>,
        /// Another name for the new folder.
        #[arg(long)]
        name: Option<String>,
        /// Wait until the files are in the vault, with the exit status of
        /// `drive wait`.
        #[arg(long)]
        wait: bool,
    },
    /// Move in from another drive: bring what a local folder holds into a
    /// vault folder, which is made when it is missing. The folder can be a
    /// read-only mount. Only what is new or changed is sent, so that the same
    /// command later brings the last changes. Nothing is deleted on any side.
    Import {
        folder: PathBuf,
        /// The vault folder, such as /Old drive.
        dest: String,
        /// Say what it would do, and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Wait until the jobs end, with the exit status of `drive wait`.
        #[arg(long, conflicts_with = "dry_run")]
        wait: bool,
    },
    /// Bring the content of an old vault, with its versions, into the new and
    /// empty vault of this computer.
    #[command(subcommand)]
    ImportRecovered(RecoveredCommand),
    /// Restore a vault from its recovery kit and its storage into a folder of
    /// this computer. It needs no vault here and no service.
    #[command(subcommand)]
    RestoreRecovered(RestoreCommand),
    /// Compare what a local folder holds with a vault folder. Exit status: 0
    /// the same, 1 something differs, 2 the comparison could not be made.
    Compare {
        folder: PathBuf,
        dest: String,
        /// Read every local file too, and compare the content and not only
        /// the size.
        #[arg(long)]
        full: bool,
    },
    /// Queue the download of a vault file, or of everything in a vault
    /// folder, into a local folder.
    Download {
        path: String,
        #[arg(default_value = ".")]
        dest: PathBuf,
        /// The version of a file committed at this revision, instead of the
        /// current one.
        #[arg(long)]
        version: Option<u64>,
        #[arg(long)]
        wait: bool,
    },
    /// Show or change the limits of all transfers on this computer.
    Limit {
        /// The most to send, such as 500K or 2M per second; none removes it.
        #[arg(long)]
        upload: Option<String>,
        /// The most to receive.
        #[arg(long)]
        download: Option<String>,
        /// Segments in transfer at once.
        #[arg(long)]
        workers: Option<u64>,
    },
    /// Change which waiting or running job goes first.
    Priority {
        job: i64,
        #[arg(value_parser = ["high", "normal", "low"])]
        level: String,
    },
    /// On a new device: ask to join the vault of the account. It shows the
    /// code to type on a device with full access.
    Pair {
        #[arg(long)]
        service: String,
        #[arg(long)]
        token_file: Option<PathBuf>,
        #[arg(long, default_value = "new device")]
        label: String,
        /// A file with the unlock passphrase, or - for a line of standard
        /// input. Without it you are asked.
        #[arg(long)]
        passphrase_file: Option<PathBuf>,
        /// What to ask for: full, for a device of your own, or less, such as
        /// read,contribute.
        #[arg(long, default_value = "full")]
        capabilities: String,
        /// Unlock with the keyring of the desktop session from now on.
        #[arg(long)]
        keyring: bool,
    },
    /// On a new device: wait for the decision of the device with full access.
    PairWait {
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    /// On a device with full access: list the pending pairing requests.
    Pairings,
    /// On a device with full access: approve a request with the code that the new
    /// device shows. It says what the device gets.
    Approve {
        /// As `drive pairings` shows it, or its beginning.
        request: String,
        #[arg(long)]
        code: String,
        #[arg(long)]
        label: String,
        /// The capabilities to give; the default is what the device asked.
        /// `full` also lets it add and remove devices and delete forever,
        /// and read,contribute does not. Without a terminal, more than read
        /// and contribute must be named here.
        #[arg(long)]
        capabilities: Option<String>,
        /// For a worker: the limits that it starts with.
        #[command(flatten)]
        limits: WorkerLimits,
    },
    /// On a device with full access: say what a worker may do, or give it an order.
    /// Without an order or a limit it shows what the worker reports.
    Worker {
        /// Its name, its identifier, or the beginning of that.
        device: String,
        /// `pause` stops its work at once, `drain` lets it end the job in
        /// hand, and `run` lets it go on.
        #[arg(value_parser = ["run", "pause", "drain"])]
        order: Option<String>,
        #[command(flatten)]
        limits: WorkerLimits,
    },
    /// On a device with full access: reject a request.
    Reject { request: String },
    /// List the devices of the vault.
    Devices,
    /// On a device with full access: send the keys of the vault to every device again,
    /// for one that says that it did not receive them.
    SendKeys,
    /// On a device with full access: revoke a device. It loses its access at once.
    Revoke {
        /// Its name, its identifier, or the beginning of that.
        device: String,
        /// Do it without a question.
        #[arg(long)]
        yes: bool,
    },
    /// Write a derivative of a file's current version, such as its
    /// thumbnail, after checking who made it; says pending when there is
    /// none to show.
    Preview {
        path: String,
        #[arg(long, default_value = "thumbnail")]
        role: String,
        #[arg(long)]
        out: PathBuf,
    },
    /// Serve the verified plaintext of a file to a player on this machine,
    /// at a loopback address with a random token, with seeking; every byte
    /// is authenticated before it is served. Plays the smaller streaming
    /// copy when there is one. Stops on lock or with --stop.
    Play {
        path: Option<String>,
        /// Play the original also when a streaming copy exists.
        #[arg(long)]
        original: bool,
        /// Play the copy for a slow connection, where there is one.
        #[arg(long, conflicts_with = "original")]
        low: bool,
        #[arg(long)]
        stop: bool,
    },
    /// Make the missing previews of the pictures and videos in a folder on
    /// this computer, and the streaming copies of the videos, while no
    /// transfer runs. It downloads what is not here. Run it again to see how
    /// far it is.
    #[command(alias = "streaming-copies")]
    MakePreviews {
        #[arg(default_value = "/")]
        path: String,
    },
    /// Give a job that waits for you another folder or name, and let it go
    /// on with what is transferred already.
    Redirect {
        job: i64,
        /// The vault folder of an upload, the local folder of a download.
        #[arg(long)]
        to: Option<PathBuf>,
        #[arg(long)]
        name: Option<String>,
        /// Make an upload a new version of the file that has its name.
        #[arg(long)]
        new_version: bool,
        /// Let an upload stand beside it, with a number in its name.
        #[arg(long, conflicts_with = "new_version")]
        keep_both: bool,
    },
    /// Say how much of the content of the files the search knows, and what
    /// is being indexed. It covers plain text, Markdown, CSV, PDF, the
    /// documents of office programs, and the tags of pictures, songs and
    /// videos.
    Index {
        /// Build the index again: read what every device extracted, and ask
        /// for what is missing. The search goes on meanwhile.
        #[arg(long)]
        rebuild: bool,
        /// Wait until it is done.
        #[arg(long)]
        wait: bool,
    },
    /// Search names, paths and the content of files on this device; the
    /// query never leaves it.
    Search {
        #[arg(required = true)]
        terms: Vec<String>,
        /// Include the trash.
        #[arg(long)]
        trash: bool,
    },
    /// List a vault folder at the verified head.
    Ls {
        #[arg(default_value = "/")]
        path: String,
        /// Show what the devices are uploading into the folder instead. None
        /// of it is saved yet.
        #[arg(long)]
        uploading: bool,
    },
    /// Create a vault folder.
    Mkdir { path: String },
    /// Show or choose the storage for the new files of a folder, when the
    /// service spreads the files over several storages.
    Placement {
        path: String,
        /// The storage for new files; give it again for a second choice.
        #[arg(long)]
        storage: Vec<String>,
        /// Use the choice of the folder above again.
        #[arg(long, conflicts_with = "storage")]
        inherit: bool,
    },
    /// Rename a vault file or folder.
    Rename { path: String, name: String },
    /// Move a vault file or folder into another folder.
    Mv { path: String, folder: String },
    /// Move a vault file or folder to the trash.
    Trash { path: String },
    /// Restore a file or folder from the trash, by its former path.
    Untrash {
        path: String,
        /// Into this vault folder, such as when its own is gone.
        #[arg(long)]
        to: Option<String>,
        /// Beside an item that has its name now, with a number in the name.
        #[arg(long)]
        keep_both: bool,
    },
    /// List what is in the trash.
    TrashList,
    /// On a device with full access: delete all that is in the trash forever, with
    /// its whole history. It says how much that is and asks.
    EmptyTrash {
        /// Do it without a question.
        #[arg(long)]
        yes: bool,
    },
    /// Show how many earlier versions of its files the vault keeps. On a
    /// device with full access: change it. It shows what would go and asks before
    /// anything goes; the daily cleanup follows the rule from then on.
    VersionLimit {
        #[command(subcommand)]
        rule: Option<LimitCommand>,
        /// Purge what the rule takes without a question.
        #[arg(long, global = true)]
        yes: bool,
    },
    /// List the versions of a file with their revisions.
    Versions { path: String },
    /// Make an earlier version of a file the current one again. The present
    /// one stays as a version.
    RestoreVersion {
        path: String,
        /// As `drive versions` shows it.
        revision: u64,
    },
    /// On a device with full access: purge a file or folder of the trash with its whole
    /// history, or one retained version, from the vault. This cannot be undone; copies
    /// on independent backups stay until their own retention ends, and copies
    /// that others already hold cannot be erased.
    Purge {
        path: String,
        /// Purge only the version committed at this revision.
        #[arg(long)]
        version: Option<u64>,
        /// Purge the item that is in use at this path, not one in the trash.
        #[arg(long)]
        live: bool,
        /// Confirm that the history is removed.
        #[arg(long)]
        yes: bool,
    },
    /// Show how much space is used and free, whether every storage has the
    /// newest revision, and the state of the database backup.
    Storage,
    /// On a device with full access: deletion plans for the objects that only purged
    /// versions use. Every plan runs as a dry run first and executes only
    /// after the deletion grace.
    #[command(subcommand)]
    Gc(GcCommand),
    /// On a device with full access: write a signed snapshot of the namespace at the
    /// head, and a head checkpoint, to every recovery root.
    Snapshot,
    /// The independent read paths to recovery roots, which never go
    /// through the service, and their checks.
    #[command(subcommand)]
    Access(AccessCommand),
    /// List the jobs that go on and the last ones that ended.
    Jobs {
        /// Take the jobs that ended off the list.
        #[arg(long)]
        clear: bool,
    },
    /// Queue a job again that failed, or whose source file changed.
    Restart { job: i64 },
    /// Read a file from the vault and check every byte of it.
    Verify {
        #[arg(required_unless_present_any = ["all_unverified", "stop"])]
        path: Option<String>,
        /// The version committed at this revision, instead of the current one.
        #[arg(long, requires = "path")]
        version: Option<u64>,
        /// Check every file of the vault that this computer has not checked
        /// yet, and wait for the end. It goes on when this command ends.
        #[arg(long, conflicts_with_all = ["path", "version", "stop"])]
        all_unverified: bool,
        /// End the check of all unverified files.
        #[arg(long, conflicts_with_all = ["path", "version"])]
        stop: bool,
    },
    /// Change the passphrase that unlocks this computer.
    ChangePassphrase {
        /// A file with the present passphrase, or - for a line of standard
        /// input. Without it you are asked.
        #[arg(long)]
        passphrase_file: Option<PathBuf>,
        /// The same for the new one.
        #[arg(long)]
        new_passphrase_file: Option<PathBuf>,
    },
    /// Pause a job, or all jobs.
    Pause { job: Option<i64> },
    /// Resume a job, or all jobs.
    Resume { job: Option<i64> },
    /// Cancel a job before its signature.
    Cancel { job: i64 },
    /// Wait until a job ends. Exit status: 0 complete, 3 failed, 4
    /// canceled, 5 blocked, 6 the device is locked, 7 paused.
    Wait {
        job: i64,
        /// Go on waiting while the device is locked or the job is paused.
        #[arg(long)]
        through_pauses: bool,
        /// Give up after this many seconds.
        #[arg(long)]
        timeout: Option<u64>,
    },
}

/// Whether a person sits there to answer.
fn is_person() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

/// One line of an answer, from the terminal or for `-` from a script.
fn line() -> Result<String, String> {
    let mut text = String::new();
    std::io::stdin()
        .read_line(&mut text)
        .map_err(|e| e.to_string())?;
    Ok(text.trim_end_matches(['\n', '\r']).to_string())
}

/// Asks before something that cannot be taken back.
fn agrees(question: &str) -> Result<bool, String> {
    eprint!("{question} [y/N] ");
    Ok(matches!(
        line()?.trim().to_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn read_secret(path: &Path) -> Result<String, String> {
    if path == Path::new("-") {
        return line();
    }
    std::fs::read_to_string(path)
        .map(|s| s.trim_end_matches(['\n', '\r']).to_string())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// A passphrase from a file, from `-` for a line of standard input, or
/// typed without an echo; a new one is typed twice.
fn passphrase(file: Option<PathBuf>, what: &str, new: bool) -> Result<String, String> {
    if let Some(f) = file {
        return read_secret(&f);
    }
    if !std::io::stdin().is_terminal() {
        return Err(format!(
            "give a file with the {what}, or - to read it from standard input"
        ));
    }
    let ask = |text: String| rpassword::prompt_password(text).map_err(|e| e.to_string());
    let one = ask(format!("Type the {what}: "))?;
    if new {
        if one.is_empty() {
            return Err(format!("the {what} is empty"));
        }
        if ask(format!("Type the {what} again: "))? != one {
            return Err("the two entries differ; nothing was changed".into());
        }
    }
    Ok(one)
}

/// The passphrase of a new kit, from a file or typed when `ask` allows it.
/// None leaves the kit open, which the answer says.
fn kit_passphrase(file: Option<PathBuf>, ask: bool) -> Result<Option<String>, String> {
    if let Some(f) = file {
        let p = read_secret(&f)?;
        if p.is_empty() {
            return Err("the passphrase of the kit is empty".into());
        }
        return Ok(Some(p));
    }
    if !ask || !is_person() {
        return Ok(None);
    }
    eprintln!(
        "A passphrase can protect the recovery kit. Keep it apart from the kit: if you \
         forget it, the kit is useless."
    );
    let read = |text: &str| rpassword::prompt_password(text).map_err(|e| e.to_string());
    let one = read("Type a passphrase for the kit, or only Enter for none: ")?;
    if one.is_empty() {
        return Ok(None);
    }
    if read("Type the passphrase for the kit again: ")? != one {
        return Err("the two entries differ; nothing was changed".into());
    }
    Ok(Some(one))
}

/// Sends a request about a saved kit. When the kit turns out to be
/// protected, a person types its passphrase.
fn with_kit(paths: &Paths, mut req: Value, file: Option<PathBuf>) -> Result<Value, String> {
    if let Some(f) = file {
        req["passphrase"] = json!(read_secret(&f)?);
        return ipc::call(paths, req);
    }
    match ipc::ask(paths, req.clone()) {
        Err(r) if r.code.as_deref() == Some("kitProtected") && is_person() => {
            req["passphrase"] = json!(passphrase(None, "passphrase of the kit", false)?);
            ipc::call(paths, req)
        }
        r => r.map_err(|r| r.text),
    }
}

/// ` (name)` of a job, when it is known.
fn named(j: &Value) -> String {
    let name = j["name"].as_str();
    name.map_or(String::new(), |n| format!(" ({})", text::clean(n)))
}

/// Waits for the end of a job. A lock or a pause ends the wait too, unless
/// `through` is set: nobody can tell it from a slow transfer otherwise.
fn wait(
    paths: &Paths,
    job: i64,
    timeout: Option<u64>,
    through: bool,
    json_out: bool,
) -> Result<ExitCode, String> {
    let deadline = timeout.map(|t| Instant::now() + Duration::from_secs(t));
    let show = !json_out && std::io::stderr().is_terminal();
    let mut shown: Option<Instant> = None;
    loop {
        let j = ipc::call(paths, json!({"op": "job", "job": job}))?;
        let state = j["state"].as_str().unwrap_or("").to_string();
        let code = match state.as_str() {
            "complete" => Some(0),
            "failed" => Some(3),
            "canceled" => Some(4),
            "blocked" => Some(5),
            "locked" if !through => Some(6),
            "paused" if !through => Some(7),
            _ => None,
        };
        if code.is_some() && shown.is_some() {
            eprint!("\r\x1b[K");
        }
        if let Some(code) = code {
            if json_out {
                println!("{j}");
            } else {
                println!("job {job}{}: {state}{}", named(&j), text::reason(&j));
            }
            return Ok(ExitCode::from(code));
        }
        if deadline.is_some_and(|d| Instant::now() > d) {
            return Err(format!("job {job} is still {state}"));
        }
        if show && shown.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            shown = Some(Instant::now());
            let n = |k: &str| text::size(j[k].as_u64().unwrap_or(0));
            eprint!(
                "\r\x1b[Kjob {job}{}: {state}, {} of {}, {} per second",
                named(&j),
                n("confirmedBytes"),
                n("size"),
                n("bytesPerSecond")
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Whether a person wants a ZIP file unzipped. A script has to say it.
fn ask_unzip(look: &Value) -> Result<bool, String> {
    let zip = &look["zip"];
    if !zip.is_object() {
        return Ok(false);
    }
    if !is_person() {
        return Err("it is a ZIP file: give --unzip or --keep-zip".into());
    }
    let left = zip["leftOutAll"].as_u64().unwrap_or(0);
    let but = match left {
        0 => String::new(),
        n => format!("; {n} entries that cannot be saved are left out"),
    };
    eprint!(
        "{} is a ZIP file with {} files, {} unzipped{but}. Unzip it? [y/N] ",
        text::clean(look["name"].as_str().unwrap_or("")),
        zip["files"],
        text::size(zip["size"].as_u64().unwrap_or(0)),
    );
    let answer = line()?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

/// Waits until a download of the server is in the vault or over.
fn fetch_wait(paths: &Paths, id: &str, json_out: bool) -> Result<ExitCode, String> {
    let mut id = id.to_string();
    let show = !json_out && std::io::stderr().is_terminal();
    let mut quiet = 0;
    loop {
        let all = ipc::call(paths, json!({"op": "fetches"}))?;
        let find = |list: &str| {
            let list = all[list].as_array().map_or(&[][..], Vec::as_slice);
            let is = |v: &&Value| v["id"].as_str().is_some_and(|i| i.starts_with(&id));
            list.iter().rev().find(is).cloned()
        };
        let end = |v: &Value, words: String, code: u8| {
            if show {
                eprint!("\r\x1b[K");
            }
            println!("{}", if json_out { v.to_string() } else { words });
            Ok(ExitCode::from(code))
        };
        let name = |v: &Value| text::clean(v["name"].as_str().unwrap_or("the download"));
        if let Some(one) = find("fetches") {
            quiet = 0;
            if one["state"] == "failed" || one["stuck"] == true {
                let why = one["reason"].as_str().or(one["trouble"].as_str());
                let words = format!("{} failed: {}", name(&one), text::clean(why.unwrap_or("")));
                return end(&one, words, 3);
            }
            if show {
                let n = |k: &str| text::size(one[k].as_u64().unwrap_or(0));
                eprint!("\r\x1b[K{}: {} of {}", name(&one), n("bytes"), n("size"));
            }
        } else if let Some(over) = find("over") {
            let how = &over["how"];
            match how["state"].as_str() {
                Some("replaced") => id = how["by"].as_str().unwrap_or("").to_string(),
                Some("saved") => {
                    let words = format!("{} is in the vault.", name(how));
                    return end(how, words, 0);
                }
                _ => return end(how, "The download was canceled.".into(), 4),
            }
        } else {
            quiet += 1;
            if quiet > 5 {
                return Err(format!("there is no download {}", text::clean(&id)));
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Starts the check of every unverified file, or joins the one that goes on,
/// and waits for its end.
fn verify_all(paths: &Paths, json_out: bool) -> Result<ExitCode, String> {
    let status = || ipc::call(paths, json!({"op": "verify-all-status"}));
    let mut now = status()?;
    if now["running"] != true {
        now = ipc::call(paths, json!({"op": "verify-all"}))?;
    }
    let run = now["run"].clone();
    let show = !json_out && std::io::stderr().is_terminal();
    let mut told = 0;
    loop {
        now = status()?;
        if now["run"] != run {
            return Err("the check ended: the vault was locked, or another check began".into());
        }
        let failures = now["failures"].as_array().map_or(&[][..], Vec::as_slice);
        let over = now["running"] != true;
        if show {
            eprint!("\r\x1b[K");
        }
        if !json_out {
            for f in failures.iter().skip(told) {
                println!("{}", text::unverified(f));
            }
            told = failures.len();
        }
        if over {
            println!(
                "{}",
                if json_out {
                    now.to_string()
                } else {
                    text::verified(&now)
                }
            );
            return Ok(ExitCode::from(if failures.is_empty() { 0 } else { 3 }));
        }
        if show {
            let what = match now["waiting"] == true {
                true => "waits for the connection".into(),
                false => text::clean(now["path"].as_str().unwrap_or("")),
            };
            eprint!("{} of {} checked: {what}", now["checked"], now["all"]);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Waits for every job of an answer; the last status that is not 0 counts.
fn wait_all(paths: &Paths, r: &Value, json_out: bool) -> Result<ExitCode, String> {
    let one = r["job"].as_i64().map(|j| vec![json!(j)]);
    let mut last = ExitCode::SUCCESS;
    for job in one.as_ref().or(r["jobs"].as_array()).into_iter().flatten() {
        let code = wait(paths, job.as_i64().ok_or("no job")?, None, false, json_out)?;
        if code != ExitCode::SUCCESS {
            last = code;
        }
    }
    Ok(last)
}

/// Queues files and folders. When a name is taken and no rule was given, a
/// person chooses one for all of them; a script gets an error.
fn upload(
    paths: &Paths,
    items: Vec<PathBuf>,
    to: Option<String>,
    rule: Option<&str>,
    shared: Option<&str>,
) -> Result<Value, String> {
    let mut items = items;
    // As with cp, the folder comes last. A path of the vault starts with /.
    let dest = match to {
        Some(t) => t,
        None if items.len() > 1 && items[items.len() - 1].starts_with("/") => {
            let last = items.pop().expect("two or more");
            last.to_str()
                .ok_or("the vault folder is not UTF-8")?
                .to_string()
        }
        None => "/".into(),
    };
    let sources = items
        .iter()
        .map(|p| absolute(p))
        .collect::<Result<Vec<_>, _>>()?;
    let mut req = match &sources[..] {
        [one] if !one.is_dir() => json!({"op": "upload", "source": one}),
        _ => json!({"op": "upload-tree", "sources": sources}),
    };
    req["dest"] = json!(dest);
    req["collision"] = json!(rule.unwrap_or("ask"));
    match share_cli::into(paths, shared, req.clone()) {
        Err(r) if r.code.as_deref() == Some("collision") && rule.is_none() => {
            if !is_person() {
                return Err(format!(
                    "{}. Give --changed to upload only what is new or changed, or \
                     --on-collision version, keep-both or skip",
                    r.text
                ));
            }
            eprintln!("{}.", text::clean(&r.text));
            eprint!(
                "Only what (c)hanged, new (v)ersion of all, keep (b)oth, (s)kip, or anything \
                 else to stop? "
            );
            let rule = match line()?.trim() {
                "c" => "changed",
                "v" => "version",
                "b" => "keepBoth",
                "s" => "skip",
                _ => return Err("nothing was queued".into()),
            };
            req["collision"] = json!(rule);
            ipc::call(paths, req)
        }
        r => r.map_err(|r| r.text),
    }
}

/// The one entry of a list that `named` means: a whole identifier, a name
/// that only one has, or the beginning of an identifier.
fn the_one<'a>(list: &'a Value, id: &str, named: &str, what: &str) -> Result<&'a Value, String> {
    let all: Vec<&Value> = list.as_array().into_iter().flatten().collect();
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    let ways: [&dyn Fn(&Value) -> bool; 3] = [
        &|v| text(v, id) == named,
        &|v| text(v, "label") == named,
        &|v| named.len() >= 4 && text(v, id).starts_with(named),
    ];
    for way in ways {
        let fits: Vec<&&Value> = all.iter().filter(|v| way(v)).collect();
        match fits[..] {
            [] => {}
            [one] => return Ok(one),
            _ => {
                return Err(format!(
                    "several {what}s fit {named:?}; give the identifier"
                ))
            }
        }
    }
    Err(format!("no {what} fits {named:?}"))
}

/// Shows or changes the rule for earlier versions. A rule that would purge
/// something is confirmed by a person who saw what goes, or by --yes.
fn version_limit(
    paths: &Paths,
    rule: Option<LimitCommand>,
    yes: bool,
    json_out: bool,
) -> Result<Value, String> {
    let shown = match rule {
        None => return ipc::call(paths, json!({"op": "version-limit"})),
        Some(LimitCommand::Confirm) => ipc::call(paths, json!({"op": "version-limit"}))?,
        Some(rule) => {
            let mut req = match rule {
                LimitCommand::Last { versions } => json!({"keep": "last", "n": versions}),
                LimitCommand::Days { days } => json!({"keep": "days", "n": days}),
                _ => json!({"keep": "all"}),
            };
            req["op"] = json!("set-version-limit");
            ipc::call(paths, req)?
        }
    };
    if shown["waits"] != true {
        return Ok(shown);
    }
    if !yes {
        if !is_person() {
            return Ok(shown);
        }
        if !json_out {
            eprint!("{}", text::answer("version-limit", &shown));
        }
        if !agrees("Follow this rule from now on?")? {
            return Err(
                "the rule waits, and nothing was purged. `drive version-limit confirm` \
                        asks again, `drive version-limit all` keeps every version"
                    .into(),
            );
        }
    }
    let id = shown["rule"]["id"].clone();
    ipc::call(paths, json!({"op": "confirm-version-limit", "id": id}))
}

/// Purges what the trash holds now, in one signed revision. An item that
/// somebody restores or trashes meanwhile is not part of it.
fn empty_trash(paths: &Paths, yes: bool) -> Result<Value, String> {
    let r = ipc::call(
        paths,
        json!({"op": "view", "view": "trashList", "params": {}}),
    )?;
    let items = r["items"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        return Ok(json!({ "purged": 0 }));
    }
    let what = format!(
        "{} items with {} go forever, with their whole history",
        items.len(),
        text::size(r["size"].as_u64().unwrap_or(0))
    );
    if !yes {
        if !is_person() {
            return Err(format!("{what}. Confirm with --yes"));
        }
        eprintln!("{what}. Copies on independent backups stay until their own time ends, and copies that others hold cannot be erased.");
        if !agrees("Empty the trash?")? {
            return Err("nothing was changed".into());
        }
    }
    let all = |k: &str| items.iter().map(|i| i[k].clone()).collect::<Vec<_>>();
    let done = ipc::call(
        paths,
        json!({"op": "view", "view": "purgeItem",
               "params": {"ids": all("id"), "trashed": all("trashed")}}),
    )?;
    Ok(json!({ "purged": items.len(), "revision": done["revision"] }))
}

fn revoke(paths: &Paths, named: &str, yes: bool) -> Result<Value, String> {
    let r = ipc::call(paths, json!({"op": "devices"}))?;
    // One that was revoked before does not stand in the way of its name.
    let live: Vec<&Value> = r["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["state"] != "revoked")
        .collect();
    let d = the_one(&json!(live), "device", named, "device")?.clone();
    if !yes {
        let shown = text::answer("devices", &json!({ "devices": [d] }));
        let effect = "It loses its access at once and must pair again to get it back";
        if !is_person() {
            return Err(format!(
                "this would revoke\n{shown}{effect}. Confirm with --yes"
            ));
        }
        eprintln!("{shown}{effect}.");
        if !agrees("Revoke this device?")? {
            return Err("nothing was changed".into());
        }
    }
    ipc::call(paths, json!({"op": "revoke", "device": d["device"]}))
}

/// What a worker may use. It keeps to a limit until another one comes.
#[derive(clap::Args)]
struct WorkerLimits {
    /// The work that it takes, with commas: previews, video, index; or all.
    #[arg(long)]
    kinds: Option<String>,
    /// The most processor cores of its decoders; 0 is no limit.
    #[arg(long)]
    cores: Option<u64>,
    /// The most memory of a decoder in MiB; 0 is no limit.
    #[arg(long)]
    memory: Option<u64>,
    /// The most disk of one job in MiB; 0 is no limit.
    #[arg(long)]
    disk: Option<u64>,
    /// When it takes jobs, in its own time, such as 22:00-06:00; or always.
    #[arg(long)]
    hours: Option<String>,
}

impl WorkerLimits {
    /// The change of an order, or nothing.
    fn change(&self) -> Option<Value> {
        let mut c = serde_json::Map::new();
        if let Some(k) = &self.kinds {
            let all = drive_protocol::worker::KINDS.join(",");
            let k = if k == "all" { &all } else { k };
            let list: Vec<&str> = k.split(',').map(str::trim).collect();
            c.insert("kinds".into(), json!(list));
        }
        for (name, v) in [
            ("cores", self.cores),
            ("memoryMiB", self.memory),
            ("diskMiB", self.disk),
        ] {
            if let Some(v) = v {
                c.insert(name.into(), json!(v));
            }
        }
        if let Some(h) = &self.hours {
            c.insert("hours".into(), json!(h));
        }
        (!c.is_empty()).then_some(Value::Object(c))
    }
}

fn worker(
    paths: &Paths,
    device: &str,
    order: Option<String>,
    limits: &WorkerLimits,
) -> Result<Value, String> {
    let list = ipc::call(paths, json!({"op": "devices"}))?;
    let d = the_one(&list["devices"], "device", device, "device")?.clone();
    let change = match (order, limits.change()) {
        (None, None) => return Ok(d),
        (Some(m), c) => {
            let mut c = c.unwrap_or_else(|| json!({}));
            c["mode"] = json!(m);
            c
        }
        (None, Some(c)) => c,
    };
    let mut r = ipc::call(
        paths,
        json!({"op": "worker-order", "device": d["device"], "change": change}),
    )?;
    r["label"] = d["label"].clone();
    Ok(r)
}

fn approve(
    paths: &Paths,
    named: &str,
    code: &str,
    label: &str,
    capabilities: Option<String>,
    limits: Option<Value>,
) -> Result<Value, String> {
    use drive_archive::model::caps;
    let r = ipc::call(paths, json!({"op": "pairings"}))?;
    let p = the_one(&r["pairings"], "request", named, "request")?;
    if p["member"].is_string() {
        // A device of a person: the invitation says what it may do.
        return ipc::call(
            paths,
            json!({"op": "approve", "request": p["request"], "code": code, "label": label}),
        );
    }
    let asked: Vec<&str> = p["capabilities"]
        .as_str()
        .unwrap_or("")
        .split([',', ' '])
        .filter(|c| !c.is_empty())
        .collect();
    let given = match &capabilities {
        Some(c) => capability_bits(c)?,
        None => {
            let known = ["read", "contribute", "manage", "derive", "verify"];
            let list: Vec<&str> = asked
                .iter()
                .copied()
                .filter(|c| known.contains(c))
                .collect();
            match list.contains(&"manage") {
                true => caps::ALL,
                _ => capability_bits(&list.join(","))?,
            }
        }
    };
    let says = format!(
        "The device ({}) asks for: {}. It would get: {}",
        text::clean(p["platform"].as_str().unwrap_or("unknown")),
        text::clean(&asked.join(", ")),
        text::access(&caps::names(given))
    );
    if capabilities.is_none() {
        if is_person() {
            eprintln!("{says}.");
            if !agrees("Give it that?")? {
                return Err("nothing was approved".into());
            }
        } else if given & !(caps::READ | caps::CONTRIBUTE) != 0 {
            return Err(format!(
                "{says}. That is more than to read and contribute: name it with --capabilities"
            ));
        }
    }
    if limits.is_some() && given & caps::DERIVE == 0 {
        return Err("limits are for a worker, which may derive".into());
    }
    let mut r = ipc::call(
        paths,
        json!({"op": "approve", "request": p["request"], "code": code, "label": label,
               "capabilities": given}),
    )?;
    if let Some(change) = limits {
        // The device is in the vault now, whatever becomes of this.
        let sent = ipc::call(
            paths,
            json!({"op": "worker-order", "device": p["device"], "change": change}),
        );
        match sent {
            Ok(o) => r["order"] = o["order"].clone(),
            Err(e) => {
                return Err(format!(
                    "the worker is approved, but its limits did not reach it: {e}. \
                     Give them again with `drive worker`"
                ))
            }
        }
    }
    Ok(r)
}

/// Bytes per second from text such as 500K, 2M or 1.5M; none is no limit.
fn rate(text: &str) -> Result<Option<u64>, String> {
    if text == "none" {
        return Ok(None);
    }
    let (n, unit) = match text.char_indices().last() {
        Some((i, 'K' | 'k')) => (&text[..i], 1u64 << 10),
        Some((i, 'M' | 'm')) => (&text[..i], 1 << 20),
        Some((i, 'G' | 'g')) => (&text[..i], 1 << 30),
        _ => (text, 1),
    };
    n.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.)
        .map(|n| Some((n * unit as f64) as u64))
        .ok_or_else(|| format!("{text} is not a rate such as 500K, 2M or none"))
}

fn absolute(p: &Path) -> Result<PathBuf, String> {
    std::path::absolute(p).map_err(|e| e.to_string())
}

fn absolute_file(file: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    file.map(|f| drive_system::place::real(&f).map_err(|e| format!("{}: {e}", f.display())))
        .transpose()
}

/// Signs in through the system browser and waits for the outcome.
fn sign_in(
    paths: &Paths,
    service: &str,
    no_browser: bool,
    json_out: bool,
) -> Result<ExitCode, String> {
    let r = ipc::call(paths, json!({"op": "sign-in", "service": service}))?;
    let url = r["url"].as_str().unwrap_or("").to_string();
    let opened = !no_browser && drive_system::process::open(&url).is_ok();
    if json_out {
        println!("{r}");
    } else if opened {
        println!("Sign in with the browser window that opened.");
    } else {
        println!("Open this address in a browser on this computer:\n{url}");
    }
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let a = ipc::call(paths, json!({"op": "status"}))?["account"].take();
        if a["waiting"] == true {
            continue;
        }
        return match a["error"].as_str() {
            Some(e) => Err(e.to_string()),
            None => {
                print("sign-in", &a, json_out);
                Ok(ExitCode::SUCCESS)
            }
        };
    }
}

#[derive(Subcommand)]
enum RecoveryKeyCommand {
    /// Make a new key and write its kit. Nothing else changes yet.
    Begin {
        /// The new kit file; nothing is overwritten.
        #[arg(long)]
        out: PathBuf,
        /// A file with a passphrase that protects the kit, or - for a line of
        /// standard input. Without it you are asked.
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// Open the saved new kit, make it cover all files, and retire the old
    /// key. Run it again when it was interrupted.
    Finish {
        kit: PathBuf,
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// Give up a new key that is not in use yet.
    Cancel,
}

fn capability_bits(text: &str) -> Result<u64, String> {
    use drive_archive::model::caps;
    let mut bits = 0;
    for c in text.split(',').map(str::trim).filter(|c| !c.is_empty()) {
        bits |= match c {
            "read" => caps::READ,
            "contribute" => caps::CONTRIBUTE,
            "derive" => caps::DERIVE,
            "verify" => caps::VERIFY,
            "full" | "owner" => caps::ALL,
            other => return Err(format!("unknown capability {other}")),
        };
    }
    Ok(bits)
}

fn print(op: &str, v: &Value, json_out: bool) {
    if json_out {
        println!("{v}");
    } else {
        print!("{}", text::answer(op, v));
    }
}

/// Switches and waits until the daemon answers again.
fn switched(paths: &Paths, to: Value) -> Result<Value, String> {
    ipc::call(paths, json!({"op": "switch-vault", "to": to}))?;
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if let Ok(s) = ipc::call(paths, json!({"op": "status"})) {
            return Ok(
                json!({"vault": s["vault"], "service": s["service"], "locked": s["locked"]}),
            );
        }
    }
    Err("the daemon did not start again".into())
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    // It has no folders of a device, on purpose.
    match cli.command {
        Command::ReadRoot => return drive_daemon::access::read_root().map(|()| ExitCode::SUCCESS),
        Command::ReadSample => {
            return drive_daemon::drill::read_sample().map(|()| ExitCode::SUCCESS)
        }
        _ => {}
    }
    #[cfg(target_os = "linux")]
    if let Command::PlayBridge { tool, args } = &cli.command {
        std::process::exit(drive_daemon::reel::bridge(tool, args)?);
    }
    #[cfg(target_os = "linux")]
    if let Command::Convert { service, listen } = &cli.command {
        return drive_daemon::convert::run(service, listen).map(|()| ExitCode::SUCCESS);
    }
    #[cfg(windows)]
    if let Command::SandboxLaunch {
        numbers,
        work,
        program,
        args,
    } = &cli.command
    {
        let numbers = numbers[..].try_into().map_err(|_| "five numbers")?;
        let code = drive_daemon::decoder::launch(numbers, work, program, args)?;
        std::process::exit(code as i32);
    }
    #[cfg(any(windows, target_os = "macos"))]
    if let Command::SandboxProbe { port, secret } = &cli.command {
        print!("{}", drive_daemon::decoder::probe::inside(port, secret));
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::Autostart { what } = &cli.command {
        println!("{}", drive_daemon::autostart::set(what)?);
        return Ok(ExitCode::SUCCESS);
    }
    #[cfg(windows)]
    if let Command::Daemon {
        background: true, ..
    } = &cli.command
    {
        return drive_daemon::autostart::in_background().map(|()| ExitCode::SUCCESS);
    }
    if let Command::Extract { how } = &cli.command {
        use std::io::Write;
        let made = drive_daemon::extract::inside(how, Path::new(drive_daemon::extract::INPUT))?;
        return std::io::stdout()
            .write_all(&made)
            .map(|()| ExitCode::SUCCESS)
            .map_err(|e| e.to_string());
    }
    let paths = Paths::from_env()?;
    let shared = match &cli.shared {
        Some(named) => Some(share_cli::folder(&paths, named)?),
        None => None,
    };
    if let (Some(v), false) = (&shared, matches!(cli.command, Command::Share(_))) {
        ipc::speak_of(v.clone());
    }
    let tell = |req: Value| {
        let op = req["op"].as_str().unwrap_or("").to_string();
        print(&op, &ipc::call(&paths, req)?, cli.json);
        Ok(ExitCode::SUCCESS)
    };
    let out = |op: &str, v: Value| {
        print(op, &v, cli.json);
        Ok(ExitCode::SUCCESS)
    };
    match cli.command {
        #[cfg(target_os = "linux")]
        Command::Convert { .. } => unreachable!("it ran above"),
        Command::Daemon { worker, .. } => {
            // After a panic a lock can stay poisoned, and nothing would be
            // answered any more. Every job goes on after a new start.
            let say = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                say(info);
                std::process::exit(70);
            }));
            drive_system::process::wait_for_former();
            let d = daemon::Daemon::open(paths)?;
            d.worker.store(worker, std::sync::atomic::Ordering::Relaxed);
            let s = d.clone();
            std::thread::spawn(move || s.run_scheduler());
            let k = d.clone();
            std::thread::spawn(move || {
                k.follow_screen();
                k.follow_keyring()
            });
            ipc::serve(d)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Status => tell(json!({"op": "status", "vault": shared})),
        Command::Account { command, at } => account_cli::run(&paths, command, at, cli.json),
        Command::Share(c) => share_cli::run(&paths, c, shared.as_deref(), cli.json),
        Command::Storage => tell(json!({"op": "coverage"})),
        Command::CreateVault {
            service,
            name,
            token_file,
            label,
            passphrase_file,
            kit_out,
            kit_passphrase_file,
            keyring,
            profile,
            accept_dependence,
        } => {
            let typed = passphrase_file.is_none();
            let unlock = passphrase(passphrase_file, "new unlock passphrase", true)?;
            let kit = kit_passphrase(kit_passphrase_file, typed)?;
            let token_file = absolute_file(token_file)?;
            let (profile, agree) = match profile {
                None if typed => {
                    let req = json!({"op": "profile", "service": service, "tokenFile": token_file});
                    ask_profile(&ipc::call(&paths, req)?)?
                }
                p => (p, accept_dependence),
            };
            tell(
                json!({"op": "create-vault", "service": service, "name": name,
                   "tokenFile": token_file, "profile": profile, "agree": agree,
                   "label": label, "passphrase": unlock, "kitPassphrase": kit,
                   "keyring": keyring, "kitOut": absolute(&kit_out)?}),
            )
        }
        Command::SignIn {
            service,
            no_browser,
        } => sign_in(&paths, &service, no_browser, cli.json),
        Command::SignOut => tell(json!({"op": "sign-out"})),
        Command::Mount { dir } => {
            let dir = std::path::absolute(&dir).map_err(|e| e.to_string())?;
            tell(json!({"op": "mount", "dir": dir}))
        }
        Command::Unmount => tell(json!({"op": "unmount"})),
        Command::Sync { what } => {
            let of = |op: &str, dir: PathBuf| {
                let dir = std::path::absolute(&dir).map_err(|e| e.to_string())?;
                tell(json!({"op": op, "sync": dir}))
            };
            match what {
                SyncCommand::Add { folder, to, ignore } => {
                    let dir = std::path::absolute(&folder).map_err(|e| e.to_string())?;
                    tell(json!({"op": "sync-add", "dir": dir, "to": to, "ignore": ignore}))
                }
                SyncCommand::List | SyncCommand::Status => tell(json!({"op": "sync-list"})),
                SyncCommand::Pause { folder } => of("sync-pause", folder),
                SyncCommand::Resume { folder } => of("sync-resume", folder),
                SyncCommand::Remove { folder } => of("sync-remove", folder),
                SyncCommand::Approve { folder } => of("sync-approve", folder),
                SyncCommand::Keep { folder } => of("sync-keep", folder),
                SyncCommand::Rejoin { folder } => of("sync-rejoin", folder),
            }
        }
        Command::MountHelper {
            socket,
            dir,
            read_only,
        } => Err(drive_files::helper::become_helper(&socket, &dir, read_only)),
        Command::Vaults => tell(json!({"op": "vaults"})),
        Command::SetAside => out("switch-vault", switched(&paths, Value::Null)?),
        Command::UseVault { id } => {
            let r = ipc::call(&paths, json!({"op": "vaults"}))?;
            let fits: Vec<&str> = r["vaults"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v["id"].as_str())
                .filter(|v| v.starts_with(&id))
                .collect();
            match fits[..] {
                [one] => out("switch-vault", switched(&paths, json!(one))?),
                [] => Err("no vault set aside starts like that; see `drive vaults`".into()),
                _ => Err("several vaults start like that; give more of it".into()),
            }
        }
        #[cfg(target_os = "linux")]
        Command::PlayBridge { .. } => unreachable!("answered before"),
        #[cfg(windows)]
        Command::SandboxLaunch { .. } => unreachable!("answered before"),
        #[cfg(any(windows, target_os = "macos"))]
        Command::SandboxProbe { .. } => unreachable!("answered before"),
        Command::Autostart { .. }
        | Command::ReadRoot
        | Command::ReadSample
        | Command::Extract { .. } => {
            unreachable!("answered before")
        }
        Command::Drill {
            kit,
            read_path,
            kit_passphrase_file,
        } => drill(&paths, kit, read_path, kit_passphrase_file, cli.json),
        Command::TestKit {
            kit,
            kit_passphrase_file,
        } => {
            let kit = absolute(&kit)?;
            let req = json!({"op": "test-kit", "path": kit});
            out("test-kit", with_kit(&paths, req, kit_passphrase_file)?)
        }
        Command::History {
            keep: None,
            lost: None,
            ..
        } => tell(json!({"op": "history"})),
        Command::History {
            keep,
            confirm,
            lost,
        } => {
            let lost = match lost {
                Some(l) => json!({
                    "revision": l[0].parse::<u64>().map_err(|_| "the revision is a number")?,
                    "digest": l[1],
                }),
                None => Value::Null,
            };
            tell(
                json!({"op": "history-resolve", "keep": keep.ok_or("give --keep")?,
                       "confirm": confirm.unwrap_or_default(), "lost": lost}),
            )
        }
        Command::RecoveryKey { step } => match step {
            None => tell(json!({"op": "recovery-key"})),
            Some(RecoveryKeyCommand::Begin {
                out: file,
                kit_passphrase_file,
            }) => {
                let pass = kit_passphrase(kit_passphrase_file, true)?;
                tell(json!({"op": "recovery-key-begin", "out": absolute(&file)?,
                            "passphrase": pass}))
            }
            Some(RecoveryKeyCommand::Finish {
                kit,
                kit_passphrase_file,
            }) => {
                let req = json!({"op": "recovery-key-finish", "path": absolute(&kit)?});
                out(
                    "recovery-key-finish",
                    with_kit(&paths, req, kit_passphrase_file)?,
                )
            }
            Some(RecoveryKeyCommand::Cancel) => tell(json!({"op": "recovery-key-cancel"})),
        },
        Command::BecomeOwner => {
            let r = ipc::call(&paths, json!({"op": "ask-owner"}))?;
            eprintln!(
                "This device asks for full access. On a device with full access, run:\n  \
                 drive approve {} --code '{}' --label NAME --capabilities full\n\
                 This command waits for the answer.",
                text::clean(r["request"].as_str().unwrap_or("")),
                text::clean(r["code"].as_str().unwrap_or(""))
            );
            loop {
                let s = ipc::call(
                    &paths,
                    json!({"op": "owner-status", "request": r["request"]}),
                )?;
                match s["state"].as_str() {
                    Some("pending") => std::thread::sleep(std::time::Duration::from_secs(2)),
                    Some("owner") => return out("owner", s),
                    other => return Err(format!("the request is {}", other.unwrap_or("gone"))),
                }
            }
        }
        Command::ExportKit {
            out: to,
            kit_passphrase_file,
        } => {
            let req = json!({"op": "export-kit", "out": absolute(&to)?});
            out("export-kit", with_kit(&paths, req, kit_passphrase_file)?)
        }
        Command::RefreshKit {
            kit,
            out: to,
            kit_passphrase_file,
        } => {
            let req = json!({"op": "refresh-kit", "path": absolute(&kit)?,
                             "out": absolute(&to)?});
            out("refresh-kit", with_kit(&paths, req, kit_passphrase_file)?)
        }
        Command::Unlock {
            passphrase_file,
            keyring,
        } => {
            let request = if keyring {
                json!({"op": "unlock-keyring"})
            } else {
                let p = passphrase(passphrase_file, "unlock passphrase", false)?;
                json!({"op": "unlock", "passphrase": p})
            };
            tell(request)
        }
        Command::Keyring { state } => tell(json!({"op": "keyring", "on": state == "on"})),
        Command::ScreenLock { state } => tell(json!({"op": "screen-lock", "on": state == "on"})),
        Command::Profile { profile: None, .. } => tell(json!({"op": "profile"})),
        Command::Profile {
            profile: Some(p),
            accept_dependence,
        } => {
            let mut req = json!({"op": "set-profile", "profile": p, "agree": accept_dependence});
            let r = match ipc::ask(&paths, req.clone()) {
                Err(r) if r.code.as_deref() == Some("agree") && is_person() => {
                    if !agrees(&format!(
                        "{}\nDo you agree?",
                        drive_remote::profile::DEPENDS
                    ))? {
                        return Err("nothing was changed".into());
                    }
                    req["agree"] = json!(true);
                    ipc::call(&paths, req)?
                }
                r => r.map_err(|r| r.text)?,
            };
            out("profile", r)
        }
        Command::Lock => tell(json!({"op": "lock"})),
        Command::Upload {
            items,
            to,
            on_collision,
            changed,
            wait: w,
        } => {
            let rule = on_collision.as_deref().filter(|r| *r != "ask");
            let rule = if changed { Some("changed") } else { rule };
            let rule = rule.map(|r| if r == "keep-both" { "keepBoth" } else { r });
            let r = upload(&paths, items, to, rule, shared.as_deref())?;
            if !w {
                return out("upload", r);
            }
            // What was left out is said before the wait, apart from the jobs.
            for x in r["skipped"].as_array().into_iter().flatten() {
                let text = |k: &str| text::clean(x[k].as_str().unwrap_or(""));
                eprintln!("left out {}: {}", text("path"), text("reason"));
            }
            wait_all(&paths, &r, cli.json)
        }
        Command::Unzip {
            path,
            folder,
            name,
            wait,
        } => {
            let look = ipc::call(&paths, json!({"op": "unzip-look", "path": path}))?;
            let mut ask =
                json!({"op": "fetch-start", "look": look["look"], "name": name, "unzip": true});
            match folder {
                Some(f) => ask["dest"] = json!(f),
                None => ask["destId"] = look["folder"].clone(),
            }
            if let (false, Some(n @ 1..)) = (cli.json, look["zip"]["leftOutAll"].as_u64()) {
                eprintln!("{n} entries that cannot be saved are left out.");
            }
            let r = ipc::call(&paths, ask)?;
            if wait {
                return fetch_wait(&paths, r["id"].as_str().unwrap_or(""), cli.json);
            }
            out("unzip-start", r)
        }
        Command::Fetch(what) => {
            let ask = |op: &str, id: String| ipc::call(&paths, json!({"op": op, "id": id}));
            match what {
                FetchCommand::Start {
                    link,
                    folder,
                    name,
                    unzip,
                    keep_zip,
                    wait,
                } => {
                    let look = ipc::call(&paths, json!({"op": "fetch-look", "url": link}))?;
                    let unzip = unzip || (!keep_zip && ask_unzip(&look)?);
                    let r = ipc::call(
                        &paths,
                        json!({"op": "fetch-start", "look": look["look"], "dest": folder,
                               "name": name, "unzip": unzip}),
                    )?;
                    if wait {
                        return fetch_wait(&paths, r["id"].as_str().unwrap_or(""), cli.json);
                    }
                    out("fetch-start", r)
                }
                FetchCommand::List => tell(json!({"op": "fetches"})),
                FetchCommand::Cancel { id } => out("fetch-end", ask("fetch-end", id)?),
                FetchCommand::Again { id } => out("fetch-start", ask("fetch-again", id)?),
                FetchCommand::Wait { id } => fetch_wait(&paths, &id, cli.json),
            }
        }
        Command::Download {
            path,
            dest,
            version,
            wait: w,
        } => {
            let dest = absolute(&dest)?;
            let r = ipc::call(
                &paths,
                json!({"op": "download", "path": path, "dest": dest, "version": version}),
            )?;
            if w {
                wait_all(&paths, &r, cli.json)
            } else {
                out("download", r)
            }
        }
        Command::Limit {
            upload,
            download,
            workers,
        } => {
            let mut r = json!({"op": "limits"});
            for (name, v) in [("upload", upload), ("download", download)] {
                if let Some(v) = v {
                    r[name] = json!(rate(&v)?);
                }
            }
            if let Some(n) = workers {
                r["workers"] = json!(n);
            }
            out("limits", ipc::call(&paths, r)?["limits"].take())
        }
        Command::Priority { job, level } => {
            let priority = match level.as_str() {
                "high" => 1,
                "low" => -1,
                _ => 0,
            };
            tell(json!({"op": "priority", "job": job, "priority": priority}))
        }
        Command::Pair {
            service,
            token_file,
            label,
            passphrase_file,
            capabilities,
            keyring,
        } => tell(json!({"op": "pair", "service": service,
                   "tokenFile": absolute_file(token_file)?,
                   "label": label, "passphrase": passphrase(passphrase_file, "new unlock passphrase", true)?,
                   "keyring": keyring,
                   "capabilities": capability_bits(&capabilities)?})),
        Command::PairWait { timeout } => {
            let deadline = std::time::Instant::now() + Duration::from_secs(timeout);
            loop {
                let r = ipc::call(&paths, json!({"op": "pair-status"}))?;
                match r["state"].as_str() {
                    Some("pending") if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(300))
                    }
                    Some("paired") => return out("pair-status", r),
                    _ => {
                        print("pair-status", &r, cli.json);
                        return Ok(ExitCode::from(3));
                    }
                }
            }
        }
        Command::Pairings => tell(json!({"op": "pairings"})),
        Command::Approve {
            request,
            code,
            label,
            capabilities,
            limits,
        } => out(
            "approve",
            approve(
                &paths,
                &request,
                &code,
                &label,
                capabilities,
                limits.change(),
            )?,
        ),
        Command::Worker {
            device,
            order,
            limits,
        } => out("worker", worker(&paths, &device, order, &limits)?),
        Command::Reject { request } => {
            // Any beginning, as for an approval; a whole one works while locked.
            let whole = request.len() == 32;
            let request = if whole {
                json!(request)
            } else {
                let r = ipc::call(&paths, json!({"op": "pairings"}))?;
                the_one(&r["pairings"], "request", &request, "request")?["request"].clone()
            };
            tell(json!({"op": "reject", "request": request}))
        }
        Command::Devices => tell(json!({"op": "devices"})),
        Command::Snapshot => tell(json!({"op": "snapshot"})),
        Command::Purge {
            path,
            version,
            live,
            yes,
        } => {
            if !yes {
                return Err("a purge removes the version history and cannot be undone; \
                    independent backups keep their copies until their own retention ends, \
                    and copies already held by others cannot be erased. \
                    Confirm with --yes"
                    .into());
            }
            tell(json!({"op": "purge", "path": path, "version": version, "live": live}))
        }
        Command::Gc(g) => match g {
            GcCommand::Plan { expire_trash, yes } => {
                tell(json!({"op": "gc-plan", "expireTrash": expire_trash,
                       "preview": expire_trash && !yes}))
            }
            GcCommand::List => tell(json!({"op": "gc-list"})),
            GcCommand::Cancel { plan } => tell(json!({"op": "gc-cancel", "plan": plan})),
        },
        Command::Preview {
            path,
            role,
            out: file,
        } => {
            let file = absolute(&file)?;
            tell(json!({"op": "preview", "path": path, "role": role, "out": file}))
        }
        Command::MakePreviews { path } => tell(json!({"op": "make-previews", "path": path})),
        Command::Redirect {
            job,
            to,
            name,
            new_version,
            keep_both,
        } => {
            // A folder on this computer is meant from where the person is.
            let kind = ipc::call(&paths, json!({"op": "job", "job": job}))?;
            let to = match to {
                Some(t) if kind["direction"] == "download" => Some(absolute(&t)?),
                t => t,
            };
            tell(json!({"op": "redirect", "job": job, "to": to, "name": name,
                       "newVersion": new_version, "keepBoth": keep_both}))
        }
        Command::Play {
            path,
            original,
            low,
            stop,
        } => {
            if stop {
                tell(json!({"op": "stop-playing"}))
            } else {
                let path = path.ok_or("give the file to play, or --stop")?;
                tell(json!({"op": "play", "path": path, "original": original, "low": low}))
            }
        }
        Command::Index { rebuild, wait } => {
            let mut r = ipc::call(&paths, json!({"op": "index", "rebuild": rebuild}))?;
            while wait && (r["index"]["rebuilding"] == true || r["index"]["reading"] == true) {
                std::thread::sleep(std::time::Duration::from_millis(500));
                r = ipc::call(&paths, json!({"op": "index"}))?;
            }
            out("index", r)
        }
        Command::Search { terms, trash } => {
            tell(json!({"op": "search", "query": terms.join(" "), "trash": trash}))
        }
        Command::Ls { path, uploading } => {
            let op = if uploading { "uploading" } else { "ls" };
            tell(json!({"op": op, "path": path}))
        }
        Command::Mkdir { path } => tell(json!({"op": "tree", "change": "mkdir", "path": path})),
        Command::Placement {
            path,
            storage,
            inherit,
        } => {
            let mut ask = json!({"op": "folder-placement", "path": path});
            if inherit || !storage.is_empty() {
                ask["targets"] = json!(storage);
            }
            tell(ask)
        }
        Command::Rename { path, name } => {
            tell(json!({"op": "tree", "change": "rename", "path": path, "arg": name}))
        }
        Command::Mv { path, folder } => {
            tell(json!({"op": "tree", "change": "move", "path": path, "arg": folder}))
        }
        Command::Trash { path } => tell(json!({"op": "tree", "change": "trash", "path": path})),
        Command::Untrash {
            path,
            to,
            keep_both,
        } => tell(
            json!({"op": "tree", "change": "untrash", "path": path, "arg": to,
                       "keepBoth": keep_both}),
        ),
        Command::SendKeys => tell(json!({"op": "send-keys"})),
        Command::Revoke { device, yes } => out("revoke", revoke(&paths, &device, yes)?),
        Command::TrashList => {
            let r = ipc::call(
                &paths,
                json!({"op": "view", "view": "trashList", "params": {}}),
            )?;
            print("trash-list", &r, cli.json);
            Ok(ExitCode::SUCCESS)
        }
        Command::EmptyTrash { yes } => out("empty-trash", empty_trash(&paths, yes)?),
        Command::Import {
            folder,
            dest,
            dry_run,
            wait,
        } => {
            let source = absolute(&folder)?;
            let req = json!({"op": "import", "source": source, "dest": dest, "dryRun": dry_run});
            let r = share_cli::into(&paths, shared.as_deref(), req).map_err(|r| r.text)?;
            print("import", &r, cli.json);
            match wait {
                true => wait_all(&paths, &r, cli.json),
                false => Ok(ExitCode::SUCCESS),
            }
        }
        Command::RestoreRecovered(command) => restore_command(&paths, command, cli.json),
        Command::ImportRecovered(command) => {
            let (r, w) = match command {
                RecoveredCommand::Start {
                    kit,
                    kit_passphrase_file,
                    storage,
                    branch,
                    check,
                    wait,
                } => {
                    let req = json!({"op": "import-recovered", "kit": absolute(&kit)?,
                        "sources": storage.list()?, "branch": branch, "check": check});
                    // A look is worth nothing before its answer.
                    let w = wait || check;
                    (with_kit(&paths, req, kit_passphrase_file)?, w)
                }
                RecoveredCommand::Resume {
                    kit_passphrase_file,
                    storage,
                    wait,
                } => {
                    let req = json!({"op": "import-resume", "sources": storage.list()?});
                    (with_kit(&paths, req, kit_passphrase_file)?, wait)
                }
                RecoveredCommand::Status => (import_state(&paths)?, false),
                RecoveredCommand::Pause => {
                    (ipc::call(&paths, json!({"op": "import-pause"}))?, false)
                }
                RecoveredCommand::Cancel => {
                    (ipc::call(&paths, json!({"op": "import-cancel"}))?, false)
                }
            };
            if w {
                return wait_import(&paths, cli.json);
            }
            out("import-status", r)
        }
        Command::Compare { folder, dest, full } => {
            let made = absolute(&folder).and_then(|source| {
                let req = json!({"op": "compare", "source": source, "dest": dest, "full": full});
                ipc::call(&paths, req)
            });
            match made {
                Ok(r) => {
                    print("compare", &r, cli.json);
                    Ok(ExitCode::from(u8::from(r["same"] != true)))
                }
                Err(e) => {
                    refuse(&e, cli.json);
                    Ok(ExitCode::from(2))
                }
            }
        }
        Command::VersionLimit { rule, yes } => {
            out("version-limit", version_limit(&paths, rule, yes, cli.json)?)
        }
        Command::Versions { path } => tell(json!({"op": "versions", "path": path})),
        Command::RestoreVersion { path, revision } => tell(json!({
            "op": "restore-version", "path": path, "revision": revision})),
        Command::Access(a) => match a {
            AccessCommand::Add {
                name,
                source,
                endpoint,
                region,
                profile,
                virtual_hosted,
                target,
            } => {
                let mut req = json!({"op": "access-add", "name": name, "source": source,
                    "endpoint": endpoint, "region": region, "virtualHosted": virtual_hosted,
                    "target": target});
                if source.starts_with("s3://") {
                    let keys =
                        drive_recover::s3::profile_keys(profile.as_deref().unwrap_or("default"))
                            .map_err(|e| e.message)?;
                    req["accessKey"] = json!(keys.access_key);
                    req["secretKey"] = json!(keys.secret_key);
                }
                tell(req)
            }
            AccessCommand::Remove { name } => tell(json!({"op": "access-remove", "name": name})),
            AccessCommand::List => tell(json!({"op": "access-list"})),
            AccessCommand::Check { name } => {
                let r = ipc::call(&paths, json!({"op": "access-check", "name": name}))?;
                let failed = r["checks"]
                    .as_array()
                    .is_some_and(|c| c.iter().any(|c| c["lastCheck"]["passed"] != json!(true)));
                print("access-check", &r, cli.json);
                Ok(ExitCode::from(if failed { 3 } else { 0 }))
            }
        },
        Command::Watch => {
            use std::io::Write;
            let mut seen = drive_daemon::text::Watched::default();
            for event in drive_daemon::events::Events::open(&paths)? {
                let event = event?;
                let text = match cli.json {
                    true => format!("{event}\n"),
                    false => seen.words(&event),
                };
                // The reader of a pipe may have gone.
                let mut to = std::io::stdout().lock();
                if to.write_all(text.as_bytes()).and(to.flush()).is_err() {
                    break;
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Jobs { clear: true } => tell(json!({"op": "forget-jobs"})),
        Command::Jobs { clear: false } => tell(json!({"op": "jobs"})),
        Command::Restart { job } => tell(json!({"op": "restart", "job": job})),
        Command::Verify { stop: true, .. } => {
            let r = ipc::call(&paths, json!({"op": "verify-all-stop"}))?;
            if cli.json {
                println!("{r}");
            } else if r["stopped"] == true {
                println!("{}", text::verified(&r["result"]));
            } else {
                println!("No check of all files goes on.");
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Verify {
            all_unverified: true,
            ..
        } => verify_all(&paths, cli.json),
        Command::Verify { path, version, .. } => {
            let r = ipc::call(
                &paths,
                json!({"op": "verify", "path": path, "version": version}),
            )?;
            print("verify", &r, cli.json);
            Ok(ExitCode::from(if r["verified"] == true { 0 } else { 3 }))
        }
        Command::ChangePassphrase {
            passphrase_file,
            new_passphrase_file,
        } => tell(
            json!({"op": "change-passphrase", "passphrase": passphrase(passphrase_file, "present passphrase", false)?,
                   "newPassphrase": passphrase(new_passphrase_file, "new passphrase", true)?}),
        ),
        Command::Pause { job } => tell(json!({"op": "pause", "job": job})),
        Command::Resume { job } => tell(json!({"op": "resume", "job": job})),
        Command::Cancel { job } => tell(json!({"op": "cancel", "job": job})),
        Command::Wait {
            job,
            timeout,
            through_pauses,
        } => wait(&paths, job, timeout, through_pauses, cli.json),
    }
}

#[derive(Subcommand)]
enum LimitCommand {
    /// Keep every version: the default.
    All,
    /// Keep the newest versions of each file, the current one among them.
    Last { versions: u64 },
    /// Keep each earlier version until so many days after it was replaced.
    Days { days: u64 },
    /// Agree to the rule that waits, after another look at what it takes.
    Confirm,
}

#[derive(Subcommand)]
enum GcCommand {
    /// Compute, sign and submit a plan; prints its dry run.
    Plan {
        /// First purge what has been in trash longer than the trash period.
        /// Without --yes it only lists that and changes nothing.
        #[arg(long)]
        expire_trash: bool,
        /// Confirm that the history of the listed items is removed forever.
        #[arg(long)]
        yes: bool,
    },
    /// List the plans and whether deletion is halted.
    List,
    /// Cancel a pending or stale plan; a stale plan halts deletion until
    /// it is canceled.
    Cancel { plan: String },
}

/// Where an old vault is.
#[derive(clap::Args)]
struct OldStorage {
    /// The storage of the old vault: a folder that holds it or a copy of
    /// it, or s3://bucket/prefix. Give several to combine copies.
    #[arg(long = "source")]
    sources: Vec<String>,
    #[arg(long)]
    endpoint: Option<String>,
    #[arg(long)]
    region: Option<String>,
    /// The profile of the local AWS-compatible credential file.
    #[arg(long)]
    profile: Option<String>,
    /// Put the bucket in the host name instead of the path.
    #[arg(long)]
    virtual_hosted: bool,
}

impl OldStorage {
    fn list(self) -> Result<Vec<Value>, String> {
        let one = |source: &String| {
            if !source.starts_with("s3://") {
                return Ok(json!({"source": absolute(Path::new(source))?}));
            }
            let profile = self.profile.as_deref().unwrap_or("default");
            let keys = drive_recover::s3::profile_keys(profile).map_err(|e| e.message)?;
            Ok(
                json!({"source": source, "endpoint": self.endpoint, "region": self.region,
                "virtualHosted": self.virtual_hosted, "accessKey": keys.access_key,
                "secretKey": keys.secret_key}),
            )
        };
        self.sources.iter().map(one).collect()
    }
}

#[derive(Subcommand)]
enum RestoreCommand {
    /// Start it. The folder must be new or empty.
    Start {
        /// The recovery kit of the vault.
        #[arg(long, value_name = "FILE")]
        kit: PathBuf,
        /// Reads the passphrase of the kit from the first line of a file.
        #[arg(long, value_name = "FILE")]
        kit_passphrase_file: Option<PathBuf>,
        #[command(flatten)]
        storage: OldStorage,
        /// The folder to restore into.
        #[arg(long, value_name = "DIR")]
        output: Option<PathBuf>,
        /// The branch to follow when the history has a fork.
        #[arg(long, value_name = "DIGEST")]
        branch: Option<String>,
        /// A saved head checkpoint, which shows a rollback.
        #[arg(long, value_name = "FILE")]
        checkpoint: Option<PathBuf>,
        /// Only this file or folder of the vault.
        #[arg(long)]
        path: Option<String>,
        /// Leave earlier versions out.
        #[arg(long)]
        current_only: bool,
        #[arg(long)]
        include_trash: bool,
        /// Start without enough free space.
        #[arg(long)]
        ignore_space: bool,
        /// Only say what is there, and write nothing.
        #[arg(long)]
        check: bool,
        /// Wait for the end. The exit status is that of `drive-recover`, or 4
        /// canceled, 5 it needs you, 6 paused.
        #[arg(long)]
        wait: bool,
    },
    /// Say how far it is, and what was not restored.
    Status,
    Pause,
    /// Go on after a pause, a check, a question or an incomplete restore.
    Resume {
        #[arg(long, value_name = "FILE")]
        kit_passphrase_file: Option<PathBuf>,
        #[command(flatten)]
        storage: OldStorage,
        #[arg(long, value_name = "DIR")]
        output: Option<PathBuf>,
        #[arg(long, value_name = "DIGEST")]
        branch: Option<String>,
        #[arg(long)]
        ignore_space: bool,
        #[arg(long)]
        wait: bool,
    },
    /// Give it up. The files that are whole stay.
    Cancel,
}

/// The state of the restore, with everything that was not restored.
fn restore_state(paths: &Paths) -> Result<Value, String> {
    let mut all = ipc::call(paths, json!({"op": "restore-status"}))?;
    let mut from = 0;
    loop {
        from += 200;
        let left = |k: &str| all[k].as_u64().unwrap_or(0) > from;
        if !left("problemCount") && !left("notRestoredCount") {
            return Ok(all);
        }
        let mut next = ipc::call(paths, json!({"op": "restore-status", "from": from}))?;
        for k in ["problems", "notRestored"] {
            if let (Some(list), Some(more)) = (all[k].as_array_mut(), next[k].as_array_mut()) {
                list.append(more);
            }
        }
    }
}

fn wait_restore(paths: &Paths, json_out: bool) -> Result<ExitCode, String> {
    loop {
        let r = restore_state(paths)?;
        let code = r["outcome"]["code"].as_u64().unwrap_or(0) as u8;
        let code = match r["state"].as_str().unwrap_or("") {
            "complete" | "incomplete" | "checked" => code,
            // The reader has a code for what it found.
            "blocked" | "needsBranch" if code != 0 => code,
            "blocked" | "needsBranch" | "needsPassphrase" | "needsKeys" => 5,
            "canceled" => 4,
            "paused" => 6,
            _ => {
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
        };
        print("restore-status", &r, json_out);
        return Ok(ExitCode::from(code));
    }
}

/// Asks how a new vault is deployed. The first choice that fits the storage
/// is the one that Enter takes. Without consent no vault is made.
fn ask_profile(offer: &Value) -> Result<(Option<String>, bool), String> {
    let all = offer["choices"].as_array().cloned().unwrap_or_default();
    let fits: Vec<&Value> = all.iter().filter(|c| c["fits"] == true).collect();
    let word = |c: &Value, k: &str| c[k].as_str().unwrap_or("").to_string();
    let Some(first) = fits.iter().position(|c| c["id"] == offer["suggested"]) else {
        return Ok((None, false));
    };
    eprintln!("Where the files are kept:");
    for (i, c) in fits.iter().enumerate() {
        eprintln!(
            "  {}. {}. {}",
            i + 1,
            word(c, "title"),
            word(c, "guarantee")
        );
    }
    let mut chosen = first;
    if fits.len() > 1 {
        eprint!("Choose a number [{}]: ", first + 1);
        let typed = line()?;
        if !typed.trim().is_empty() {
            let n = typed.trim().parse::<usize>().ok();
            chosen = n
                .filter(|n| (1..=fits.len()).contains(n))
                .ok_or("that is none of the choices")?
                - 1;
        }
    }
    let depends = offer["depends"].as_str().unwrap_or("");
    if !agrees(&format!("{depends}\nDo you agree?"))? {
        return Err("no vault was made".into());
    }
    Ok((Some(word(fits[chosen], "id")), true))
}

/// Runs a drill to its end, or shows the last one.
fn drill(
    paths: &Paths,
    kit: Option<PathBuf>,
    read_path: Option<String>,
    passphrase: Option<PathBuf>,
    json_out: bool,
) -> Result<ExitCode, String> {
    let run = kit.is_some();
    let before = drive_client::system_clock();
    if let Some(kit) = kit {
        let req = json!({"op": "drill", "kit": absolute(&kit)?, "name": read_path});
        with_kit(paths, req, passphrase)?;
    }
    let r = loop {
        let r = ipc::call(paths, json!({"op": "drill-status"}))?;
        if !run || r["running"] != true {
            break r;
        }
        std::thread::sleep(Duration::from_millis(300));
    };
    if run && r["last"]["at"].as_u64().is_none_or(|at| at < before) {
        return Err("the recovery drill was stopped before its end; nothing was proved".into());
    }
    print("drill", &r, json_out);
    let failed = r["last"]["passed"] == false;
    Ok(ExitCode::from(if failed { 3 } else { 0 }))
}

fn restore_command(
    paths: &Paths,
    command: RestoreCommand,
    json_out: bool,
) -> Result<ExitCode, String> {
    let full = |p: Option<PathBuf>| p.map(|p| absolute(&p)).transpose();
    let (r, w) = match command {
        RestoreCommand::Start {
            kit,
            kit_passphrase_file,
            storage,
            output,
            branch,
            checkpoint,
            path,
            current_only,
            include_trash,
            ignore_space,
            check,
            wait,
        } => {
            let req = json!({"op": "restore-recovered", "kit": absolute(&kit)?,
                "sources": storage.list()?, "destination": full(output)?, "branch": branch,
                "checkpoint": full(checkpoint)?, "path": path, "currentOnly": current_only,
                "includeTrash": include_trash, "ignoreSpace": ignore_space, "check": check});
            (with_kit(paths, req, kit_passphrase_file)?, wait || check)
        }
        RestoreCommand::Resume {
            kit_passphrase_file,
            storage,
            output,
            branch,
            ignore_space,
            wait,
        } => {
            let req = json!({"op": "restore-resume", "sources": storage.list()?,
                "destination": full(output)?, "branch": branch, "ignoreSpace": ignore_space});
            (with_kit(paths, req, kit_passphrase_file)?, wait)
        }
        RestoreCommand::Status => (restore_state(paths)?, false),
        RestoreCommand::Pause => (ipc::call(paths, json!({"op": "restore-pause"}))?, false),
        RestoreCommand::Cancel => (ipc::call(paths, json!({"op": "restore-cancel"}))?, false),
    };
    if w {
        return wait_restore(paths, json_out);
    }
    print("restore-status", &r, json_out);
    Ok(ExitCode::SUCCESS)
}

#[derive(Subcommand)]
enum RecoveredCommand {
    /// Start it. It can start before the new vault exists, and goes on when
    /// `drive create-vault` made it.
    Start {
        /// The recovery kit of the old vault.
        #[arg(long, value_name = "FILE")]
        kit: PathBuf,
        /// Reads the passphrase of the kit from the first line of a file.
        #[arg(long, value_name = "FILE")]
        kit_passphrase_file: Option<PathBuf>,
        #[command(flatten)]
        storage: OldStorage,
        /// The branch to follow when the old history has a fork.
        #[arg(long, value_name = "DIGEST")]
        branch: Option<String>,
        /// Only open the old vault and say what it holds.
        #[arg(long)]
        check: bool,
        /// Wait for the end. Exit status: 0 all is there, 3 something was
        /// left out, 4 canceled, 5 it needs you, 6 locked or paused.
        #[arg(long)]
        wait: bool,
    },
    /// Say how far it is, and what was left out.
    Status,
    Pause,
    /// Go on after a pause, a check or a problem.
    Resume {
        #[arg(long, value_name = "FILE")]
        kit_passphrase_file: Option<PathBuf>,
        #[command(flatten)]
        storage: OldStorage,
        #[arg(long)]
        wait: bool,
    },
    /// Give it up. What came already stays in the vault.
    Cancel,
}

/// The state of the import, with every problem and not only the first page.
fn import_state(paths: &Paths) -> Result<Value, String> {
    let mut all = ipc::call(paths, json!({"op": "import-status"}))?;
    loop {
        let have = all["problems"].as_array().map_or(0, Vec::len);
        if have as u64 >= all["problemCount"].as_u64().unwrap_or(0) {
            return Ok(all);
        }
        let mut next = ipc::call(paths, json!({"op": "import-status", "problemsFrom": have}))?;
        let more = next["problems"].as_array_mut().map(std::mem::take);
        match (more, all["problems"].as_array_mut()) {
            (Some(mut more), Some(list)) if !more.is_empty() => list.append(&mut more),
            _ => return Ok(all),
        }
    }
}

fn wait_import(paths: &Paths, json_out: bool) -> Result<ExitCode, String> {
    loop {
        let r = import_state(paths)?;
        let code = match r["state"].as_str().unwrap_or("") {
            "complete" if r["problemCount"] != 0 => 3,
            "complete" | "checked" | "waitingForVault" => 0,
            "canceled" => 4,
            "blocked" | "needsPassphrase" | "needsKeys" => 5,
            "locked" | "paused" => 6,
            _ => {
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
        };
        print("import-status", &r, json_out);
        return Ok(ExitCode::from(code));
    }
}

#[derive(Subcommand)]
enum AccessCommand {
    /// Add a read path: a directory that holds a copy of a recovery root,
    /// or s3://bucket/prefix with read-only credentials from a profile of
    /// the local AWS-compatible credential file. The daemon keeps them in
    /// its keystore and never sends them to the service.
    Add {
        name: String,
        #[arg(long)]
        source: String,
        #[arg(long)]
        endpoint: Option<String>,
        #[arg(long)]
        region: Option<String>,
        /// The credential profile to copy into the keystore.
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        virtual_hosted: bool,
        /// The storage target of the service that this root copies, when
        /// its location does not show it.
        #[arg(long)]
        target: Option<String>,
    },
    /// Remove a read path.
    Remove { name: String },
    /// List the read paths and their last checks.
    List,
    /// Check one read path, or all: verify the history in the root, find
    /// the revision it covers and authenticate a sample of objects.
    Check { name: Option<String> },
}

/// An error can hold a name, and a table of several lines.
fn clean_lines(e: &str) -> String {
    e.lines().map(text::clean).collect::<Vec<_>>().join("\n")
}

/// Says why something was not done.
fn refuse(why: &str, json_out: bool) {
    if json_out {
        println!("{}", json!({"ok": false, "error": why}));
    } else {
        eprintln!("drive: {}", clean_lines(&text::refusal(why)));
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json_out = cli.json;
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            refuse(&e, json_out);
            ExitCode::from(1)
        }
    }
}
