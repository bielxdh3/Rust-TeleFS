//! Embeds the TeleFS logo as the icon of `telefs.exe` on Windows.

fn main() {
    println!("cargo:rerun-if-changed=telefs.rc");
    println!("cargo:rerun-if-changed=../../distribution/icons/telefs.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("telefs.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("embed the TeleFS icon");
    }
}
