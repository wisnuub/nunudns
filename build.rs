fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/nunudns.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/nunudns.ico");
    res.set("ProductName", "NunuDNS");
    res.set("FileDescription", "NunuDNS");
    res.compile().expect("embedding the icon needs rc.exe from the Windows SDK");

    // Release builds always start elevated: changing adapter DNS needs administrator rights.
    // Debug builds stay unelevated so they can be driven and screenshotted during development.
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:level='requireAdministrator'");
    }
}
