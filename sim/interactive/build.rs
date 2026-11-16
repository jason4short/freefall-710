//! Picks the controller front panel to build, from `FREEFALL_MODEL`, as the
//! firmware's own build script does (`../../build.rs`).

const MODELS: [&str; 4] = ["gravity_800", "gravity_560", "gravity_1150", "gravity_xt"];

fn main() {
    println!("cargo:rerun-if-env-changed=FREEFALL_MODEL");
    let model = std::env::var("FREEFALL_MODEL")
        .ok()
        .filter(|model| !model.is_empty())
        .unwrap_or_else(|| MODELS[0].into());
    assert!(
        MODELS.contains(&model.as_str()),
        "Unknown FREEFALL_MODEL '{model}', expected one of: {MODELS:?}"
    );
    println!(
        "cargo:rustc-check-cfg=cfg(model, values({}))",
        MODELS.map(|m| format!("\"{m}\"")).join(", ")
    );
    println!("cargo:rustc-cfg=model=\"{model}\"");
    println!("cargo:rustc-env=MODEL={model}");
}
