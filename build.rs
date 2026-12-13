//! Build script: embeds the git commit for the `telemetry` feature's
//! `session` record (`JUMPKEY_GIT_SHA`, `JUMPKEY_GIT_DIRTY`).
//!
//! Only runs git when the feature is on; otherwise (and outside a git
//! checkout, e.g. a crates.io build) the values are `unknown` / `0`.
//!
//! Also embeds `branding/jumpkey.exe.manifest` (Per-Monitor-V2 DPI
//! awareness) into the Windows binary.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    embed_manifest();
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_TELEMETRY");
    let telemetry = std::env::var_os("CARGO_FEATURE_TELEMETRY").is_some();
    let (sha, dirty) = if telemetry {
        // Re-run when HEAD moves (checkout, commit) or the index changes.
        if let Some(git_dir) = git(&["rev-parse", "--git-dir"]) {
            println!("cargo:rerun-if-changed={git_dir}/HEAD");
            println!("cargo:rerun-if-changed={git_dir}/index");
            if let Some(head_ref) = git(&["symbolic-ref", "-q", "HEAD"]) {
                println!("cargo:rerun-if-changed={git_dir}/{head_ref}");
            }
        }
        let sha = git(&["rev-parse", "--short=12", "HEAD"]).unwrap_or_else(|| "unknown".into());
        let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
            .map(|s| !s.is_empty())
            .unwrap_or(false);
        (sha, dirty)
    } else {
        ("unknown".to_string(), false)
    };
    println!("cargo:rustc-env=JUMPKEY_GIT_SHA={sha}");
    println!("cargo:rustc-env=JUMPKEY_GIT_DIRTY={}", u8::from(dirty));
}

/// Embed the application manifest into the `jumpkey` binary (MSVC
/// targets; other targets build without it). Only `[[bin]]` targets get
/// it, so test and bench executables are unchanged.
fn embed_manifest() {
    let manifest = std::path::Path::new("branding").join("jumpkey.exe.manifest");
    println!("cargo:rerun-if-changed={}", manifest.display());
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || env != "msvc" {
        return;
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo");
    let path = std::path::Path::new(&dir).join(&manifest);
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
        path.display()
    );
}
