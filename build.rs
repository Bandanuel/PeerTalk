fn main() {
    println!("cargo:rerun-if-changed=ui");
    let mut res = winresource::WindowsResource::new();
    if let Ok(dir) = std::env::var("PEERTALK_RC_DIR") {
        res.set_toolkit_path(&dir);
    }
    res.set_icon("ui/app.ico")
        .set("FileDescription", "PeerTalk")
        .set("ProductName", "PeerTalk")
        .compile()
        .expect("Windows SDK resource compiler");
    slint_build::compile_with_config(
        "ui/main.slint",
        slint_build::CompilerConfiguration::new().with_style("fluent-light".into()),
    )
    .unwrap();
}
