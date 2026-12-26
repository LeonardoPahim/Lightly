fn main() {
    println!("cargo:rerun-if-changed=assets/lightly.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/lightly.ico");
        res.set("ProductName", "Lightly");
        res.set("FileDescription", "Lightly - monitor brightness, input and schedule");
        if let Err(e) = res.compile() {
            // The exe still works without an embedded icon (the tray icon is loaded from memory).
            println!("cargo:warning=could not embed the icon: {e}");
        }
    }
}
