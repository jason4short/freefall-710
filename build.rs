use flate2::write::GzEncoder;
use minify_html::minify;
use std::env;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Command;

fn main() {
    linker_be_nice();

    println!("cargo:rerun-if-changed=src/html/index.html");
    println!("cargo:rerun-if-changed=src/html/favicon.svg");
    println!("cargo:rerun-if-changed=src/html/timechart.js");

    // Inline favicon as a data URI and timechart.js as a <script> body.
    let favicon_raw = fs::read("src/html/favicon.svg").expect("read favicon.svg");
    let favicon_uri = svg_to_data_uri(&minify_svg_source(&favicon_raw));

    let timechart_raw = fs::read("src/html/timechart.js").expect("read timechart.js");
    let timechart_min = minify_js_source(&timechart_raw);
    let timechart_str = std::str::from_utf8(&timechart_min).expect("JS not UTF-8");

    let html_template = fs::read_to_string("src/html/index.html").expect("read index.html");
    let html_substituted = html_template
        .replace("{{FAVICON_DATA_URI}}", &favicon_uri)
        .replace("{{TIMECHART_JS}}", timechart_str);

    write_minified_html_gz(html_substituted.as_bytes(), "index.min.html.gz");

    // Set environment variables for repo build state.
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/index");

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
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]);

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
    println!("cargo:rustc-link-arg=-Tlinkall.x");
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

fn minify_js_source(src: &[u8]) -> Vec<u8> {
    use oxc_allocator::Allocator;
    use oxc_codegen::{Codegen, CodegenOptions, CommentOptions};
    use oxc_minifier::{CompressOptions, Compressor};
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    let source = std::str::from_utf8(src).expect("JS is not valid UTF-8");
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, SourceType::default()).parse();

    if !ret.errors.is_empty() {
        for e in &ret.errors {
            eprintln!("JS parse error: {e}");
        }
        panic!("Failed to parse JS source");
    }

    let mut program = ret.program;

    Compressor::new(&allocator).build(&mut program, CompressOptions::default());

    Codegen::new()
        .with_options(CodegenOptions {
            minify: true,
            comments: CommentOptions::disabled(),
            ..CodegenOptions::default()
        })
        .build(&program)
        .code
        .into_bytes()
}

fn minify_svg_source(src: &[u8]) -> Vec<u8> {
    let s = std::str::from_utf8(src).expect("SVG is not valid UTF-8");
    let mut out = String::with_capacity(s.len());

    for line in s.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("<!--") {
            continue;
        }
        out.push_str(trimmed);
    }
    out.into_bytes()
}

fn write_minified_html_gz(src: &[u8], out_file_name: &str) {
    let out_dir = env::var("OUT_DIR").unwrap();
    let dest_path = Path::new(&out_dir).join(out_file_name);

    let mut cfg = minify_html::Cfg::new();
    cfg.minify_css = true;
    cfg.minify_js = true;
    cfg.enable_possibly_noncompliant();
    let minified = minify(src, &cfg);

    let file = fs::File::create(&dest_path).expect("Failed to create output file");
    let mut encoder = GzEncoder::new(file, flate2::Compression::best());
    encoder
        .write_all(&minified)
        .expect("Failed to write gzipped data");
    encoder.finish().expect("Failed to finish gzip compression");
}

fn svg_to_data_uri(svg: &[u8]) -> String {
    let s = std::str::from_utf8(svg).expect("SVG is not valid UTF-8");
    let mut out = String::from("data:image/svg+xml,");
    for ch in s.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '"' => out.push_str("%22"),
            '\n' | '\r' | '\t' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}
