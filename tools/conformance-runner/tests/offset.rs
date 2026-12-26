//! Integration test verifying `conformance-runner` stops reading stdin at byte 45.

use std::fs::File;
use std::io::{self, Seek};
use std::path::Path;
use std::process::{Command, Stdio};

const MAX_PREFIX: u64 = 45;
const OUTPUT_LEN: usize = 65;

#[test]
fn stdin_file_offset_stops_at_max_prefix() -> io::Result<()> {
    let mut input = File::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))?;
    assert!(input.metadata()?.len() > MAX_PREFIX);
    let child_stdin = input.try_clone()?;

    let output = Command::new(env!("CARGO_BIN_EXE_conformance-runner"))
        .args(["--task", "UTXO-001"])
        .stdin(Stdio::from(child_stdin))
        .output()?;

    let malformed: [u8; OUTPUT_LEN] = core::array::from_fn(|i| u8::from(i == 0));
    assert!(output.status.success());
    assert_eq!(output.stdout.as_slice(), malformed.as_slice());
    assert_eq!(input.stream_position()?, MAX_PREFIX);
    Ok(())
}
