"""Deterministic build inventory, all Cargo targets. No build paths in output."""
import argparse, hashlib, json, subprocess, tomllib
from pathlib import Path
from urllib.parse import quote

root = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser()
parser.add_argument("out", type=Path)
parser.add_argument("--metadata", type=Path)
args = parser.parse_args()
args.out.mkdir(parents=True, exist_ok=True)
metadata = json.loads(args.metadata.read_bytes() if args.metadata else
                      subprocess.check_output(["cargo", "metadata", "--locked", "--format-version=1"], cwd=root))
lock = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf8"))
sha = {(p["name"],p["version"]):p["checksum"] for p in lock["package"] if "checksum" in p}
refs, components, texts, index = {}, {}, {}, []
def add(name, version, license, ref, digest=None, purl=None):
    assert ref not in components
    item = {"name":name, "version":version, "bom-ref":ref, "type":"library"}
    if digest:
        item["hashes"] = [{"alg":"SHA-256","content":digest}]
    if license:
        item["licenses"] = [{"expression":license}]
    if purl:
        item["purl"] = purl
    components[ref] = item

def notice(name, file):
    if file.is_file() and 0 < file.stat().st_size < 400000:
        text = file.read_text(encoding="utf8", errors="replace").strip()
        text = "\n".join(line.rstrip() for line in text.splitlines())
        if text and "\0" not in text:
            texts.setdefault(text, set()).add(name+" ("+file.name+")")

for p in sorted(metadata["packages"], key=lambda x:(x["name"],x["version"])):
    name, v = p["name"], p["version"]
    folder = Path(p["manifest_path"]).parent
    ref = f"pkg:cargo/{name}@{quote(v)}" if p["source"] else f"local:{name}@{v}"
    refs[p["id"]] = ref
    license = (p["license"] or "").replace("/", " OR ")
    add(name,v,license,ref,sha.get((name,v)),ref if p["source"] else None)
    if name == "peertalk":
        continue
    tag = f"{name} {v}"
    index.append(f"{tag}   {license}   "+(f"https://crates.io/crates/{name}/{v}" if p["source"] else "vendor/"+name))
    for f in [*folder.iterdir(), *(folder/"LICENSES").glob("*")]:
        if f.name.lower().startswith(("license","notice","copying","apache","mit","gpl-3.0-only","copyright","licence","unlicense")):
            notice(tag, f)
    if p["license_file"]:
        notice(tag, folder / p["license_file"])
    if name == "qrcodegen":
        header = (folder/"src/lib.rs").read_text(encoding="utf8").split("*/",1)[0]+"*/"
        texts.setdefault("\n".join(line.rstrip() for line in header.splitlines()),set()).add(tag)
    if not p["source"] and name == "libp2p-tls":
        src = (folder/"src/lib.rs").read_text(encoding="utf8").splitlines()
        texts.setdefault("\n".join(src[:21]),set()).add(tag)
main_ref = refs[metadata["resolve"]["root"]]
app = components.pop(main_ref)
app["type"] = "application"
extra = []
for name,v,license,digest in [
    ("opus","1.6.1","BSD-3-Clause",None),
    ("speexdsp","1.2.1","BSD-3-Clause",None),
    ("rustls-platform-verifier-android","0.2.0","Apache-2.0 OR MIT","aa021794230fbc2f0be355999e2cf67398dd563de066a2e17001ffbd0b69101b"),
    ("kotlin-stdlib","2.0.21","Apache-2.0","f31cc53f105a7e48c093683bbd5437561d1233920513774b470805641bedbc09"),
    ("AppImage-type2-runtime","657374641",None,"617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46")]:
    ref = "extra:"+name
    add(name,v,license,ref,digest)
    extra.append(ref)
    notice(name+" "+v, root/"vendor"/name/"COPYING")
edges = []
for n in metadata["resolve"]["nodes"]:
    ref = refs[n["id"]]
    deps = {refs[i] for i in n["dependencies"]}
    if ref == main_ref:
        deps.update(extra)
    edges.append({"ref":ref,"dependsOn":sorted(deps)})
bom = {"bomFormat":"CycloneDX","specVersion":"1.6","version":1,
       "metadata":{"component":app},"components":[components[k] for k in sorted(components)],
       "dependencies":sorted(edges,key=lambda x:x["ref"])}
(args.out/"PeerTalk.cdx.json").write_bytes((json.dumps(bom,ensure_ascii=False,indent=2)+"\n").encode())
(args.out/"THIRD-PARTY.txt").write_bytes(("Cargo dependency inventory (all targets and build tools)\n\n" +
    "\n".join(index)+"\n\nCollected license texts and notices\n"+
    "\n".join("\n"+"-"*60+"\n"+", ".join(sorted(names))+"\n\n"+t+"\n" for t,names in sorted(texts.items()))).encode())
print(len(components),"components,",len(texts),"distinct notices")
