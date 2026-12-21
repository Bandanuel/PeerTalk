"""Build a local test APK with SDK 35, JDK 17 and a separately built Rust library."""
from pathlib import Path
import hashlib, urllib.request, shutil, argparse, os, subprocess as sp, tempfile, zipfile, secrets
parser=argparse.ArgumentParser()
parser.add_argument("library",type=Path)
parser.add_argument("destination",type=Path)
args=parser.parse_args()
project=Path(__file__).resolve().parents[1]/"android"
tools=Path(os.environ["ANDROID_BUILD_TOOLS"])
platform=Path(os.environ["ANDROID_JAR"])
bin=Path(os.environ["JAVA_HOME"])/"bin"
ext=".exe" if os.name=="nt" else ""
java=bin/("java"+ext)

def run(*cmd):
    sp.run([str(a) for a in cmd],check=True)

def tool(s):
    return tools/(s+ext)

with tempfile.TemporaryDirectory(prefix="peertalk-") as d:
    stage=Path(d)
    if os.name=="nt":
        # Some Android SDK binaries accept only ASCII filenames on Windows.
        shutil.copytree(project,stage/"android")
        project=stage/"android"
        shutil.copyfile(platform,stage/"android.jar")
        platform=stage/"android.jar"
    codes=stage/"classes"
    dex=stage/"dex"
    codes.mkdir()
    dex.mkdir()
    res=stage/"res.zip"
    run(tool("aapt2"),"compile","--dir",project/"res","-o",res)
    raw=stage/"base.apk"
    run(tool("aapt2"),"link","-I",platform,"--manifest",project/"AndroidManifest.xml","--java",stage,"-o",raw,res)
    sources=sorted((project/"src").rglob("*.java"))+list(stage.rglob("R.java"))
    run(bin/("javac"+ext),"-encoding","UTF-8","--release","8","-classpath",platform,"-d",codes,*sources)
    run(bin/("jar"+ext),"cf",stage/"classes.jar","-C",codes,".")
    deps=[
        ("verifier.aar","https://raw.githubusercontent.com/rustls/rustls-platform-verifier/maven-archive/android-release-support/maven/org/rustls/rustls-platform-verifier/0.2.0/rustls-platform-verifier-0.2.0.aar","aa021794230fbc2f0be355999e2cf67398dd563de066a2e17001ffbd0b69101b"),
        ("kotlin-2.0.21.jar","https://repo.maven.apache.org/maven2/org/jetbrains/kotlin/kotlin-stdlib/2.0.21/kotlin-stdlib-2.0.21.jar","f31cc53f105a7e48c093683bbd5437561d1233920513774b470805641bedbc09")
    ]
    for name,url,digest in deps:
        cached=Path(os.environ.get("PT_ANDROID_CACHE",stage))/name
        data=cached.read_bytes() if cached.exists() else urllib.request.urlopen(url,timeout=180).read()
        if hashlib.sha256(data).hexdigest()!=digest:
            raise ValueError("Invalid dependency digest "+name)
        (stage/name).write_bytes(data)
    with zipfile.ZipFile(stage/"verifier.aar") as z:
        (stage/"verifier.jar").write_bytes(z.read("classes.jar"))
    run(java,"-cp",tools/"lib/d8.jar","com.android.tools.r8.D8","--min-api","28","--lib",platform,
        "--release","--output",dex,stage/"classes.jar",stage/"verifier.jar",stage/"kotlin-2.0.21.jar")
    bytecode=(dex/"classes.dex").read_bytes()
    for name in [b"Lorg/rustls/platformverifier/CertificateVerifier;",b"Lkotlin/jvm/internal/Intrinsics;",b"Lorg/peertalk/CallService;"]:
        if name not in bytecode: raise ValueError("Missing Android dependency")
    with zipfile.ZipFile(raw,"a") as z:
        z.write(dex/"classes.dex","classes.dex",compress_type=zipfile.ZIP_DEFLATED)
        z.write(args.library,"lib/arm64-v8a/libpeertalk.so",compress_type=zipfile.ZIP_DEFLATED)
    aligned=stage/"aligned.apk"
    run(tool("zipalign"),"-f","-P","16","4",raw,aligned)
    keystore=Path(os.environ.get("PT_ANDROID_TEST_KEY",stage/"test.p12"))
    if not keystore.exists():
        os.environ.setdefault("PT_TEST_STORE_PASS",secrets.token_urlsafe(25))
        run(bin/("keytool"+ext),"-genkeypair","-alias","localtest","-keystore",keystore,"-keyalg","RSA",
            "-keysize","3072","-validity","3650","-storepass:env","PT_TEST_STORE_PASS",
            "-dname","CN=PeerTalk local test build","-storetype","PKCS12")
    sign=[java,"-jar",tools/"lib/apksigner.jar"]
    args.destination.parent.mkdir(exist_ok=True,parents=True)
    run(*sign,"sign","--ks",keystore,"--ks-pass","env:PT_TEST_STORE_PASS","--v4-signing-enabled","false","--out",args.destination,aligned)
    run(*sign,"verify","--verbose","--print-certs",args.destination)
    shutil.copyfile(args.destination,stage/"signed.apk")
    run(tool("zipalign"),"-c","-P","16","4",stage/"signed.apk")
    run(tool("aapt2"),"dump","badging",stage/"signed.apk")
