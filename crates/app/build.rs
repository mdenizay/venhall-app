//! Windows'ta simgeyi gömer; macOS'ta libwebrtc'nin ObjC kategorilerinin bağlanmasını sağlar.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Bağımlılığın bağlayıcı bayrağı ikiliye geçmez; yoksa donanım video kodlayıcısı çöker.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-ObjC");
    }
    #[cfg(windows)]
    {
        let icon = "../../packaging/icons/icon.ico";
        println!("cargo:rerun-if-changed={icon}");
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let mut resource = winresource::WindowsResource::new();
            resource.set_icon(icon);
            if let Err(error) = resource.compile() {
                println!("cargo:warning=simge gömülemedi: {error}");
            }
        }
    }
}
