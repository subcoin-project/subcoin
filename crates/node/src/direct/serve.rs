//! Synchronous PE-11 reads for the isolated outbound regtest qualification session.
use super::{Fault, Replay, Result, btc, db, sc};
use btc::flags::Network;
use sc::{peer_read::Request, retention::RETAIN};

impl Replay {
    /// Count only verified, uninterrupted blocks with retained undo. No mainnet serving.
    pub fn peer_window(&mut self) -> Result<(u32, u32)> {
        let (tip, generation) = self.position()?;
        if self.direct.parent().context(0).network != Network::Regtest {
            return Ok((tip.height, 0));
        }
        match self.store.verify_peer_window(&self.crypto, tip, generation) {
            Ok(n) => Ok((tip.height, n)),
            Err(db::StoreError::Fault(Fault::Busy | Fault::Expired)) => Ok((tip.height, 0)),
            Err(e) => Err(self.fence(format!("peer window: {e}"))),
        }
    }

    /// Caller owns session freshness and service eligibility. The query lease ends before return.
    pub fn peer_block(
        &mut self,
        session: u64,
        request: u64,
        hash: btc::Hash,
        witness: bool,
    ) -> Result<Option<Vec<u8>>> {
        let (tip, generation) = self.position()?;
        if self.direct.parent().context(0).network != Network::Regtest
            || tip.height < RETAIN
            || session == 0
            || request == 0
        {
            return Ok(None);
        }
        let (floor, Some(height)) = self
            .store
            .peer_index(tip, generation, hash)
            .map_err(|e| self.fence(format!("peer index: {e}")))?
        else {
            return Ok(None);
        };
        let query = Request {
            session,
            request,
            hash,
            height,
            witness,
        };
        let plan = match self.direct.plan_peer(floor, query) {
            Ok(p) => p,
            Err(Fault::Busy | Fault::NoService) => return Ok(None),
            Err(e) => return Err(self.fence(format!("peer plan: {e:?}"))),
        };
        match self.store.read_peer_block(&self.crypto, &self.direct, plan) {
            Ok(raw) => Ok(Some(raw)),
            Err(db::StoreError::Fault(Fault::Busy | Fault::Expired)) => Ok(None),
            Err(e) => Err(self.fence(format!("peer body: {e}"))),
        }
    }
}
