use embed_manifest::manifest::{ActiveCodePage, DpiAwareness, ExecutionLevel, MaxVersionTested, SupportedOS};
use embed_manifest::{embed_manifest, new_manifest};

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let manifest = new_manifest("MacDock.Rust.App")
            .requested_execution_level(ExecutionLevel::AsInvoker)
            .supported_os(SupportedOS::Windows7..=SupportedOS::Windows10)
            .max_version_tested(MaxVersionTested::Windows10Version2004)
            .dpi_awareness(DpiAwareness::PerMonitorV2)
            .active_code_page(ActiveCodePage::Utf8);

        embed_manifest(manifest).expect("unable to embed Windows manifest");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
