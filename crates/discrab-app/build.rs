fn main() {
    println!("cargo:rerun-if-changed=../../public/icon.ico");

    #[cfg(target_os = "windows")]
    {
        let mut res = winres::WindowsResource::new();
        let icon_path = "../../public/icon.ico";
        if std::path::Path::new(icon_path).exists() {
            res.set_icon(icon_path);
        }
        res.set("ProductName", "DisCrab V2");
        res.set("FileDescription", "DisCrab V2 - Pure Rust P2P Gaming & Desktop Streamer");
        res.set("CompanyName", "DisCrab");
        if let Err(err) = res.compile() {
            println!("cargo:warning=winres resource compilation skipped: {err}");
        }
    }
}
