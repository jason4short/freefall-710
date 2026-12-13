use embundler::{BundleConfig, bundle_html};
use std::env;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    linker_be_nice();

    // Hardware model this image is built for, selected with the FREEFALL_MODEL environment variable.
    // Exposed to the crate as `cfg(model = "...")`, and `env!("MODEL")`, and env!("HW_MODEL_NAME").
    const DEFAULT_MODEL: &str = "gravity_800";
    const MODELS: [(&str, &str); 5] = [
        ("gravity_560", "FreeFall 560"),
        ("gravity_800", "FreeFall 800"),
        ("gravity_1150", "FreeFall 1150"),
        ("gravity_xt", "FreeFall XT"),
        ("electric_710", "Masterbuilt 710 Smoker"),
    ];
    println!("cargo:rerun-if-env-changed=FREEFALL_MODEL");
    let model = env::var("FREEFALL_MODEL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL.into());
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
    // The 710's phone setup is BLE; say so if a 710 image is built without it.
    if model == "electric_710" && env::var("CARGO_FEATURE_BLE").is_err() {
        println!("cargo:warning=electric_710 built without `--features ble`: no Bluetooth setup in this image");
    }
    println!("cargo:rerun-if-env-changed=FREEFALL_DEV_API");
    println!("cargo:rustc-check-cfg=cfg(dev_api)");
    println!("cargo:rustc-check-cfg=cfg(freefall_sim)");
    // Electric models: the heater relay output is off unless explicitly enabled.
    println!("cargo:rerun-if-env-changed=FREEFALL_HEATER_ENABLE");
    println!("cargo:rustc-check-cfg=cfg(heater_enable)");
    if env::var("FREEFALL_HEATER_ENABLE").is_ok_and(|s| s == "1") {
        println!("cargo:rustc-cfg=heater_enable");
    }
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

    println!("cargo:rerun-if-changed={}", fw_path("src/ui"));
    generate_icons(&fw_dir.join("src/ui"), &out_dir);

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

/// Converts each `src/ui/<model>/assets/<name>.png` into a 1-bit `ImageRaw` static called
/// `<NAME>` in `$OUT_DIR/ui/<model>/icons.rs`. Dark, opaque pixels are "on", so both
/// black-on-white and black-on-transparent PNGs work.
fn generate_icons(ui_dir: &Path, out_dir: &Path) {
    for model_dir in std::fs::read_dir(ui_dir).unwrap() {
        let model_dir = model_dir.unwrap().path();
        let Ok(assets) = std::fs::read_dir(model_dir.join("assets")) else {
            continue;
        };
        let mut pngs: Vec<PathBuf> = assets
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "png"))
            .collect();
        pngs.sort();

        let mut code = String::from("// Generated by build.rs from the PNGs in assets/.\n");
        for png in &pngs {
            let (width, height, bits) = png_to_1bpp(png);
            let file_name = png.file_name().unwrap().to_str().unwrap();
            let name = png
                .file_stem()
                .unwrap()
                .to_str()
                .unwrap()
                .to_uppercase()
                .replace(['-', ' ', '.'], "_");
            writeln!(
                code,
                "\n/// `assets/{file_name}`, {width}x{height}.\n\
                 pub static {name}: embedded_graphics::image::ImageRaw<embedded_graphics::pixelcolor::BinaryColor> =\n    \
                 embedded_graphics::image::ImageRaw::new(&{bits:?}, {width});"
            )
            .unwrap();
        }

        let model_out = out_dir.join("ui").join(model_dir.file_name().unwrap());
        std::fs::create_dir_all(&model_out).unwrap();
        std::fs::write(model_out.join("icons.rs"), code).unwrap();
    }
}

/// Decodes a PNG into `ImageRaw<BinaryColor>` layout: MSB-first bits, each row padded to a whole byte.
fn png_to_1bpp(path: &Path) -> (u32, u32, Vec<u8>) {
    let fail = |e: &dyn std::fmt::Display| -> ! { panic!("{}: {e}", path.display()) };
    let file = std::fs::read(path).unwrap_or_else(|e| fail(&e));
    let mut decoder = png::Decoder::new(std::io::Cursor::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().unwrap_or_else(|e| fail(&e));
    let mut buf = vec![
        0;
        reader
            .output_buffer_size()
            .unwrap_or_else(|| fail(&"image too large"))
    ];
    let info = reader.next_frame(&mut buf).unwrap_or_else(|e| fail(&e));

    let channels = info.color_type.samples();
    let (width, height) = (info.width as usize, info.height as usize);
    let row_bytes = width.div_ceil(8);
    let mut bits = vec![0u8; row_bytes * height];
    for y in 0..height {
        let row = &buf[y * info.line_size..][..width * channels];
        for (x, px) in row.chunks_exact(channels).enumerate() {
            let (luma, alpha) = match *px {
                [l] => (l as u32, 255),
                [l, a] => (l as u32, a),
                [r, g, b] => (
                    (r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000,
                    255,
                ),
                [r, g, b, a] => ((r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000, a),
                _ => unreachable!(),
            };
            if alpha >= 128 && luma < 128 {
                bits[y * row_bytes + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    (info.width, info.height, bits)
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

    // GNU ld option: only for the device link. The host linker on macOS (sim
    // tests) rejects it.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        println!(
            "cargo:rustc-link-arg=-Wl,--error-handling-script={}",
            std::env::current_exe().unwrap().display()
        );
    }
}
