fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=VERSION");

    // The displayed app version comes from the VERSION file; Cargo.toml's
    // version is still used for package naming, so warn if they drift.
    let cargo_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let version = std::fs::read_to_string("VERSION")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cargo_version.clone());
    if version != cargo_version {
        println!(
            "cargo:warning=VERSION file ({version}) differs from Cargo.toml version ({cargo_version})"
        );
    }
    println!("cargo:rustc-env=APP_VERSION={version}");

    // Only Windows executables carry the icon resource. This must be a
    // compile-time gate: winres is a Windows-only build dependency.
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "SparkPC - Commander");
        res.set("FileDescription", "SparkPC - Commander file explorer");
        res.set("FileVersion", &version);
        res.set("ProductVersion", &version);
        if let Err(e) = res.compile() {
            // Don't fail the build if the resource compiler is unavailable;
            // the app simply keeps the default exe icon.
            println!("cargo:warning=could not embed icon: {e}");
        }
    }
}
