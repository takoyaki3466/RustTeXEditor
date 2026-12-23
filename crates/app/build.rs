//! exe にアイコンと名前・版の情報を入れる。

fn main() {
    println!("cargo:rerun-if-changed=assets");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = env!("CARGO_PKG_VERSION");
    let numbers = version.split(['.', '-', '+']).take(3).collect::<Vec<_>>().join(",");
    let macros = [format!("APP_VERSION={numbers},0"), format!("APP_VERSION_TEXT=\"{version}\"")];
    embed_resource::compile_for("assets/app.rc", ["RustTexEditor"], macros)
        .manifest_required()
        .unwrap();
}
