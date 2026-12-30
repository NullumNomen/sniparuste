fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    for f in ["app.manifest", "app.rc", "assets/app.ico", "assets/tray-dark.ico", "assets/tray-light.ico"] {
        println!("cargo:rerun-if-changed={f}");
    }
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}\\app.manifest");
    embed_resource::compile("app.rc", embed_resource::NONE).manifest_required().unwrap();
}
