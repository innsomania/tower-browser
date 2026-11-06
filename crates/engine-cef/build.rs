//! Build script for engine-cef: links CEF framework.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target = env::var("TARGET").unwrap_or_default();
    let is_macos = target.contains("apple-darwin");

    if !is_macos {
        eprintln!("engine-cef currently only supports macOS");
        return;
    }

    // Always skip CEF download in build script - download separately
    // This build script only links existing CEF installation
    eprintln!("DEBUG: Skipping CEF download in build script, linking existing CEF");
    link_existing_cef();
}

fn link_existing_cef() {
    // Try to find CEF in common locations
    let paths = [
        PathBuf::from("/Library/Frameworks/Chromium Embedded Framework.framework"),
        PathBuf::from("/usr/local/include/cef"),
        PathBuf::from("/opt/homebrew/include/cef"),
    ];

    for path in paths {
        if path.exists() {
            if path.extension().map_or(false, |e| e == "framework") {
                println!("cargo:rustc-link-search=framework={}", path.parent().unwrap().display());
                println!("cargo:rustc-link-lib=framework=Chromium Embedded Framework");
            } else {
                println!("cargo:rustc-link-search=native={}", path.display());
                println!("cargo:rustc-link-lib=dylib=cef");
            }
            return;
        }
    }
    // Fallback: assume system install
    println!("cargo:rustc-link-lib=dylib=cef");
}