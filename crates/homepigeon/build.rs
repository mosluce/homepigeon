fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // Icon and version, as the system shows them.
    #[cfg(windows)]
    {
        const ICON: &str = "../../packaging/icons/homepigeon.ico";
        println!("cargo::rerun-if-changed={ICON}");
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon(ICON)
            .set("ProductName", "homepigeon")
            .set("FileDescription", "homepigeon");
        resource.compile().expect("the icon could not be embedded");
    }
}
