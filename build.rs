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
        // The first icon is the one Windows shows for the program; the others
        // are the kinds of tab. window.rs (ICON_...) has the same numbers.
        let mut res = winresource::WindowsResource::new();
        for (i, name) in ["oxide", "terminal", "files", "note", "taskman", "settings"].iter().enumerate() {
            let file = format!("assets/{name}.ico");
            println!("cargo:rerun-if-changed={file}");
            res.set_icon_with_id(&file, &(i + 1).to_string());
        }
        res.set("ProductName", "Oxide").set("FileDescription", "Oxide").compile().expect("embed icons");
        // 7-Zip, which extracts archives (src/extract), goes beside the program:
        // OUT_DIR is <profile>\build\<crate>\out.
        println!("cargo:rerun-if-changed=assets/7z.dll");
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
        let to = out.ancestors().nth(3).expect("profile folder").join("7z.dll");
        let dll = std::fs::read("assets/7z.dll").expect("assets/7z.dll");
        if std::fs::read(&to).ok().as_ref() != Some(&dll) {
            std::fs::write(&to, dll).expect("copy 7z.dll");
        }
    }
}
