#!/bin/sh
# Build a Debian/Ubuntu package of zemterm from the release binaries:
#
#   cargo build --release --locked
#   cargo build --release --locked -p zemterm-agent --target x86_64-unknown-linux-musl
#   packaging/deb.sh                 # -> target/debian/zemterm_VERSION_amd64.deb
#
# The package needs the glibc that zemterm was built against, so build on the oldest system it
# should run on (the release workflow uses Ubuntu 22.04: Ubuntu 22.04+ and Debian 12+).
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
arch=$(dpkg --print-architecture)
maintainer="Olle Hällnäs <84480607+OlleHall@users.noreply.github.com>"
bin=target/release/zemterm
agent=target/x86_64-unknown-linux-musl/release/zemterm-agent

# The agent is copied to other computers, which run x86_64 (see README).
[ "$arch" = amd64 ] || { echo "deb.sh: only amd64 is packaged" >&2; exit 1; }
for f in "$bin" "$agent"; do
    [ -x "$f" ] || { echo "deb.sh: $f is missing, build it first" >&2; exit 1; }
done

out=target/debian
root=$out/root
rm -rf "$root"
mkdir -p "$root/DEBIAN"

install -Dm755 "$bin" "$root/usr/bin/zemterm"
install -Dm755 packaging/zemtermwrap "$root/usr/bin/zemtermwrap"
install -Dm755 "$agent" "$root/usr/lib/zemterm/zemterm-agent"
install -Dm644 packaging/zemterm.desktop "$root/usr/share/applications/zemterm.desktop"

doc=$root/usr/share/doc/zemterm
install -d "$doc"
gzip -9n < README.md > "$doc/README.md.gz"
gzip -9n < README.sv.md > "$doc/README.sv.md.gz"
date=$(date -R -d "@$(git log -1 --format=%ct 2>/dev/null || date +%s)")
printf 'zemterm (%s) unstable; urgency=medium\n\n  * Release %s, see https://github.com/OlleHall/zemterm/releases\n\n -- %s  %s\n' \
    "$version" "$version" "$maintainer" "$date" | gzip -9n > "$doc/changelog.gz"
{
    cat <<EOF
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: zemterm
Source: https://github.com/OlleHall/zemterm

Files: *
Copyright: 2026 Olle Hällnäs
License: MIT or Apache-2.0

License: Apache-2.0
 On Debian systems, the full text of the Apache License, Version 2.0 is in
 /usr/share/common-licenses/Apache-2.0.

License: MIT
EOF
    sed -e 's/^$/./' -e 's/^/ /' LICENSE-MIT
} > "$doc/copyright"

# The lowest glibc the binary asks for.
glibc=$(objdump -T "$bin" | grep -oE 'GLIBC_[0-9.]+' | sed 's/GLIBC_//' | sort -Vu | tail -n 1)
size=$(du -sk --exclude=DEBIAN "$root" | cut -f1)

# winit loads X11 or Wayland at run time, so these are not linked: XWayland is enough on a
# Wayland desktop, so the X11 libraries are needed and the Wayland ones recommended.
cat > "$root/DEBIAN/control" <<EOF
Package: zemterm
Version: $version
Architecture: $arch
Maintainer: $maintainer
Installed-Size: $size
Depends: libc6 (>= $glibc), libgcc-s1, libx11-6, libx11-xcb1, libxcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0
Recommends: libwayland-client0, libwayland-cursor0, openssh-client, fontconfig
Suggests: alsa-utils, tmux, python3-dbus, python3-gi
Section: x11
Priority: optional
Homepage: https://github.com/OlleHall/zemterm
Description: fast tabbed terminal emulator, with tabs that live on remote hosts
 zemterm is a terminal emulator with tabs, written in Rust, without Qt or GTK.
 .
 It has remote tabs over ssh with the host's tmux sessions in the menu, tab
 groups, and --connect windows whose tabs run on another computer and stay
 there like in tmux when the window is closed or the connection breaks.
 Pictures and files can be pasted into Claude Code and Codex, also on another
 computer, and speech can be typed through a Whisper server. Tabs turn red
 while a program runs as root. Konsole's color schemes are included.
 English or Swedish.
EOF
(cd "$root" && find usr -type f -exec md5sum {} + | sort -k 2) > "$root/DEBIAN/md5sums"

deb=$out/zemterm_${version}_$arch.deb
dpkg-deb --root-owner-group -Zxz --build "$root" "$deb" >/dev/null
rm -rf "$root"
echo "$deb"
