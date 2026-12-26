use crate::{
    Fault, Kind, Request, Tip,
    append::{Append, Branch},
};
use alloc::vec::Vec;
use subcoin_consensus::{Crypto, Hash, flags::Network};

use crate::batch_bounds;
pub const MAX_STEPS: usize = batch_bounds::MAX_STEPS as usize;

#[derive(Debug)]
pub struct Batch {
    pub network: Network,
    pub job: u64,
    pub cursor: u32,
    pub target: Tip,
    pub fork: Tip,
    pub plan: Hash,
    pub disconnect: Vec<Tip>,
    pub connect: Vec<(Tip, u32)>,
    pub final_chunk: bool,
}

#[derive(Debug)]
pub struct Seal {
    pub job: u64,
    pub batches: u32,
    pub plan: Hash,
}

impl Seal {
    pub(crate) fn new(job: u64, plan: Hash, path: &Branch) -> Result<Self, Fault> {
        if job <= 1 {
            return Err(Fault::Unsupported);
        }
        let batches =
            batch_bounds::batches(path.disconnect.len() as u64, path.connect.len() as u64)
                .ok_or(Fault::Unsupported)?;
        let seal = Self {
            job,
            plan,
            batches: batches as u32,
        };
        seal.final_sequence()?;
        Ok(seal)
    }
    pub(crate) fn final_sequence(&self) -> Result<u64, Fault> {
        self.job
            .checked_add(self.batches.into())
            .ok_or(Fault::Overflow)
    }
    fn cursor(&self, sequence: u64) -> Result<u32, Fault> {
        let i = sequence.checked_sub(self.job).ok_or(Fault::Stale)?;
        if i >= u64::from(self.batches) {
            return Err(Fault::Stale);
        }
        Ok(i as u32)
    }
    pub(crate) fn request(
        &self,
        crypto: &impl Crypto,
        base: Request,
        sequence: u64,
    ) -> Result<Request, Fault> {
        let cursor = self.cursor(sequence)?;
        // The original plan binds the ordered route, body and active view.
        let mut data = b"subcoin/v31/stage-req/1\0".to_vec();
        data.extend(self.job.to_be_bytes());
        data.extend(self.plan);
        data.extend(self.batches.to_be_bytes());
        data.extend(cursor.to_be_bytes());
        Ok(Request {
            kind: Kind::Stage,
            sequence,
            digest: crypto.sha256d(&data),
            ..base
        })
    }
    pub(crate) fn batch(&self, request: Request, block: &Append) -> Result<Batch, Fault> {
        let cursor = self.cursor(request.sequence)?;
        let path = block.branch.as_ref().ok_or(Fault::Corrupt)?;
        let window = batch_bounds::bounds(
            path.disconnect.len() as u64,
            path.connect.len() as u64,
            u64::from(cursor),
        )
        .ok_or(Fault::Corrupt)?;
        let disconnect = path.disconnect
            [window.disconnect_start as usize..window.disconnect_end as usize]
            .to_vec();
        let connect =
            path.connect[window.connect_start as usize..window.connect_end as usize].to_vec();
        let final_chunk = window.final_chunk;
        Ok(Batch {
            network: block.network,
            job: self.job,
            cursor,
            target: block.tip,
            fork: path.fork,
            plan: self.plan,
            disconnect,
            connect,
            final_chunk,
        })
    }
}
