fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .set("ProductName", "N4TSULINK")
        .set("FileDescription", "N4TSULINK")
        .compile()
        .expect("embed the icon");
}
