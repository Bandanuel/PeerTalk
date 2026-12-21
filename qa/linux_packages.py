"""Compare both payloads with the supplied ELF. pip install PySquashfsImage==0.9.0"""
import hashlib
import io
import sys
import tarfile
from pathlib import Path
from PySquashfsImage import SquashFsImage

binary, runtime, folder = map(Path, sys.argv[1:4])
expected = binary.read_bytes()
image = folder / "PeerTalk-x86_64.AppImage"
with SquashFsImage(image.open("rb"), offset=runtime.stat().st_size) as fs:
    files = {f.name: f for f in fs.root.iterdir()}
    assert files["AppRun"].mode & 0o111
    assert files["AppRun"].read_bytes() == expected
    assert files[".DirIcon"].read_bytes() == files["peertalk.png"].read_bytes()
    assert b"Icon=peertalk\n" in files["peertalk.desktop"].read_bytes()
    print("PASS AppImage SquashFS", len(files), "files, executable and icon match")
package, = folder.glob("peertalk_*_amd64.deb")
parts = {}
with package.open("rb") as f:
    assert f.read(8) == b"!<arch>\n"
    while h := f.read(60):
        assert h[58:] == b"\x60\n"
        length = int(h[48:58])
        parts[h[:16].strip()] = f.read(length)
        f.read(length % 2)
assert parts[b"debian-binary"] == b"2.0\n"
with tarfile.open(fileobj=io.BytesIO(parts[b"control.tar.xz"])) as archive:
    control = archive.extractfile("./control").read()
    assert b"Package: peertalk\n" in control and b"Architecture: amd64\n" in control
with tarfile.open(fileobj=io.BytesIO(parts[b"data.tar.xz"])) as archive:
    exe = archive.getmember("./usr/bin/peertalk")
    assert exe.mode == 0o755 and archive.extractfile(exe).read() == expected
    print("PASS Debian ar, control, data, executable and permissions")
print("ELF SHA-256", hashlib.sha256(expected).hexdigest())
