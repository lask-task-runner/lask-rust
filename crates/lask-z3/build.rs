//! Links the static library of Z3 that `tools/z3/build.sh` builds.

use std::path::Path;
use std::{env, process};

fn main() {
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let os = if os == "macos" { "darwin" } else { &os };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lib = root.join(".z3/lib");
    let file = lib.join(format!("libz3-{os}.a"));
    println!("cargo::rerun-if-changed={}", file.display());
    if !file.exists() {
        println!(
            "cargo::error=Z3 is not built: run tools/z3/build.sh once, which takes some minutes"
        );
        process::exit(0);
    }
    println!("cargo::rustc-link-search=native={}", lib.display());
    // Linked once into each program, and not copied into the library of
    // this crate.
    println!("cargo::rustc-link-lib=static:-bundle=z3-{os}");
    let cpp = if os == "darwin" { "c++" } else { "stdc++" };
    println!("cargo::rustc-link-lib={cpp}");
}
