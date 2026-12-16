fn main() {
    // The Windows application manifest: common-controls v6 for the key window, per-monitor DPI
    // awareness, UTF-8 as the process code page, long-path support.
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        use embed_manifest::manifest::{ActiveCodePage, DpiAwareness, Setting};
        let manifest = embed_manifest::new_manifest("QShin21.Collaborator")
            .active_code_page(ActiveCodePage::Utf8)
            .dpi_awareness(DpiAwareness::PerMonitorV2)
            .long_path_aware(Setting::Enabled);
        embed_manifest::embed_manifest(manifest).expect("unable to embed the Windows manifest");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
