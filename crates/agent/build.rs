use std::env;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=TELEFS_BUILD_SUFFIX");
    let suffix = env::var("TELEFS_BUILD_SUFFIX").unwrap_or_else(|_| "r".to_owned());
    assert!(
        suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_lowercase(),
        "TELEFS_BUILD_SUFFIX must be exactly one lowercase ASCII letter"
    );
    println!("cargo:rustc-env=TELEFS_BUILD_SUFFIX={suffix}");

    // The commit being built: CI says it, a local build asks git, a source archive has none.
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    if let Some(log) = git(&["rev-parse", "--git-path", "logs/HEAD"]) {
        println!("cargo:rerun-if-changed={log}");
    }
    let commit = env::var("GITHUB_SHA")
        .ok()
        .or_else(|| git(&["rev-parse", "HEAD"]))
        .unwrap_or_default();
    println!("cargo:rustc-env=TELEFS_BUILD_COMMIT={commit:.7}");
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    out.status.success().then(|| text.trim().to_owned())
}
