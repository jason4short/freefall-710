//! Runs each test body in its own process. See [`crate::test`].

use std::process::{Command, ExitCode, Termination};

const CHILD_ENV: &str = "FREEFALL_TEST_CHILD";

pub fn run<T: Termination>(module_path: &str, name: &str, body: impl FnOnce() -> T) {
    if std::env::var_os(CHILD_ENV).is_some() {
        // A test may return a `Result`; an `Err` is a failure, as with `#[test]`.
        let outcome = body().report();
        assert!(outcome == ExitCode::SUCCESS, "the test returned an error");
        return;
    }

    // libtest names a test by its path inside the test crate.
    let test_path = match module_path.split_once("::") {
        Some((_crate, modules)) => format!("{modules}::{name}"),
        None => name.to_string(),
    };
    let output = Command::new(std::env::current_exe().expect("test executable path"))
        // `--include-ignored`: the child must run the test even when it is
        // marked `#[ignore]`; the parent only gets here if it was asked to.
        .args([
            &test_path,
            "--exact",
            "--include-ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, "1")
        .output()
        .expect("failed to start the test's child process");

    // Through print!/eprint! so the harness captures it like any test output.
    print!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success(),
        "test failed in its child process ({})",
        output.status
    );
    // A filter that matched nothing would also exit successfully.
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("test result: ok. 1 passed"),
        "the child process did not run {test_path}"
    );
}
