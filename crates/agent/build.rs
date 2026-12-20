use std::env;

fn main() {
    println!("cargo:rerun-if-env-changed=TELEFS_BUILD_SUFFIX");
    let suffix = env::var("TELEFS_BUILD_SUFFIX").unwrap_or_else(|_| "r".to_owned());
    assert!(
        suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_lowercase(),
        "TELEFS_BUILD_SUFFIX must be exactly one lowercase ASCII letter"
    );
    println!("cargo:rustc-env=TELEFS_BUILD_SUFFIX={suffix}");
}
