fn main() {
    println!("cargo:rerun-if-changed=data/newepub.ico");

    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("data/newepub.ico");
        resource.set("ProductName", "Newepub");
        resource.set("FileDescription", "EPUB reader");
        resource.set("OriginalFilename", "newepub.exe");
        resource.set("ProductVersion", env!("CARGO_PKG_VERSION"));
        resource.set("FileVersion", env!("CARGO_PKG_VERSION"));
        resource.set("LegalCopyright", "Copyright (c) 2026 plucafs");
        resource
            .compile()
            .expect("compiling the Windows executable resources");
    }
}
