use std::{env, process::Command};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(bird_blood)");
    println!("cargo:rerun-if-env-changed=BIRD_PORTABLE");
    if env::var_os("CARGO_FEATURE_BLOOD").is_none()
        || env::var("TARGET").as_deref() != Ok("aarch64-apple-darwin")
        || env::var("BIRD_PORTABLE").as_deref() == Ok("1")
    {
        return;
    }
    println!("cargo:rustc-cfg=bird_blood");
    for name in [
        "HOME",
        "PATH",
        "XDG_CACHE_HOME",
        "BLOOD_ROOT",
        "BLOOD_SOURCE",
        "BIRD_BLOOD_CACHE",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    // The build script reports its resolved launcher, compiler, sysroot and std sources.
    println!("cargo:rerun-if-changed=src/feature_profiles.json");
    println!("cargo:rerun-if-changed=../../blood/scripts/profiles.py");
    println!("cargo:rerun-if-changed=../../blood/domain");
    let client = env::var_os("CARGO_FEATURE_CLIENT").is_some();
    if client {
        println!("cargo:rerun-if-changed=../../blood/pages");
    }
    println!("cargo:rerun-if-changed=../../blood/scripts/build.sh");
    let out = env::var("OUT_DIR").unwrap();
    let status = Command::new("bash")
        .args(["../../blood/scripts/build.sh", "domain"])
        .env("BIRD_DOMAIN_OUT", &out)
        .env(
            "BIRD_DOMAIN_PROFILE",
            if client { "full" } else { "provider" },
        )
        .status()
        .expect("build the Blood domain library");
    assert!(status.success(), "Blood domain library build failed");
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-lib=static=bird_domain");
    if client {
        println!("cargo:rustc-link-lib=static=bird_pages");
    }
}
