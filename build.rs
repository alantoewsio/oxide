use embed_manifest::manifest::{ActiveCodePage, DpiAwareness, SupportedOS::Windows10};
use embed_manifest::{embed_manifest, new_manifest};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest(
            new_manifest("Oxide.FileExplorer")
                .dpi_awareness(DpiAwareness::PerMonitorV2)
                .active_code_page(ActiveCodePage::Utf8)
                .supported_os(Windows10..=Windows10),
        )
        .expect("embed manifest");
        println!("cargo:rerun-if-changed=assets/oxide.ico");
        println!("cargo:rerun-if-changed=assets/terminal.ico");
        // The first icon in the file is the one Windows shows for the program.
        winresource::WindowsResource::new()
            .set_icon_with_id("assets/oxide.ico", "1")
            // Terminal tabs (window.rs, terminal_icon).
            .set_icon_with_id("assets/terminal.ico", "2")
            .set("ProductName", "Oxide")
            .set("FileDescription", "Oxide")
            .compile()
            .expect("embed icon");
    }
}
