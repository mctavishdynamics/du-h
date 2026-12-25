# macOS and Windows

The drive is supported on Linux. The code for macOS and Windows is written, but it has never run on a Mac or
on a real Windows. This page says what was tried and what you do on the real system to finish it. Until every
step below passed there, do not keep files with it that you have nowhere else.

## What works where

| | Linux | Windows | macOS |
| --- | --- | --- | --- |
| Recovery readers (Rust and Go) | yes | ran in wine | compiled only |
| Daemon and `drive` | yes | ran in wine | type-checked only |
| Unlock with the keystore | Secret Service | Credential Manager, one test in wine | Keychain, type-checked only |
| Notices | yes | not seen yet | not seen yet |
| Lock with the screen | yes | only its messages, as a test sends them | type-checked only |
| Start at a sign-in | systemd | registry entry, tried in wine | launchd, type-checked only |
| Previews, video copies, text of PDF and Office files | yes | off until the sandbox proves itself | the same |
| Synchronized folders | yes | ran in wine | off until you try it: its code passed the tests on Linux, but for the calls that only macOS has |
| Vault as a folder (`drive mount`) | yes | does not exist | does not exist |
| Window | yes | see below | see below |

Wine is not Windows. It has no app containers, keeps access lists only roughly and does not tell of a screen
lock. A test that passed in wine shows that the programs fit together, and not what Windows allows or refuses.

The window builds for Windows with the GNU tools. In wine it starts and then ends, because wine gives it no
DirectX renderer, so nobody has seen it. For macOS it was only type-checked, without the shaders, which need the
compiler of Xcode. Its general keys are the ones of Linux, with Control; only the text fields know Command.

## Finish it on Windows

You need Windows 10 22H2 or 11, the Visual Studio Build Tools with the C++ workload, Rust from rustup, Go, and
Git with `core.autocrlf` set to `false`: the fixtures are bytes. Sign in as an ordinary user.

1. Run the tests, one line after the other:

   ```powershell
   $env:DRIVE_TEST_ALLOW_SKIP = "1"
   cargo test -p drive-system
   cargo test -p drive-recover
   cargo test -p drive-files
   cargo test -p drive-daemon
   cd readers\go; go test ./...
   ```

   Two of `drive-system` matter most, because wine skips their proof:
   `a_program_inside_reaches_nothing_or_does_not_start` (the app container) and
   `what_is_private_is_closed_to_others` (the access lists).
2. Build `drive.exe` with `cargo build --release -p drive-daemon --bin drive`, and the window with
   `cargo build --release` in `desktop`. Put `drive.exe` and `drive-desktop.exe` into one folder.
3. Run `drive autostart on`, sign out and in, and look with `drive status`. A console may flash for a moment.
4. Create a vault on a test server. Upload, download, lock, unlock. End `drive.exe` in the Task Manager during a
   large upload and start it again: the upload must go on.
5. Sign in as a second user of the computer. That user must not open `%LOCALAPPDATA%\Drive` of the first, and
   `drive status` must find no daemon.
6. Run `drive screen-lock on` and press Windows+L. The vault must be locked when you come back.
7. Turn on the unlock with the keystore, sign out and in: the vault opens by itself.
8. Put FFmpeg into `C:\Program Files\ffmpeg` (with `bin\ffmpeg.exe`) and Poppler into `C:\Program Files\poppler`
   (with `Library\bin\pdftotext.exe`). Start the daemon in a terminal. If it says that no sandbox can be made,
   previews stay off; that is right until the reason is found. Otherwise upload a picture, a video and a PDF,
   and look at their previews.
9. Synchronize a folder. Rename, delete and change files on both sides, also while Word has one open, and with
   names such as `con.txt` in the vault: `drive sync list` must name them and leave them alone.
10. Start an upload that stops for a reason, such as one from a file that you remove. A notice must come, and a
    click on it must open the transfers.

`.github/workflows/desktop.yml` builds a package for each push to `main`, and only starts its programs there.

Then the programs need a signature and an installer. Neither exists. The installer should put them below
`C:\Program Files`, where only an administrator changes them.

## Finish it on macOS

You need the Xcode command line tools (`xcode-select --install`), Rust, Go, and Homebrew for the decoders.

1. Run the same tests as above. `cargo test -p drive-files` runs all tests of the synchronized folders with the code
   of macOS, in temporary folders. The disk must have APFS, which every Mac of the last years has.
2. Build with `cargo build --release -p drive-daemon --bin drive`, and the window with `cargo build --release` in
   `desktop`. Put both into one folder.
3. Run `drive autostart on`. It writes `~/Library/LaunchAgents/drive.daemon.plist`. Sign out and in, and look with
   `drive status`.
4. Do steps 4 to 7 of Windows. The state is in `~/Library/Application Support/Drive`, and the screen locks with
   Control+Command+Q. The Keychain may ask once for each new build, because the program has no signature.
5. Install the decoders with `brew install ffmpeg poppler` and do step 8. The sandbox is
   `crates/drive-system/src/macos/sandbox.rs`. Apple calls `sandbox-exec` deprecated. If a library is refused,
   the system log names it: `log stream --predicate 'sender == "Sandbox"'`. Allow that one path for reading and
   nothing more, and the probe must still find everything closed.
6. A click on a notice opens nothing. The package has an application bundle, `Drive.app`, but no signature and
   no notarization by Apple.

7. Folder synchronization is off, because it changes files of yours and never ran on a Mac. When all tests of step 1
   passed, start the daemon in a terminal with `DRIVE_UNTRIED_SYNC=1 drive daemon` and do step 9 of Windows with a
   folder of copies. Three calls are new there: the identifier of the disk, whether another program has a file open,
   and the exchange of two files. Restart the Mac once: the synchronization must go on and not ask for its folder.
   Then take the condition for macOS out of `missing_here` in `crates/drive-files/src/sync.rs`. Tags and other marks
   of the Finder are not synchronized, and a new version of a file does not keep them.

On Linux the same tests run with the code of macOS so:

```sh
RUSTFLAGS='--cfg drive_sync_walk' CARGO_TARGET_DIR=target/walk cargo test -p drive-files --test sync
```

## Try the Windows programs on Linux

With wine, a linker for `x86_64-pc-windows-gnu` and that Rust target:

```sh
cargo build -p drive-daemon --bin drive --target x86_64-pc-windows-gnu
DRIVE_TEST_WINDOWS_CLIENT=$PWD/target/x86_64-pc-windows-gnu/debug/drive.exe \
  cargo test -p drive-service --test windows_client
```

It makes a vault, sends and fetches a file, synchronizes a folder, locks, starts again, and restores the result
with the recovery reader. Set `WINEPREFIX` to a folder of its own.

`.github/workflows/platforms.yml` runs the tests on both real systems, when somebody starts it by hand under Actions
on GitHub. It has not run yet.
