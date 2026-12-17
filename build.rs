fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // winres is only linked when building for Windows (see Cargo.toml's
    // target-specific build-dependencies). On other hosts there is nothing
    // to embed.
    #[cfg(windows)]
    {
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
