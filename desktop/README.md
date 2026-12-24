# The desktop window

`drive-desktop` controls the per-user daemon (`drive daemon`). It holds no key and
no transfer: closing it stops nothing.

`cargo xtask install-desktop`, run at the root of the repository, builds and installs it
with its daemon. `cargo xtask uninstall-desktop` removes them again and
leaves the keys and the state. To build only the window, run `cargo build --release` here. On Arch it needs the package
`libxkbcommon-x11` beside a Vulkan driver.

`crates/drive-service/tests/desktop_app.rs` drives the built window on a virtual
display. `cargo xtask test-setup` prepares it: `DRIVE_TEST_DESKTOP` names the window and
`DRIVE_TEST_XDOTOOL` names xdotool.

## Before a release

- `cargo test` here, and `desktop_app` and `desktop_setup` at `DESK_SIZE=1280x800` and
  `DESK_SIZE=1500x900`.
- **Open: a pass with Orca by a person.** Nobody has done it yet. The tests see that GPUI names
  the row and the menu item under the cursor as the active descendant; whether Orca speaks them
  well has not been heard. Go through unlocking, moving through a folder with the arrows, the
  actions menu, a rename, an upload and locking, and write the date, the versions of the window
  and of Orca, and what was wrong here.
