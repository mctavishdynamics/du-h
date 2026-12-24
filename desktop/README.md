# The desktop window

`drive-desktop` controls the per-user daemon (`drive daemon`). It holds no key and
no transfer: closing it stops nothing.

`cargo xtask install-desktop`, run at the root of the repository, builds and installs it
with its daemon. `cargo xtask uninstall-desktop` removes them again and
leaves the keys and the state. Settings then shows the commit that the window was built
from, and `with changes` when the sources were not as committed.
To build only the window, run `cargo build --release` here. On Arch it needs the package
`libxkbcommon-x11` beside a Vulkan driver.

`crates/drive-service/tests/desktop_app.rs` drives the built window on a virtual
display. `cargo xtask test-setup` prepares it: `DRIVE_TEST_DESKTOP` names the window and
`DRIVE_TEST_XDOTOOL` names xdotool.

## Before a release

- `cargo test` here, and `desktop_app` and `desktop_setup` at `DESK_SIZE=1280x800` and
  `DESK_SIZE=1500x900`.
- `a_screen_reader_follows_the_arrows` sees that the row and the menu item under the cursor are
  what a screen reader is led to, with the names below. It cannot hear whether they are spoken well:
- **A pass with Orca by a person**, before each release that changed the window. Take a vault for
  trying, with a folder and two files in it. Start the window locked, then Orca (`orca`), and
  look at nothing:

  | Do | Hear |
  | --- | --- |
  | Open the window | "Unlock passphrase", a text field that hides what you type |
  | Type a wrong passphrase, Enter | an alert that says it is wrong; no letter of what you typed |
  | Type the right one, Enter | "Files", a list |
  | Down, until a folder | "Folder", its name, its place such as "1 of 3", and that it is selected |
  | Down, until a file | first its state, such as "Stored and committed", then name, size, time |
  | Down, until a file with the mark of a conflict, where there is one | the same, then "Conflict: two devices changed this file, and both are kept" |
  | Shift+Down | the next row; then Tab to the button "Actions for 2 selected items" |
  | On one file: Shift+F10, Down, Down | "Actions", a menu, and the name of each item as you reach it |
  | Escape | the file again, not silence |
  | F2, type a name, Enter | the title of the dialog, the field with the name, then the row with its new name |
  | Delete, then Ctrl+Z | "... is in the trash.", then "The last change is taken back." |
  | Ctrl+U, choose a file | "Uploading 1 file." without a key pressed |
  | Tab through the whole page, Shift+Tab back | every button by its name, none twice, none silent |
  | Ctrl+L | "Unlock passphrase" again; while a transfer goes on first "Lock now?", and Ctrl+L once more locks |

  It passes when each line was heard and nothing had to be guessed. What was silent, wrong or said
  twice is a fault to repair before the release. Write one line below for each pass.

  | Date | Window (Settings, Built from) | Orca | What was wrong |
  | --- | --- | --- | --- |
  | *none yet* | | | |
