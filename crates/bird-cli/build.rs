use std::env;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(bird_blood)");
    println!("cargo:rerun-if-env-changed=BIRD_PORTABLE");
    if env::var("TARGET").as_deref() != Ok("aarch64-apple-darwin")
        || env::var("BIRD_PORTABLE").as_deref() == Ok("1")
    {
        return;
    }
    println!("cargo:rustc-cfg=bird_blood");
}
