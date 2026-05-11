fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() == "windows" {
        let mut res = winres::WindowsResource::new();
        res.set_icon("icon.ico");
        res.set("FileDescription",    "Search.rs");
        res.set("ProductName",        "Search.rs");
        res.set("InternalName",       "Search.rs");
        res.set("OriginalFilename",   "search-rs.exe");
        res.set("CompanyName",        "");
        res.set("LegalCopyright",     "");
        res.compile().expect("failed to compile Windows resources");
    }
}
