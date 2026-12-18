//! The `realsim` binary, end to end.
//!
//! Every invocation runs in its own temporary working directory, so a regression that writes to the working
//! directory leaves its files there, where the test sees them, and never in the repository.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::common::{nearest_f32, read_wav, reference_wav_spec};

const BINARY: &str = env!("CARGO_BIN_EXE_realsim");

/// The names of the entries in `dir`, sorted.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// O7 and the Definition of Done: one run of the binary writes the three WAV files of the reference
/// configuration into a new output directory.
#[test]
fn binary_writes_three_wav_files() {
    let dir = tempfile::tempdir().unwrap();
    // Does not exist yet: the binary creates it.
    let out = dir.path().join("renders");
    let output = Command::new(BINARY)
        .arg(&out)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "status {}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();

    let peak = nearest_f32(0.95);
    for quantity in ["displacement", "velocity", "acceleration"] {
        let path = out.join(format!("{quantity}.wav"));
        assert!(
            stdout.contains(&path.display().to_string()),
            "stdout does not mention {}: {stdout}",
            path.display()
        );
        let (spec, samples) = read_wav(&path);
        assert_eq!(spec, reference_wav_spec(), "{quantity}");
        assert_eq!(samples.len(), 240_000, "{quantity}");
        assert!(
            samples.iter().all(|s| s.is_finite() && s.abs() <= peak),
            "{quantity} has samples that are not finite or exceed the target"
        );
    }

    assert_eq!(
        entries(&out),
        ["acceleration.wav", "displacement.wav", "velocity.wav"]
    );
    // Nothing else was written into the working directory.
    assert_eq!(entries(dir.path()), ["renders"]);
}

/// More than one argument, or an option, is a usage error: exit code 2, a usage message, and no files, neither
/// in the requested directory nor in the working directory.
#[test]
fn binary_rejects_invalid_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let out_arg = dir.path().join("renders").into_os_string();
    for args in [
        vec![out_arg.clone(), out_arg.clone()],
        vec!["--help".into()],
    ] {
        let output = Command::new(BINARY)
            .args(&args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "args {args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("usage: realsim [OUT_DIR]"), "{stderr}");
        assert!(
            entries(dir.path()).is_empty(),
            "args {args:?} left files behind: {:?}",
            entries(dir.path())
        );
    }
}
