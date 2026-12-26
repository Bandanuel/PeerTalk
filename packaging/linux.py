"""Package the x86_64 binary on Linux or a cross-build host. Python 3.11+."""
import argparse
import hashlib
import io
import os
from pathlib import Path
from struct import pack, unpack_from
import tarfile
import tomllib
import zlib

ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text("utf8"))["package"]["version"].replace("-", "~", 1)
EPOCH = int(os.environ.get("SOURCE_DATE_EPOCH", "1704067200"))
BLOCK = 131072
DESKTOP = b"""[Desktop Entry]
Type=Application
Name=PeerTalk
Comment=Peer-to-peer chat and voice calls
Exec=peertalk
Icon=peertalk
Terminal=false
Categories=Network;Chat;InstantMessaging;
"""
RUNTIME_SHA256 = "617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46"


def metadata(data):
    if not 0 < len(data) <= 8192:
        raise ValueError("metadata does not fit a single SquashFS block")
    return pack("<H", len(data) | 0x8000) + data


def squash(files):
    """Flat SquashFS v4. Small directory, one uid, no fragments or xattrs."""
    disk = bytearray(96)
    inodes = bytearray()
    directory = bytearray(pack("<III", len(files) - 1, 0, 1))
    for i, (name, (content, mode)) in enumerate(sorted(files.items()), 1):
        encoded = name.encode("ascii")
        directory += pack("<HhHH", len(inodes), i - 1, 2, len(encoded) - 1) + encoded
        inodes += pack("<4H2I", 2, mode, 0, 0, EPOCH, i)
        inodes += pack("<4I", len(disk), 0xffffffff, 0, len(content))
        for pos in range(0, len(content), BLOCK):
            b = content[pos:pos + BLOCK]
            data = zlib.compress(b, 9)
            if len(data) < len(b):
                disk += data
                inodes += pack("<I", len(data))
            else:
                disk += b
                inodes += pack("<I", len(b) | (1 << 24))
    root = len(inodes)
    inodes += pack("<4H2I", 1, 0o755, 0, 0, EPOCH, len(files) + 1)
    inodes += pack("<IIHHI", 0, 2, len(directory) + 3, 0, len(files) + 2)
    inode_table = len(disk)
    disk += metadata(inodes)
    dir_table = len(disk)
    disk += metadata(directory)
    id_block = len(disk)
    disk += metadata(pack("<I", 0))
    ids = len(disk)
    disk += pack("<Q", id_block)
    none = (1 << 64) - 1
    disk[:96] = pack("<5I6H8Q", 0x73717368, len(files) + 1, EPOCH, BLOCK, 0,
                     1, 17, 0xA11, 1, 4, 0, root, len(disk), ids, none,
                     inode_table, dir_table, id_block, none)
    return disk + bytes(-len(disk) % 4096)


def tar(files):
    output = io.BytesIO()
    with tarfile.open(mode="w:xz", fileobj=output, format=tarfile.GNU_FORMAT) as archive:
        for path, (content, mode) in sorted(files.items()):
            entry = tarfile.TarInfo("./" + path)
            entry.mtime, entry.mode, entry.size = EPOCH, mode, len(content)
            entry.uname = entry.gname = "root"
            archive.addfile(entry, io.BytesIO(content))
    return output.getvalue()


def deb(files):
    size = sum((len(data) + 1023) // 1024 for data, _ in files.values())
    control = f"""Package: peertalk
Version: {VERSION}
Architecture: amd64
Maintainer: PeerTalk contributors <noreply@users.noreply.github.com>
Homepage: https://github.com/Bandanuel/PeerTalk
Section: net
Priority: optional
Installed-Size: {size}
Depends: libc6 (>= 2.35), libgcc-s1, libasound2 | libasound2t64, libfontconfig1, libxkbcommon0, libsecret-tools, zenity | kdialog, libwayland-client0 | libx11-6
Recommends: libnotify-bin, libglib2.0-bin, pipewire-alsa, xdg-desktop-portal, python3-gi, python3-gst-1.0, gir1.2-gstreamer-1.0, gir1.2-gst-plugins-base-1.0, gstreamer1.0-pipewire, gstreamer1.0-plugins-base, pulseaudio-utils, fonts-dejavu-core
Description: PeerTalk peer-to-peer chat and voice calls
 Desktop client for encrypted conversations, group calls and screen sharing.
 Requires an unlocked Secret Service keyring.
""".encode()
    archive = bytearray(b"!<arch>\n")
    for name, data in [("debian-binary", b"2.0\n"),
                       ("control.tar.xz", tar({"control": (control, 0o644)})),
                       ("data.tar.xz", tar(files))]:
        archive += f"{name:<16}{EPOCH:<12}{0:<6}{0:<6}{'100644':<8}{len(data):<10}\x60\n".encode()
        archive += data
        if len(data) % 2:
            archive += b"\n"
    return archive


def build(binary, runtime, dest):
    elf, stub = binary.read_bytes(), runtime.read_bytes()
    if elf[:6] != b"\x7fELF\x02\x01" or elf[18:20] != b"\x3e\0":
        raise ValueError("expected x86_64 ELF")
    if hashlib.sha256(stub).hexdigest() != RUNTIME_SHA256 or stub[8:11] != b"AI\x02":
        raise ValueError("AppImage runtime hash mismatch. Verify the archive before updating the pin.")
    if unpack_from("<Q", stub, 40)[0] + unpack_from("<H", stub, 58)[0] * unpack_from("<H", stub, 60)[0] != len(stub):
        raise ValueError("unexpected runtime length")
    dest.mkdir(parents=True, exist_ok=True)
    icon = ((ROOT / "ui/tray.png").read_bytes(), 0o644)
    desktop = (DESKTOP, 0o644)
    executable = (elf, 0o755)
    notices = {name: ((ROOT / path).read_bytes(), 0o644) for name, path in [
        ("copyright", "LICENSE"), ("THIRD-PARTY.txt", "THIRD-PARTY.txt"),
        ("COPYING.opus", "vendor/opus/COPYING"), ("COPYING.speexdsp", "vendor/speexdsp/COPYING")]}
    image = dest / "PeerTalk-x86_64.AppImage"
    image.write_bytes(stub + squash({"AppRun": executable, "peertalk.desktop": desktop,
                                     "peertalk.png": icon, ".DirIcon": icon, **notices}))
    image.chmod(0o755)
    package = dest / f"peertalk_{VERSION.replace('~', '.')}_amd64.deb"
    package.write_bytes(deb({"usr/bin/peertalk": executable,
                             "usr/share/applications/peertalk.desktop": desktop,
                             "usr/share/icons/hicolor/64x64/apps/peertalk.png": icon,
                             **{"usr/share/doc/peertalk/" + k: v for k, v in notices.items()}}))
    for f in [image, package]:
        print(f.name, f.stat().st_size, hashlib.sha256(f.read_bytes()).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for name in ["binary", "runtime", "destination"]:
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    build(args.binary, args.runtime, args.destination)
