#!/bin/sh
# Installs or updates the drive of this folder for the current user, without
# rights of an administrator: the command `drive` with its daemon as a systemd
# user service, the window `drive-desktop` and the recovery reader. It puts
# them where `cargo xtask install-desktop` does. Keys and state stay.
set -eu
cd "$(dirname "$0")"
[ "$(id -u)" != 0 ] || { echo "run this as the user who will use the drive, not as root" >&2; exit 1; }
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
units="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
put() { # <file> <place> <mode>; a running program keeps its old file
  mkdir -p "$(dirname "$2")"
  cp "$1" "$2.new"
  chmod "$3" "$2.new"
  mv -f "$2.new" "$2"
  echo "  $2"
}
for p in drive drive-desktop drive-recover; do put "$p" "$bin/$p" 755; done
put share/drive-daemon.service "$units/drive-daemon.service" 644
put share/drive.svg "$data/icons/hicolor/scalable/apps/drive.svg" 644
sed "s|^Exec=drive-desktop\$|Exec=\"$bin/drive-desktop\"|" share/drive.desktop >share/drive.desktop.part
put share/drive.desktop.part "$data/applications/drive.desktop" 644
rm share/drive.desktop.part
if systemctl --user show-environment >/dev/null 2>&1; then
  systemctl --user daemon-reload
  systemctl --user enable --quiet drive-daemon.service
  systemctl --user restart drive-daemon.service
  sleep 1
  systemctl --user is-active --quiet drive-daemon.service || {
    echo "the daemon was installed but does not run; see: journalctl --user -u drive-daemon" >&2
    exit 1
  }
else
  echo "Note: systemd does not run for this user. Start the daemon yourself with: drive daemon"
fi
echo
echo "Installed. Open Drive from the menu of your desktop, or run drive-desktop."
case ":$PATH:" in *":$bin:"*) ;; *) echo "Note: $bin is not in your PATH." ;; esac
