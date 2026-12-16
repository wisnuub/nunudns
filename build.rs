fn main() {
    // Release builds always start elevated: changing adapter DNS needs administrator rights.
    // Debug builds stay unelevated so they can be driven and screenshotted during development.
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let release = std::env::var("PROFILE").as_deref() == Ok("release");
    if windows && release {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:level='requireAdministrator'");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
