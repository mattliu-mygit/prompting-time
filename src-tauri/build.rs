use std::path::Path;

/// The folder tauri.conf.json bundles as the app's `pt-cloud/` resource, which `pnpm --dir
/// tools/pt-cloud build` fills.
const PT_CLOUD_DIST: &str = "../tools/pt-cloud/dist";

fn main() {
    // A resource folder must exist for the build; an empty one lets the Rust tests build before
    // pt-cloud is bundled, and `tauri build` bundles it first.
    std::fs::create_dir_all(PT_CLOUD_DIST).expect("can't create tools/pt-cloud/dist");
    if !Path::new(PT_CLOUD_DIST).join("pt-cloud.mjs").is_file() {
        println!(
            "cargo:warning=tools/pt-cloud/dist/pt-cloud.mjs isn't built, so this build can't find a cloud instance by its tag; run `pnpm --dir tools/pt-cloud build`"
        );
    }
    tauri_build::build()
}
