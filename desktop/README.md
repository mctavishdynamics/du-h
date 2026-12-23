# The desktop window

`drive-desktop` controls the per-user daemon (`drive daemon`). It holds no key and
no transfer: closing it stops nothing.

Build it with `cargo build --release` in this folder. On Arch it needs the package
`libxkbcommon-x11` beside a Vulkan driver.

`crates/drive-service/tests/desktop_app.rs` drives the built window on a virtual
display. It runs when `DRIVE_TEST_DESKTOP` names the window and `DRIVE_TEST_XDOTOOL`
names xdotool.
