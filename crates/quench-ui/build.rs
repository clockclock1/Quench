fn main() {
    // GPUI loads Windows resource ID 1 for the native window/taskbar icon.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../../packaging/windows/quench.ico");
        println!("cargo:rerun-if-changed=../../packaging/windows/quench-ui.rc");
        embed_resource::compile_for(
            "../../packaging/windows/quench-ui.rc",
            ["quench-ui"],
            embed_resource::NONE,
        )
        .manifest_required()
        .expect("embed Quench Windows icon resource");
    }
}
