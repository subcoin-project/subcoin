//! Offline restart probe on a private copy of the early mainnet replay.
use std::{fs::File, io::BufWriter, path::PathBuf};
use subcoin_consensus::flags::Network;
use subcoin_node::direct::Replay;

fn main() -> subcoin_node::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let (Some(dir), Some(out), None) = (args.next(), args.next(), args.next()) else {
        return Err("expected private datadir and new output".into());
    };
    let dir = PathBuf::from(dir);
    let mut replay = Replay::open(
        &dir,
        Network::Mainnet,
        include_bytes!("../../../fixtures/mainnet/genesis.bin"),
        1780000000,
    )?;
    let (tip, generation) = replay.position()?;
    if (tip.height, generation) != (91881, 91882) {
        return Err("unexpected replay position".into());
    }
    let mut out = BufWriter::new(File::create_new(out).map_err(|e| e.to_string())?);
    let count = replay.write_checkpoint(&mut out)?;
    println!(
        "height={} generation={generation} count={count}",
        tip.height
    );
    Ok(())
}
