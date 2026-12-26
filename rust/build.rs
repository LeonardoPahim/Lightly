fn main() {
    println!("cargo:rerun-if-changed=assets/nitwise.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/nitwise.ico");
        res.set("ProductName", "Nitwise");
        res.set("FileDescription", "Nitwise - monitor brightness, input and schedule");
        if let Err(e) = res.compile() {
            // The exe still works without an embedded icon (the tray icon is loaded from memory).
            println!("cargo:warning=could not embed the icon: {e}");
        }
    }
}
