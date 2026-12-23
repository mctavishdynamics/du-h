# The desktop window

`drive-desktop` controls the per-user daemon (`drive daemon`). It holds no key and
no transfer: closing it stops nothing.

`cargo xtask install-desktop`, run at the root of the repository, builds and installs it
with its daemon. To build only the window, run `cargo build --release` here. On Arch it needs the package
`libxkbcommon-x11` beside a Vulkan driver.

`crates/drive-service/tests/desktop_app.rs` drives the built window on a virtual
display. `cargo xtask test-setup` prepares it: `DRIVE_TEST_DESKTOP` names the window and
`DRIVE_TEST_XDOTOOL` names xdotool.
