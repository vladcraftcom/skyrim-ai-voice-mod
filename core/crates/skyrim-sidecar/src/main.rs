//! Thin Skyrim SE Sidecar entrypoint powered 100% by upstream
//! `https://github.com/codefather-labs/living-world-framework`.
//!
//! Sets default Skyrim data pack paths (`worlds/skyrim/*`) and delegates directly
//! to `sidecar::run_sidecar()` with zero duplicated AI core logic.

use std::path::PathBuf;

fn set_default_path(key: &str, rel_path: &str) {
    if std::env::var_os(key).is_some() {
        return;
    }
    let candidates = [
        PathBuf::from(rel_path),
        PathBuf::from("..").join(rel_path),
        PathBuf::from("../..").join(rel_path),
    ];
    for c in candidates {
        if c.exists() {
            // SAFETY: invoked single-threaded at process startup before tokio runtime work.
            unsafe {
                std::env::set_var(key, c);
            }
            return;
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    set_default_path("WORLD_PACK_PATH", "worlds/skyrim/world_pack.json");
    set_default_path("PERSONA_PACK_PATH", "worlds/skyrim/persona_pack.json");
    set_default_path("GLOSSARY_PATH", "worlds/skyrim/glossary.json");
    set_default_path("WORLD_MAP_SVG_PATH", "worlds/skyrim/skyrim-map.svg");
    sidecar::run_sidecar().await
}
