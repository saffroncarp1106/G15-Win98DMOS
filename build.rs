fn main() {
    let mut res = winresource::WindowsResource::new();
    res.set_icon_with_id("assets/favicon.ico", "1")
        .set_icon_with_id("assets/eco.ico", "2")
        .set_icon_with_id("assets/standard.ico", "3")
        .set_icon_with_id("assets/ultimate.ico", "4")
        .set("ProductName", "G-Helper")
        .set("FileDescription", "G-Helper (Rust)");
    if let Err(e) = res.compile() {
        println!("cargo:warning=no icon resources: {e}");
    }
}
