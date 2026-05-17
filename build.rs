use minify_html::minify;
use std::env;
use std::fs;
use std::path::Path;
use flate2::write::GzEncoder;
use std::io::Write;

fn main() {
    linker_be_nice();

    minify_html(Path::new("src/html/index.html"), "index.min.html.gz", true);
    minify_html(Path::new("src/html/favicon.svg"), "favicon.svg.gz", true);
    minify_html(Path::new("src/html/timechart.js"), "timechart.js.gz", true);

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

fn minify_html(path: &Path, out_file_name: &str, gzip: bool) {
    println!("cargo:rerun-if-changed={}", path.display());
    let out_dir = env::var("OUT_DIR").unwrap();
    let dest_path = Path::new(&out_dir).join(out_file_name);

    let source = fs::read(&path).expect("Failed to read source HTML");

    let minified = match path.extension().and_then(|e| e.to_str()) {
        Some("svg") => minify_svg_source(&source),
        Some("js")  => minify_js_source(&source),
        Some("html") | Some("css") => {
            let mut cfg = minify_html::Cfg::new();
            cfg.minify_css = true;
            cfg.minify_js = true;
            cfg.enable_possibly_noncompliant();
            minify(&source, &cfg)
        }
        _ => source,
    };

    if gzip {
        let file = fs::File::create(&dest_path).expect("Failed to create output file");
        let mut encoder = GzEncoder::new(file, flate2::Compression::best());
        encoder.write_all(&minified).expect("Failed to write gzipped data");
        encoder.finish().expect("Failed to finish gzip compression");
    } else {
        fs::write(&dest_path, &minified).expect("Failed to write minified HTML");
    }
}
