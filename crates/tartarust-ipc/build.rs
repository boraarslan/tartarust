//! Adds the commit to the version, so that a client can tell which daemon it talks to.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Git appends to this file on every commit and checkout.
    let head_log = Path::new("../../.git/logs/HEAD");
    if head_log.exists() {
        println!("cargo:rerun-if-changed={}", head_log.display());
    }

    let version = std::env::var("CARGO_PKG_VERSION").expect("set by cargo");
    let commit = Command::new("git")
        .args(["rev-parse", "--short=9", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok());
    // A source archive has no commit.
    let build_version = match commit {
        Some(commit) => format!("{version} ({})", commit.trim()),
        None => version,
    };
    println!("cargo:rustc-env=TARTARUST_BUILD_VERSION={build_version}");
}
