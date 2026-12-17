fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // Only Windows executables carry the icon resource.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "SparkPC - Commander");
        res.set("FileDescription", "SparkPC - Commander file explorer");
        if let Err(e) = res.compile() {
            // Don't fail the build if the resource compiler is unavailable;
            // the app simply keeps the default exe icon.
            println!("cargo:warning=could not embed icon: {e}");
        }
    }
}
