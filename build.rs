use embundler::{BundleConfig, bundle_html};
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    linker_be_nice();

    // Hardware model this image is built for, selected with the FREEFALL_MODEL environment variable.
    // Exposed to the crate as `cfg(model = "...")`, and `env!("MODEL")`, and env!("HW_MODEL_NAME").
    const MODELS: [(&str, &str); 3] = [
        ("gravity_800", "FreeFall 800"),
        ("gravity_1150", "FreeFall 1150"),
        ("gravity_xt", "FreeFall XT"),
    ];
    println!("cargo:rerun-if-env-changed=FREEFALL_MODEL");
    let model = env::var("FREEFALL_MODEL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| MODELS[0].0.into());
    let Some((_, hw_model_name)) = MODELS.iter().find(|(id, _)| *id == model) else {
        panic!(
            "Unknown FREEFALL_MODEL '{model}', expected one of: {:?}",
            MODELS.map(|(id, _)| id)
        );
    };
    println!(
        "cargo:rustc-check-cfg=cfg(model, values({}))",
        MODELS.map(|(id, _)| format!("\"{id}\"")).join(", ")
    );
    println!("cargo:rustc-cfg=model=\"{model}\"");
    println!("cargo:rustc-env=MODEL={model}");
    println!("cargo:rustc-env=HW_MODEL_NAME={hw_model_name}");
    println!("cargo:rerun-if-env-changed=FREEFALL_DEV_API");
    println!("cargo:rustc-check-cfg=cfg(dev_api)");
    println!("cargo:rustc-check-cfg=cfg(freefall_sim)");
    if env::var("FREEFALL_DEV_API").is_ok_and(|s| !s.is_empty()) {
        println!("cargo:rustc-cfg=dev_api");
    }

    let fw_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap())
        .join(file!())
        .parent()
        .unwrap()
        .to_path_buf();
    let fw_path = |path: &str| fw_dir.join(path).display().to_string();

    println!("cargo:rerun-if-changed={}", fw_path("src/html"));

    // Inline favicon as a data URI and timechart.js as a <script> body.
    // The {{HW_MODEL_NAME}} value is used in several places and is replaced by the model name
    let html_dir = fw_dir.join("src/html");
    let index_html = std::fs::read_to_string(html_dir.join("index.html"))
        .unwrap()
        .replace("{{HW_MODEL_NAME}}", hw_model_name);
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let bundled = bundle_html(index_html.as_bytes(), &html_dir, BundleConfig::default()).unwrap();
    std::fs::write(out_dir.join("index.min.html.gz"), bundled).unwrap();

    // Set environment variables for repo build state.
    println!("cargo:rerun-if-changed={}", fw_path("src"));
    println!("cargo:rerun-if-changed={}", fw_path("Cargo.toml"));
    println!("cargo:rerun-if-changed={}", fw_path(".git/HEAD"));
    println!("cargo:rerun-if-changed={}", fw_path(".git/index"));

    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".into())
    };

    // Tracked-tree dirtiness only (mirrors `git describe --dirty`); untracked
    // files like a local Cargo.lock don't count.
    let dirty = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .status()
            .map(|s| !s.success()) // non-zero exit => differences present
            .unwrap_or(false)
    };

    let mut sha = git(&["rev-parse", "--short=8", "HEAD"]);
    if dirty(&["diff", "--quiet"]) || dirty(&["diff", "--cached", "--quiet"]) {
        sha.push_str("-dirty");
    }
    // If the GIT_COMMIT_BRANCH environment variable is set, use it. Otherwise try to get the branch from git.
    let branch = env::var("GIT_COMMIT_BRANCH")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| git(&["rev-parse", "--abbrev-ref", "HEAD"]));

    let build_time = Command::new("date")
        .args(["-u", "+%Y-%m-%d %H:%M:%S UTC"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());

    println!("cargo:rustc-env=GIT_SHA={sha}");
    println!("cargo:rustc-env=GIT_BRANCH={branch}");
    println!("cargo:rustc-env=BUILD_TIME={build_time}");

    // make sure linkall.x is the last linker script (otherwise might cause problems with flip-link)
    // Only for the device: host builds (the tests run from sim/) link like any other program.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        println!("cargo:rustc-link-arg=-Tlinkall.x");
    }
}

fn linker_be_nice() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 {
        let kind = &args[1];
        let what = &args[2];

        match kind.as_str() {
            "undefined-symbol" => match what.as_str() {
                what if what.starts_with("_defmt_") => {
                    eprintln!();
                    eprintln!(
                        "💡 `defmt` not found - make sure `defmt.x` is added as a linker script and you have included `use defmt_rtt as _;`"
                    );
                    eprintln!();
                }
                "_stack_start" => {
                    eprintln!();
                    eprintln!("💡 Is the linker script `linkall.x` missing?");
                    eprintln!();
                }
                what if what.starts_with("esp_rtos_") => {
                    eprintln!();
                    eprintln!(
                        "💡 `esp-radio` has no scheduler enabled. Make sure you have initialized `esp-rtos` or provided an external scheduler."
                    );
                    eprintln!();
                }
                "embedded_test_linker_file_not_added_to_rustflags" => {
                    eprintln!();
                    eprintln!(
                        "💡 `embedded-test` not found - make sure `embedded-test.x` is added as a linker script for tests"
                    );
                    eprintln!();
                }
                "free"
                | "malloc"
                | "calloc"
                | "get_free_internal_heap_size"
                | "malloc_internal"
                | "realloc_internal"
                | "calloc_internal"
                | "free_internal" => {
                    eprintln!();
                    eprintln!(
                        "💡 Did you forget the `esp-alloc` dependency or didn't enable the `compat` feature on it?"
                    );
                    eprintln!();
                }
                _ => (),
            },
            // we don't have anything helpful for "missing-lib" yet
            _ => {
                std::process::exit(1);
            }
        }

        std::process::exit(0);
    }

    println!(
        "cargo:rustc-link-arg=-Wl,--error-handling-script={}",
        std::env::current_exe().unwrap().display()
    );
}
