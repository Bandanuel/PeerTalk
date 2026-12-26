fn main() {
    println!("cargo:rerun-if-changed=ui");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    println!("cargo:rerun-if-changed=vendor/speexdsp");
    println!("cargo:rerun-if-changed=vendor/opus");
    let mut opus = cc::Build::new();
    for name in ["include", "src", "celt", "silk", "silk/float", "dnn"] {
        opus.include(format!("vendor/opus/{name}"));
    }
    for name in include_str!("vendor/opus/sources").lines() {
        opus.file(format!("vendor/opus/{name}"));
    }
    opus.define("OPUS_BUILD", None)
        .define("USE_ALLOCA", None)
        .define("HAVE_LRINTF", None)
        .define("HAVE_LRINT", None)
        .warnings(false)
        .compile("pt_opus");
    let mut cc = cc::Build::new();
    cc.include("vendor/speexdsp/include")
        .define("FLOATING_POINT", None)
        .define("USE_SMALLFT", None)
        .define("EXPORT", Some(""))
        .warnings(false);
    for name in ["mdf", "resample", "fftwrap", "smallft"] {
        cc.file(format!("vendor/speexdsp/libspeexdsp/{name}.c"));
    }
    cc.compile("speex_peertalk");
    if os == "android" {
        return;
    }
    if os == "windows" {
        let mut res = winresource::WindowsResource::new();
        if let Ok(dir) = std::env::var("PEERTALK_RC_DIR") {
            res.set_toolkit_path(&dir);
        }
        res.set_icon("ui/app.ico")
            .set("FileDescription", "PeerTalk")
            .set("ProductName", "PeerTalk")
            .set("ProductVersion", env!("CARGO_PKG_VERSION"))
            .set("FileVersion", env!("CARGO_PKG_VERSION"))
            .compile()
            .expect("Windows SDK resource compiler");
    }
    slint_build::compile_with_config(
        "ui/main.slint",
        slint_build::CompilerConfiguration::new().with_style("fluent-light".into()),
    )
    .unwrap();
}
