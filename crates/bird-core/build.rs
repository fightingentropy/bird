use std::{env, process::Command};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(bird_dune)");
    println!("cargo:rerun-if-env-changed=BIRD_PORTABLE");
    if env::var_os("CARGO_FEATURE_DUNE").is_none()
        || env::var("TARGET").as_deref() != Ok("aarch64-apple-darwin")
        || env::var("BIRD_PORTABLE").as_deref() == Ok("1")
    {
        return;
    }
    println!("cargo:rustc-cfg=bird_dune");
    for name in ["DUNE_ROOT", "DUNE_SOURCE", "BIRD_DUNE_CACHE"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let sdk = env::var("DUNE_ROOT")
        .unwrap_or_else(|_| format!("{}/.local/share/blood-dune", env::var("HOME").unwrap()));
    let source = env::var("DUNE_SOURCE").unwrap_or_else(|_| format!("{sdk}/src"));
    println!("cargo:rerun-if-changed={sdk}/blood");
    println!("cargo:rerun-if-changed={source}/std");
    println!("cargo:rerun-if-changed=src/feature_profiles.json");
    println!("cargo:rerun-if-changed=../../dune/scripts/profiles.py");
    println!("cargo:rerun-if-changed=../../dune/domain");
    println!("cargo:rerun-if-changed=../../dune/pages");
    println!("cargo:rerun-if-changed=../../dune/scripts/build.sh");
    let out = env::var("OUT_DIR").unwrap();
    let status = Command::new("bash")
        .args(["../../dune/scripts/build.sh", "domain"])
        .env("BIRD_DOMAIN_OUT", &out)
        .status()
        .expect("build the Dune domain library");
    assert!(status.success(), "Dune domain library build failed");
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-lib=static=bird_domain");
    println!("cargo:rustc-link-lib=static=bird_pages");
}
