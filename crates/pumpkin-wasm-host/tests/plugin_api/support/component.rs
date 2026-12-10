use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    path::PathBuf,
    process::Command,
    sync::{Mutex, OnceLock},
};

/// Compile each guest once per test process, using the same lockfile and WIT as the host.
pub(crate) fn fixture_path(fixture: &str, guest_target: &str) -> PathBuf {
    static BUILT: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();
    let mut built = BUILT
        .get_or_init(Mutex::default)
        .lock()
        .expect("fixture build lock");
    built
        .entry(format!("{fixture}/{guest_target}"))
        .or_insert_with(|| {
            let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("component-fixtures");
            std::fs::create_dir_all(&target).expect("fixture build directory");
            // Cargo releases its lock before we copy the output, so guard both operations.
            let build_lock = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(target.join("build.lock"))
                .expect("open fixture build lock");
            build_lock
                .lock()
                .expect("lock fixture builds across processes");
            let status = Command::new(env!("CARGO"))
                .args([
                    "build",
                    "--locked",
                    "-p",
                    "pumpkin-plugin-api-fixture",
                    "--no-default-features",
                    "--features",
                    fixture,
                    "--lib",
                    "--target",
                    guest_target,
                    "--target-dir",
                ])
                .arg(&target)
                .args(["--config", "profile.dev.opt-level=1"])
                .status()
                .expect("could not start fixture build");
            assert!(
                status.success(),
                "building {fixture} failed; install {guest_target} with rustup target add {guest_target}"
            );
            let output = target.join("fixtures").join(guest_target);
            std::fs::create_dir_all(&output).expect("fixture output directory");
            let path = output.join(format!("{fixture}.wasm"));
            let source = target
                .join(guest_target)
                .join("debug")
                .join("pumpkin_plugin_api_fixture.wasm");
            let mut source = File::open(source).expect("open the built fixture component");
            let mut artifact = tempfile::NamedTempFile::new_in(&output)
                .expect("create a temporary fixture artifact");
            std::io::copy(&mut source, artifact.as_file_mut())
                .expect("copy the selected fixture component");
            // Readers can keep loading the previous artifact until its replacement is complete.
            artifact
                .persist(&path)
                .expect("publish the fixture component");
            drop(build_lock);
            path
        })
        .clone()
}
