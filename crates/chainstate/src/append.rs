use alloc::{boxed::Box, vec::Vec};
use subcoin_consensus::flags::Network;
use subcoin_consensus::{Change, Crypto, Hash};

use crate::extension::{Anchor, Extension};
use crate::lineage::Lineage;
use crate::work::greater as work_gt;
use crate::{
    Cancellation, Effect, Fault, Journal, Kind, Outcome, Permit, Receipt, Reply, Request,
    ResultKind, Ticket, Tip, Write,
};

const MIN_RAW_LEN: usize = 81;
const MAX_RAW_LEN: usize = 4_000_000;
pub const MAX_DIRECT_BATCH_BLOCKS: usize = 256;
pub const MAX_DIRECT_BATCH_BYTES: usize = 64 * 1024 * 1024;
const COMMIT_DOMAIN: &[u8] = b"subcoin/v31/direct-extend/1\0";
const PRUNE_DOMAIN: &[u8] = b"subcoin/v31/direct-prune/1\0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    pub fork: Tip,
    pub disconnect: Vec<Tip>,
    pub connect: Vec<(Tip, u32)>,
}

impl Branch {
    fn check(&self, active: Tip, parent: Tip) -> Result<(), Fault> {
        if self.disconnect.is_empty()
            || self.disconnect.len().saturating_add(self.connect.len()) > crate::staging::MAX_STEPS
        {
            return Err(Fault::Unsupported);
        }
        let mut previous = self.fork;
        for &next in self.disconnect.iter().rev() {
            check_child(previous, next)?;
            previous = next;
        }
        if previous != active {
            return Err(Fault::Stale);
        }
        previous = self.fork;
        for &(next, _) in &self.connect {
            check_child(previous, next)?;
            previous = next;
        }
        if previous != parent {
            return Err(Fault::Stale);
        }
        Ok(())
    }
}

fn check_child(parent: Tip, child: Tip) -> Result<(), Fault> {
    if parent.height.checked_add(1) != Some(child.height)
        || child.hash == parent.hash
        || !work_gt(child.work, parent.work)
    {
        return Err(Fault::Corrupt);
    }
    Ok(())
}

#[derive(Debug)]
pub struct Append {
    pub staged: Option<crate::staging::Seal>,
    pub branch: Option<Branch>,
    pub network: Network,
    pub tip: Tip,
    pub raw: Vec<u8>,
    pub changes: Vec<Change>,
    pub overwrite: bool,
    pub mtp: u32,
    pub lineage_ctx: [u8; crate::lineage::CONTEXT_BYTES],
}

#[derive(Debug)]
pub struct BatchItem {
    pub request: Request,
    pub tip: Tip,
    pub raw: Vec<u8>,
    pub changes: Vec<Change>,
    pub overwrite: bool,
    pub mtp: u32,
    pub lineage_ctx: [u8; crate::lineage::CONTEXT_BYTES],
}

#[derive(Debug)]
pub struct AppendBatch {
    pub network: Network,
    pub items: Vec<BatchItem>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Reserving,
    Executing,
    Cancelling,
}

enum Pending {
    Extend(Box<Append>),
    ExtendBatch(Box<AppendBatch>),
    Prune(crate::prune::Window),
}

struct Flight {
    ticket: Ticket,
    phase: Phase,
    payload: Option<Pending>,
    next: Option<Lineage>,
    batch_expected: Option<Vec<Outcome>>,
}

pub struct Direct {
    boot: u64,
    generation: u64,
    parent: Lineage,
    journal: Journal,
    serial: u64,
    slot: Option<Anchor>,
    flight: Option<Flight>,
    fenced: bool,
}

impl Direct {
    pub fn open(
        boot: u64,
        generation: u64,
        parent: Lineage,
        journal: Journal,
    ) -> Result<Self, Fault> {
        if boot == 0 || generation == 0 {
            return Err(Fault::Corrupt);
        }
        journal.check(generation, parent.tip())?;
        if journal.pending.is_some() {
            return Err(Fault::Busy);
        }
        Ok(Self {
            boot,
            generation,
            parent,
            journal,
            serial: 0,
            slot: None,
            flight: None,
            fenced: false,
        })
    }

    /// A reservation alone retains no block bytes. Cancel it under the new boot.
    pub fn recover(
        boot: u64,
        generation: u64,
        parent: Lineage,
        journal: Journal,
    ) -> Result<(Self, Option<Write>), Fault> {
        let Some(request) = journal.pending else {
            return Self::open(boot, generation, parent, journal).map(|state| (state, None));
        };
        if boot == 0
            || !matches!(
                request.kind,
                Kind::Apply | Kind::Catalog | Kind::Stage | Kind::Prune
            )
        {
            return Err(Fault::Corrupt);
        }
        journal.check(generation, parent.tip())?;
        let ticket = Ticket {
            boot,
            dispatch: 1,
            request,
        };
        let payload = Cancellation {
            generation,
            tip: parent.tip(),
        };
        let flight = Some(Flight {
            ticket,
            phase: Phase::Cancelling,
            payload: None,
            next: None,
            batch_expected: None,
        });
        let state = Self {
            boot,
            generation,
            parent,
            journal,
            serial: 1,
            slot: None,
            flight,
            fenced: false,
        };
        Ok((state, Some(Write::Cancel(Permit { ticket, payload }))))
    }

    pub fn parent(&self) -> &Lineage {
        &self.parent
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn verify_boot(&self, boot: u64) -> Result<(), Fault> {
        if self.fenced {
            return Err(Fault::Fenced);
        }
        if self.boot != boot {
            return Err(Fault::Stale);
        }
        Ok(())
    }

    fn read_id(&mut self) -> Result<u64, Fault> {
        self.verify_boot(self.boot)?;
        if self.flight.is_some() || self.journal.pending.is_some() {
            return Err(Fault::Busy);
        }
        self.next_serial()
    }

    pub fn plan_query(
        &mut self,
        query: crate::native_query::Query,
    ) -> Result<crate::native_query::ReadPlan, Fault> {
        let id = self.read_id()?;
        crate::native_query::ReadPlan::issue(self, self.boot, id, query)
    }

    pub fn plan_peer(
        &mut self,
        floor: u32,
        request: crate::peer_read::Request,
    ) -> Result<crate::peer_read::Plan, Fault> {
        let id = self.read_id()?;
        crate::peer_read::Plan::issue(self, self.boot, id, floor, request)
    }

    pub fn issue(&mut self, now: u64) -> Result<Anchor, Fault> {
        if self.fenced {
            return Err(Fault::Fenced);
        }
        if self.slot.is_some() || self.flight.is_some() || self.journal.pending.is_some() {
            return Err(Fault::Busy);
        }
        let id = self.next_serial()?;
        let anchor = Anchor {
            boot: self.boot,
            generation: self.generation,
            snapshot: id,
            job: id,
            now,
        };
        self.slot = Some(anchor);
        Ok(anchor)
    }

    pub fn abandon(&mut self, anchor: Anchor) -> Result<(), Fault> {
        if self.fenced {
            return Err(Fault::Fenced);
        }
        match self.slot {
            Some(active) if active == anchor => {
                self.slot = None;
                Ok(())
            }
            _ => Err(Fault::Stale),
        }
    }

    pub fn propose(
        &mut self,
        crypto: &impl Crypto,
        raw: Vec<u8>,
        ext: Extension,
    ) -> Result<Write, Fault> {
        self.propose_from(crypto, raw, ext, None)
    }

    pub fn propose_from(
        &mut self,
        crypto: &impl Crypto,
        raw: Vec<u8>,
        ext: Extension,
        branch: Option<Branch>,
    ) -> Result<Write, Fault> {
        if self.fenced {
            return Err(Fault::Fenced);
        }
        if self.flight.is_some() || self.journal.pending.is_some() {
            return Err(Fault::Busy);
        }
        let anchor = ext.anchor();
        if self.slot != Some(anchor)
            || anchor.boot != self.boot
            || anchor.generation != self.generation
            || anchor.boot == 0
            || anchor.generation == 0
            || anchor.snapshot == 0
            || anchor.job == 0
        {
            return Err(Fault::Stale);
        }
        let active = self.parent.tip();
        let parent_tip = ext.parent();
        match &branch {
            Some(path) => path.check(active, parent_tip)?,
            None if parent_tip != active => return Err(Fault::Stale),
            None => {}
        }
        let network = self.parent.context(0).network;
        let next_ctx = ext.next().context(0);
        let child_tip = ext.next().tip();
        check_child(parent_tip, child_tip)?;
        if next_ctx.network != network || child_tip.hash == active.hash {
            return Err(Fault::Corrupt);
        }
        let kind = if crate::native_route::wins(active, child_tip) {
            Kind::Apply
        } else {
            Kind::Catalog
        };
        if !(MIN_RAW_LEN..=MAX_RAW_LEN).contains(&raw.len()) {
            return Err(Fault::Corrupt);
        }
        let header: &[u8; 80] = raw
            .get(..80)
            .and_then(|s| s.try_into().ok())
            .ok_or(Fault::Corrupt)?;
        let input_digest = crypto.sha256d(&raw);
        if input_digest != ext.digest()
            || header[4..36] != parent_tip.hash
            || crypto.sha256d(header) != child_tip.hash
        {
            return Err(Fault::Corrupt);
        }
        let sequence = increment(self.journal.sequence)?;
        let _ = increment(self.generation)?;
        let dispatch = increment(self.serial)?;
        let mtp = next_ctx.parent_mtp;
        let overwrite = ext.overwrite();
        let (next, changes) = ext.into_parts();
        let lineage_ctx = next.encode_context();
        let mut payload = Append {
            staged: None,
            branch,
            network,
            tip: child_tip,
            raw,
            changes,
            overwrite,
            mtp,
            lineage_ctx,
        };
        let digest = commitment(
            crypto,
            &payload,
            sequence,
            self.generation,
            active,
            input_digest,
        )?;
        let mut request = Request {
            sequence,
            digest,
            generation: self.generation,
            base: active,
            kind,
        };
        if kind == Kind::Apply
            && let Some(path) = &payload.branch
            && (path.disconnect.len() > 16 || path.connect.len() >= 16)
        {
            let seal = crate::staging::Seal::new(sequence, digest, path)?;
            request = seal.request(crypto, request, sequence)?;
            payload.staged = Some(seal);
        }
        let ticket = Ticket {
            boot: self.boot,
            dispatch,
            request,
        };
        self.serial = dispatch;
        self.slot = None;
        self.flight = Some(Flight {
            ticket,
            phase: Phase::Reserving,
            payload: Some(Pending::Extend(Box::new(payload))),
            next: Some(if kind == Kind::Catalog {
                self.parent.clone()
            } else {
                next
            }),
            batch_expected: None,
        });
        Ok(Write::ReserveExtension(Permit {
            ticket,
            payload: network,
        }))
    }

    /// Proposes an atomic direct-extension batch of `1..=MAX_DIRECT_BATCH_BLOCKS`
    /// contiguous blocks extending the active tip. Each block receives its own
    /// canonical `COMMIT_DOMAIN` `Request`/`Outcome` and increments `generation`
    /// and `sequence` by 1, preserving logical equivalence to sequential commits.
    pub fn propose_batch(
        &mut self,
        crypto: &impl Crypto,
        entries: Vec<(Vec<u8>, Extension)>,
    ) -> Result<Write, Fault> {
        if self.fenced {
            return Err(Fault::Fenced);
        }
        if self.flight.is_some() || self.journal.pending.is_some() {
            return Err(Fault::Busy);
        }
        if entries.is_empty() || entries.len() > MAX_DIRECT_BATCH_BLOCKS {
            return Err(Fault::Unsupported);
        }
        let total_raw: usize = entries
            .iter()
            .try_fold(0usize, |acc, (raw, _)| acc.checked_add(raw.len()))
            .ok_or(Fault::Overflow)?;
        if total_raw > MAX_DIRECT_BATCH_BYTES {
            return Err(Fault::Unsupported);
        }

        let Some(slot_anchor) = self.slot else {
            return Err(Fault::Stale);
        };
        if slot_anchor.boot != self.boot
            || slot_anchor.generation != self.generation
            || slot_anchor.boot == 0
            || slot_anchor.generation == 0
            || slot_anchor.snapshot == 0
            || slot_anchor.job == 0
        {
            return Err(Fault::Stale);
        }

        let network = self.parent.context(0).network;
        let mut cur_tip = self.parent.tip();
        let mut cur_seq = self.journal.sequence;
        let mut cur_gen = self.generation;
        let mut items = Vec::with_capacity(entries.len());
        let mut expected = Vec::with_capacity(entries.len());
        let mut final_next: Option<Lineage> = None;

        for (raw, ext) in entries {
            if ext.anchor() != slot_anchor || ext.parent() != cur_tip {
                return Err(Fault::Stale);
            }
            let next_ctx = ext.next().context(0);
            let child_tip = ext.next().tip();
            check_child(cur_tip, child_tip)?;
            if next_ctx.network != network
                || child_tip.hash == cur_tip.hash
                || !crate::native_route::wins(cur_tip, child_tip)
            {
                return Err(Fault::Corrupt);
            }
            if !(MIN_RAW_LEN..=MAX_RAW_LEN).contains(&raw.len()) {
                return Err(Fault::Corrupt);
            }
            let header: &[u8; 80] = raw
                .get(..80)
                .and_then(|s| s.try_into().ok())
                .ok_or(Fault::Corrupt)?;
            let input_digest = crypto.sha256d(&raw);
            if input_digest != ext.digest()
                || header[4..36] != cur_tip.hash
                || crypto.sha256d(header) != child_tip.hash
            {
                return Err(Fault::Corrupt);
            }

            let next_seq = increment(cur_seq)?;
            let next_gen = increment(cur_gen)?;
            let mtp = next_ctx.parent_mtp;
            let overwrite = ext.overwrite();
            let (next, changes) = ext.into_parts();
            let lineage_ctx = next.encode_context();

            let digest = direct_commitment(
                crypto,
                network,
                next_seq,
                cur_gen,
                cur_tip,
                child_tip,
                input_digest,
                raw.len(),
                mtp,
                overwrite,
                &changes,
            )?;
            let request = Request {
                sequence: next_seq,
                digest,
                generation: cur_gen,
                base: cur_tip,
                kind: Kind::Apply,
            };
            expected.push(Outcome {
                request,
                kind: Kind::Apply,
                generation: next_gen,
                tip: child_tip,
            });
            items.push(BatchItem {
                request,
                tip: child_tip,
                raw,
                changes,
                overwrite,
                mtp,
                lineage_ctx,
            });

            cur_tip = child_tip;
            cur_seq = next_seq;
            cur_gen = next_gen;
            final_next = Some(next);
        }

        let dispatch = increment(self.serial)?;
        let ticket = Ticket {
            boot: self.boot,
            dispatch,
            request: items[0].request,
        };
        self.serial = dispatch;
        self.slot = None;
        self.flight = Some(Flight {
            ticket,
            phase: Phase::Reserving,
            payload: Some(Pending::ExtendBatch(Box::new(AppendBatch {
                network,
                items,
            }))),
            next: final_next,
            batch_expected: Some(expected),
        });
        Ok(Write::ReserveExtension(Permit {
            ticket,
            payload: network,
        }))
    }

    pub fn propose_prune(
        &mut self,
        crypto: &impl Crypto,
        floor: u32,
    ) -> Result<Option<Write>, Fault> {
        if self.fenced {
            return Err(Fault::Fenced);
        }
        if self.slot.is_some() || self.flight.is_some() || self.journal.pending.is_some() {
            return Err(Fault::Busy);
        }
        let active = self.parent.tip();
        if floor > 0 && floor >= active.height {
            return Err(Fault::Corrupt);
        }
        // After a shorter-heavier reorg, pause pruning until tip grows past floor + RETAIN.
        if floor > 0 && floor >= crate::retention::oldest_required(active.height) {
            return Ok(None);
        }
        let Some(window) =
            crate::prune::plan(active.height, floor, 0, true).map_err(|_| Fault::Corrupt)?
        else {
            return Ok(None);
        };
        let network = self.parent.context(0).network;
        let sequence = increment(self.journal.sequence)?;
        let dispatch = increment(self.serial)?;
        let digest = prune_commitment(
            crypto,
            network,
            sequence,
            self.generation,
            active,
            floor,
            window,
        )?;
        let request = Request {
            sequence,
            digest,
            generation: self.generation,
            base: active,
            kind: Kind::Prune,
        };
        let ticket = Ticket {
            boot: self.boot,
            dispatch,
            request,
        };
        self.serial = dispatch;
        self.flight = Some(Flight {
            ticket,
            phase: Phase::Reserving,
            payload: Some(Pending::Prune(window)),
            next: None,
            batch_expected: None,
        });
        Ok(Some(Write::ReserveExtension(Permit {
            ticket,
            payload: network,
        })))
    }

    pub fn durable(&mut self, crypto: &impl Crypto, receipt: Receipt) -> Result<Effect, Fault> {
        if self.fenced {
            return Err(Fault::Fenced);
        }
        if receipt.ticket.boot != self.boot {
            self.fence();
            return Err(Fault::Stale);
        }
        let Some(flight) = self.flight.take() else {
            self.fence();
            return Err(Fault::Stale);
        };
        if flight.ticket != receipt.ticket {
            self.fence();
            return Err(Fault::Stale);
        }
        self.advance(crypto, flight, receipt.result)
            .inspect_err(|_| self.fence())
    }

    fn advance(
        &mut self,
        crypto: &impl Crypto,
        mut flight: Flight,
        result: ResultKind,
    ) -> Result<Effect, Fault> {
        let request = flight.ticket.request;
        match (flight.phase, result) {
            (Phase::Reserving, ResultKind::RolledBack) => {
                Ok(Effect::Reply(Reply::Failed(Fault::Unavailable)))
            }
            (Phase::Reserving, ResultKind::Reserved) => {
                if request.generation != self.generation || request.base != self.parent.tip() {
                    return Err(Fault::Corrupt);
                }
                let (payload, batch) = match (request.kind, flight.payload.take()) {
                    (Kind::Prune, Some(Pending::Prune(window))) if flight.next.is_none() => {
                        (Pending::Prune(window), None)
                    }
                    (Kind::Apply | Kind::Catalog | Kind::Stage, Some(Pending::Extend(payload))) => {
                        let next = flight.next.as_ref().ok_or(Fault::Corrupt)?;
                        if next.tip()
                            != if request.kind == Kind::Catalog {
                                self.parent.tip()
                            } else {
                                payload.tip
                            }
                        {
                            return Err(Fault::Corrupt);
                        }
                        let batch = if request.kind == Kind::Stage {
                            Some(
                                payload
                                    .staged
                                    .as_ref()
                                    .ok_or(Fault::Corrupt)?
                                    .batch(request, &payload)?,
                            )
                        } else {
                            None
                        };
                        (Pending::Extend(payload), batch)
                    }
                    (Kind::Apply, Some(Pending::ExtendBatch(batch))) => {
                        let next = flight.next.as_ref().ok_or(Fault::Corrupt)?;
                        let last_tip = batch.items.last().ok_or(Fault::Corrupt)?.tip;
                        if next.tip() != last_tip || batch.items[0].request != request {
                            return Err(Fault::Corrupt);
                        }
                        (Pending::ExtendBatch(batch), None)
                    }
                    _ => return Err(Fault::Corrupt),
                };
                let dispatch = self.next_serial()?;
                self.journal.reserve(request)?;
                flight.ticket.dispatch = dispatch;
                flight.phase = Phase::Executing;
                let ticket = flight.ticket;
                let write = match (payload, batch) {
                    (Pending::Prune(window), None) => Write::Prune(Permit {
                        ticket,
                        payload: window,
                    }),
                    (Pending::Extend(payload), Some(batch)) => {
                        flight.payload = Some(Pending::Extend(payload));
                        Write::AdvanceBranch(Permit {
                            ticket,
                            payload: batch,
                        })
                    }
                    (Pending::Extend(payload), None) => Write::Extend(Permit {
                        ticket,
                        payload: *payload,
                    }),
                    (Pending::ExtendBatch(batch), None) => Write::ExtendBatch(Permit {
                        ticket,
                        payload: *batch,
                    }),
                    _ => return Err(Fault::Corrupt),
                };
                self.flight = Some(flight);
                Ok(Effect::Persist(Box::new(write)))
            }
            (Phase::Executing, ResultKind::RolledBack) => {
                let ticket = Ticket {
                    boot: self.boot,
                    dispatch: self.next_serial()?,
                    request,
                };
                let payload = Cancellation {
                    generation: self.generation,
                    tip: self.parent.tip(),
                };
                self.flight = Some(Flight {
                    ticket,
                    phase: Phase::Cancelling,
                    payload: None,
                    next: None,
                    batch_expected: None,
                });
                Ok(Effect::Persist(Box::new(Write::Cancel(Permit {
                    ticket,
                    payload,
                }))))
            }
            (Phase::Cancelling, ResultKind::Terminal(o)) => {
                let o = *o;
                if o != (Outcome {
                    request,
                    kind: Kind::Cancel,
                    generation: self.generation,
                    tip: self.parent.tip(),
                }) {
                    return Err(Fault::Corrupt);
                }
                self.journal.record(o)?;
                Ok(Effect::Reply(Reply::Committed(o)))
            }
            (Phase::Executing, ResultKind::Terminal(o)) if request.kind == Kind::Stage => {
                if *o
                    != (Outcome {
                        request,
                        kind: Kind::Stage,
                        generation: self.generation,
                        tip: self.parent.tip(),
                    })
                {
                    return Err(Fault::Corrupt);
                }
                let Some(Pending::Extend(block)) = flight.payload.as_ref() else {
                    return Err(Fault::Corrupt);
                };
                let seal = block.staged.as_ref().ok_or(Fault::Corrupt)?;
                self.journal.record(*o)?;
                let sequence = increment(request.sequence)?;
                let next = if seal.final_sequence()? == sequence {
                    let digest = commitment(
                        crypto,
                        block,
                        sequence,
                        self.generation,
                        self.parent.tip(),
                        crypto.sha256d(&block.raw),
                    )?;
                    Request {
                        sequence,
                        digest,
                        kind: Kind::Apply,
                        ..request
                    }
                } else {
                    seal.request(crypto, request, sequence)?
                };
                let ticket = Ticket {
                    boot: self.boot,
                    dispatch: self.next_serial()?,
                    request: next,
                };
                let network = block.network;
                flight.ticket = ticket;
                flight.phase = Phase::Reserving;
                self.flight = Some(flight);
                Ok(Effect::Persist(Box::new(Write::ReserveExtension(Permit {
                    ticket,
                    payload: network,
                }))))
            }
            (Phase::Executing, ResultKind::Terminal(o)) if request.kind == Kind::Prune => {
                let o = *o;
                if flight.payload.is_some()
                    || flight.next.is_some()
                    || o != (Outcome {
                        request,
                        kind: Kind::Prune,
                        generation: self.generation,
                        tip: self.parent.tip(),
                    })
                {
                    return Err(Fault::Corrupt);
                }
                self.journal.record(o)?;
                Ok(Effect::Reply(Reply::Committed(o)))
            }
            (Phase::Executing, ResultKind::TerminalBatch(outcomes))
                if request.kind == Kind::Apply =>
            {
                let next = flight.next.ok_or(Fault::Corrupt)?;
                let expected = flight.batch_expected.ok_or(Fault::Corrupt)?;
                if outcomes.is_empty() || outcomes != expected {
                    return Err(Fault::Corrupt);
                }
                for (idx, o) in outcomes.iter().copied().enumerate() {
                    if idx > 0 {
                        self.journal.reserve(o.request)?;
                    }
                    self.journal.record(o)?;
                }
                self.generation = outcomes.last().ok_or(Fault::Corrupt)?.generation;
                self.parent = next;
                Ok(Effect::Reply(Reply::CommittedBatch(outcomes)))
            }
            (Phase::Executing, ResultKind::Terminal(o))
                if matches!(request.kind, Kind::Apply | Kind::Catalog) =>
            {
                let o = *o;
                let next = flight.next.ok_or(Fault::Corrupt)?;
                let next_gen = increment(self.generation)?;
                if o != (Outcome {
                    request,
                    kind: request.kind,
                    generation: next_gen,
                    tip: next.tip(),
                }) {
                    return Err(Fault::Corrupt);
                }
                self.journal.record(o)?;
                self.parent = next;
                self.generation = next_gen;
                Ok(Effect::Reply(Reply::Committed(o)))
            }
            _ => Err(Fault::Corrupt),
        }
    }

    fn next_serial(&mut self) -> Result<u64, Fault> {
        self.serial = increment(self.serial)?;
        Ok(self.serial)
    }
    fn fence(&mut self) {
        self.fenced = true;
        self.slot = None;
        self.flight = None;
    }
}

fn increment(n: u64) -> Result<u64, Fault> {
    n.checked_add(1).ok_or(Fault::Overflow)
}

fn put_len(buf: &mut Vec<u8>, len: usize) -> Result<(), Fault> {
    buf.extend_from_slice(
        &u64::try_from(len)
            .map_err(|_| Fault::Overflow)?
            .to_le_bytes(),
    );
    Ok(())
}
fn put_tip(buf: &mut Vec<u8>, tip: Tip) {
    buf.extend_from_slice(&tip.hash);
    buf.extend_from_slice(&tip.height.to_le_bytes());
    for limb in tip.work {
        buf.extend_from_slice(&limb.to_le_bytes());
    }
}
fn rules_id(network: Network) -> &'static [u8] {
    match network {
        Network::Mainnet => b"mainnet-v31",
        Network::Regtest => b"regtest-v31",
    }
}
pub(crate) fn prune_commitment(
    crypto: &impl Crypto,
    network: Network,
    sequence: u64,
    generation: u64,
    active: Tip,
    floor: u32,
    window: crate::prune::Window,
) -> Result<Hash, Fault> {
    let rules = rules_id(network);
    let mut buf = Vec::new();
    buf.extend_from_slice(PRUNE_DOMAIN);
    put_len(&mut buf, rules.len())?;
    buf.extend_from_slice(rules);
    buf.extend_from_slice(&sequence.to_le_bytes());
    buf.extend_from_slice(&generation.to_le_bytes());
    put_tip(&mut buf, active);
    buf.extend_from_slice(&floor.to_le_bytes());
    buf.extend_from_slice(&window.first.to_le_bytes());
    buf.extend_from_slice(&window.last.to_le_bytes());
    Ok(crypto.sha256d(&buf))
}
#[allow(clippy::too_many_arguments)]
fn direct_commitment(
    crypto: &impl Crypto,
    network: Network,
    sequence: u64,
    generation: u64,
    parent: Tip,
    tip: Tip,
    input_digest: Hash,
    raw_len: usize,
    mtp: u32,
    overwrite: bool,
    changes: &[Change],
) -> Result<Hash, Fault> {
    let rules = rules_id(network);
    let mut buf = Vec::new();
    buf.extend_from_slice(COMMIT_DOMAIN);
    put_len(&mut buf, rules.len())?;
    buf.extend_from_slice(rules);
    buf.push(3);
    buf.extend_from_slice(&sequence.to_le_bytes());
    buf.extend_from_slice(&generation.to_le_bytes());
    buf.extend_from_slice(&input_digest);
    put_len(&mut buf, raw_len)?;
    put_tip(&mut buf, parent);
    put_tip(&mut buf, tip);
    buf.extend_from_slice(&mtp.to_le_bytes());
    buf.push(u8::from(overwrite));
    put_len(&mut buf, changes.len())?;
    for c in changes {
        buf.extend_from_slice(&c.key.txid);
        buf.extend_from_slice(&c.key.vout.to_le_bytes());
        for side in [&c.before, &c.after] {
            buf.push(u8::from(side.is_some()));
            if let Some(v) = side {
                buf.extend_from_slice(&v.sats.to_le_bytes());
                buf.extend_from_slice(&v.height.to_le_bytes());
                buf.push(u8::from(v.coinbase));
                put_len(&mut buf, v.script.len())?;
                buf.extend_from_slice(&v.script);
            }
        }
    }
    Ok(crypto.sha256d(&buf))
}

pub(crate) fn commitment(
    crypto: &impl Crypto,
    plan: &Append,
    sequence: u64,
    generation: u64,
    parent: Tip,
    input_digest: Hash,
) -> Result<Hash, Fault> {
    if plan.branch.is_none() {
        return direct_commitment(
            crypto,
            plan.network,
            sequence,
            generation,
            parent,
            plan.tip,
            input_digest,
            plan.raw.len(),
            plan.mtp,
            plan.overwrite,
            &plan.changes,
        );
    }
    let rules = rules_id(plan.network);
    let mut buf = Vec::new();
    if let Some(route) = &plan.branch {
        buf.extend_from_slice(b"subcoin/v31/branch-extend/1\0");
        put_tip(&mut buf, route.fork);
        put_len(&mut buf, route.disconnect.len())?;
        for &tip in &route.disconnect {
            put_tip(&mut buf, tip);
        }
        put_len(&mut buf, route.connect.len())?;
        for &(tip, mtp) in &route.connect {
            put_tip(&mut buf, tip);
            buf.extend_from_slice(&mtp.to_le_bytes());
        }
    } else {
        buf.extend_from_slice(COMMIT_DOMAIN);
    }
    put_len(&mut buf, rules.len())?;
    buf.extend_from_slice(rules);
    buf.push(3);
    buf.extend_from_slice(&sequence.to_le_bytes());
    buf.extend_from_slice(&generation.to_le_bytes());
    buf.extend_from_slice(&input_digest);
    put_len(&mut buf, plan.raw.len())?;
    put_tip(&mut buf, parent);
    put_tip(&mut buf, plan.tip);
    buf.extend_from_slice(&plan.mtp.to_le_bytes());
    buf.push(u8::from(plan.overwrite));
    put_len(&mut buf, plan.changes.len())?;
    for c in &plan.changes {
        buf.extend_from_slice(&c.key.txid);
        buf.extend_from_slice(&c.key.vout.to_le_bytes());
        for side in [&c.before, &c.after] {
            buf.push(u8::from(side.is_some()));
            if let Some(v) = side {
                buf.extend_from_slice(&v.sats.to_le_bytes());
                buf.extend_from_slice(&v.height.to_le_bytes());
                buf.push(u8::from(v.coinbase));
                put_len(&mut buf, v.script.len())?;
                buf.extend_from_slice(&v.script);
            }
        }
    }
    Ok(crypto.sha256d(&buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use subcoin_consensus::{Coin, OutPoint};

    const MERKLE: Hash = [
        0x3b, 0xa3, 0xed, 0xfd, 0x7a, 0x7b, 0x12, 0xb2, 0x7a, 0xc7, 0x2c, 0x3e, 0x67, 0x76, 0x8f,
        0x61, 0x7f, 0xc8, 0x1b, 0xc3, 0x88, 0x8a, 0x51, 0x32, 0x3a, 0x9f, 0xb8, 0xaa, 0x4b, 0x1e,
        0x5e, 0x4a,
    ];
    const GEN_HASH: Hash = [
        0x06, 0x22, 0x6e, 0x46, 0x11, 0x1a, 0x0b, 0x59, 0xca, 0xaf, 0x12, 0x60, 0x43, 0xeb, 0x5b,
        0xbf, 0x28, 0xc3, 0x4f, 0x3a, 0x5e, 0x33, 0x2a, 0x1f, 0xc7, 0xb2, 0xb7, 0x3c, 0xf1, 0x88,
        0x91, 0x0f,
    ];
    const TAIL: [u8; 12] = [
        0xda, 0xe5, 0x49, 0x4d, 0xff, 0xff, 0x7f, 0x20, 0x02, 0x00, 0x00, 0x00,
    ];
    const PUBKEY: [u8; 65] = [
        0x04, 0x67, 0x8a, 0xfd, 0xb0, 0xfe, 0x55, 0x48, 0x27, 0x19, 0x67, 0xf1, 0xa6, 0x71, 0x30,
        0xb7, 0x10, 0x5c, 0xd6, 0xa8, 0x28, 0xe0, 0x39, 0x09, 0xa6, 0x79, 0x62, 0xe0, 0xea, 0x1f,
        0x61, 0xde, 0xb6, 0x49, 0xf6, 0xbc, 0x3f, 0x4c, 0xef, 0x38, 0xc4, 0xf3, 0x55, 0x04, 0xe5,
        0x1e, 0xc1, 0x12, 0xde, 0x5c, 0x38, 0x4d, 0xf7, 0xba, 0x0b, 0x8d, 0x57, 0x8a, 0x4c, 0x70,
        0x2b, 0x6b, 0xf1, 0x1d, 0x5f,
    ];

    struct StubCrypto;
    impl Crypto for StubCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            if msg.len() == 80 && msg[68..80] == TAIL {
                return GEN_HASH;
            }
            if msg.len() == 204 {
                return MERKLE;
            }
            let mut s = [0x9e37_79b9_7f4a_7c15u64; 4];
            for (i, &b) in msg.iter().enumerate() {
                let k = i & 3;
                s[k] = s[k].rotate_left(13).wrapping_mul(0xbf58_476d_1ce4_e5b9)
                    ^ u64::from(b)
                    ^ (i as u64);
                s[(k + 1) & 3] ^= s[k].rotate_right(7);
            }
            let mut out = [0u8; 32];
            for (i, v) in s.into_iter().enumerate() {
                out[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
            }
            out
        }
    }

    fn regtest() -> Lineage {
        let mut b = Vec::with_capacity(285);
        for p in [
            &[1u8, 0, 0, 0][..],
            &[0; 32],
            &MERKLE,
            &TAIL,
            &[1, 1, 0, 0, 0, 1],
            &[0; 32],
            &[
                0xff, 0xff, 0xff, 0xff, 0x4d, 0x04, 0xff, 0xff, 0x00, 0x1d, 0x01, 0x04, 0x45,
            ],
            b"The Times 03/Jan/2009 Chancellor on brink of second bailout for banks",
            &[
                0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0xf2, 0x05, 0x2a, 0x01, 0x00, 0x00, 0x00, 0x43,
                0x41,
            ],
            &PUBKEY,
            &[0xac, 0, 0, 0, 0],
        ] {
            b.extend_from_slice(p);
        }
        Lineage::genesis(&StubCrypto, Network::Regtest, &b).unwrap()
    }

    #[test]
    fn open_issue_and_matching_abandon() {
        let g = regtest();
        assert_eq!(
            Direct::open(0, 1, g.clone(), Journal::default()).err(),
            Some(Fault::Corrupt)
        );
        assert_eq!(
            Direct::open(1, 0, g.clone(), Journal::default()).err(),
            Some(Fault::Corrupt)
        );
        assert_eq!(
            Direct::open(1, 2, g.clone(), Journal::default()).err(),
            Some(Fault::Corrupt)
        );
        let mut pending = Journal::default();
        pending
            .reserve(Request {
                sequence: 1,
                digest: [1; 32],
                generation: 1,
                base: g.tip(),
                kind: Kind::Apply,
            })
            .unwrap();
        assert_eq!(
            Direct::open(1, 1, g.clone(), pending).err(),
            Some(Fault::Busy)
        );
        let mut d = Direct::open(7, 1, g, Journal::default()).unwrap();
        let a1 = d.issue(100).unwrap();
        assert!(
            a1 == Anchor {
                boot: 7,
                generation: 1,
                snapshot: 1,
                job: 1,
                now: 100
            }
        );
        assert_eq!(d.issue(101).err(), Some(Fault::Busy));
        assert_eq!(d.abandon(Anchor { boot: 8, ..a1 }), Err(Fault::Stale));
        assert_eq!(d.abandon(Anchor { job: 2, ..a1 }), Err(Fault::Stale));
        assert_eq!(d.issue(101).err(), Some(Fault::Busy));
        assert_eq!(d.abandon(a1), Ok(()));
        assert_eq!(d.abandon(a1), Err(Fault::Stale));
        let a2 = d.issue(102).unwrap();
        assert!(a2.job > a1.job && a2.snapshot == a2.job);
    }

    #[test]
    fn wrong_boot_unknown_ack_and_rollback_paths() {
        let g = regtest();
        let tip = g.tip();
        let req = Request {
            sequence: 1,
            digest: [9; 32],
            generation: 1,
            base: tip,
            kind: Kind::Apply,
        };
        let t = Ticket {
            boot: 7,
            dispatch: 1,
            request: req,
        };
        let mut d = Direct::open(7, 1, g.clone(), Journal::default()).unwrap();
        assert_eq!(
            d.durable(
                &StubCrypto,
                Receipt {
                    ticket: t,
                    result: ResultKind::Reserved
                }
            )
            .err(),
            Some(Fault::Stale)
        );
        assert_eq!(d.issue(1).err(), Some(Fault::Fenced));

        let mut d = Direct::open(7, 1, g.clone(), Journal::default()).unwrap();
        d.journal.reserve(req).unwrap();
        let live = Ticket {
            boot: 7,
            dispatch: 2,
            request: req,
        };
        let out = Outcome {
            request: req,
            kind: Kind::Apply,
            generation: 2,
            tip: Tip {
                hash: [2; 32],
                height: 1,
                work: [4, 0, 0, 0],
            },
        };
        d.flight = Some(Flight {
            ticket: live,
            phase: Phase::Executing,
            payload: None,
            next: Some(g.clone()),
            batch_expected: None,
        });
        assert_eq!(
            d.durable(
                &StubCrypto,
                Receipt {
                    ticket: Ticket { boot: 8, ..live },
                    result: ResultKind::Terminal(Box::new(out))
                }
            )
            .err(),
            Some(Fault::Stale)
        );
        assert_eq!((d.generation(), d.parent().tip()), (1, tip));
        assert_eq!(
            d.durable(
                &StubCrypto,
                Receipt {
                    ticket: live,
                    result: ResultKind::Terminal(Box::new(out))
                }
            )
            .err(),
            Some(Fault::Fenced)
        );

        let mut d = Direct::open(7, 1, g.clone(), Journal::default()).unwrap();
        d.flight = Some(Flight {
            ticket: t,
            phase: Phase::Reserving,
            payload: None,
            next: None,
            batch_expected: None,
        });
        assert!(matches!(
            d.durable(
                &StubCrypto,
                Receipt {
                    ticket: t,
                    result: ResultKind::RolledBack
                }
            ),
            Ok(Effect::Reply(Reply::Failed(Fault::Unavailable)))
        ));
        assert_eq!((d.generation(), d.journal.sequence), (1, 0));

        let payload = Append {
            staged: None,
            branch: None,
            network: Network::Regtest,
            tip,
            raw: vec![0; 81],
            changes: Vec::new(),
            overwrite: false,
            mtp: 0,
            lineage_ctx: [0; crate::lineage::CONTEXT_BYTES],
        };
        d.flight = Some(Flight {
            ticket: t,
            phase: Phase::Reserving,
            payload: Some(Pending::Extend(Box::new(payload))),
            next: Some(g),
            batch_expected: None,
        });
        let ext_t = match d
            .durable(
                &StubCrypto,
                Receipt {
                    ticket: t,
                    result: ResultKind::Reserved,
                },
            )
            .unwrap()
        {
            Effect::Persist(w) => {
                assert!(matches!(*w, Write::Extend(_)));
                w.ticket()
            }
            _ => panic!("expected extend"),
        };
        let can_t = match d
            .durable(
                &StubCrypto,
                Receipt {
                    ticket: ext_t,
                    result: ResultKind::RolledBack,
                },
            )
            .unwrap()
        {
            Effect::Persist(w) => {
                assert!(matches!(*w, Write::Cancel(_)));
                w.ticket()
            }
            _ => panic!("expected cancel"),
        };
        let cancel = Outcome {
            request: req,
            kind: Kind::Cancel,
            generation: 1,
            tip,
        };
        assert!(
            matches!(d.durable(&StubCrypto,Receipt { ticket: can_t, result: ResultKind::Terminal(Box::new(cancel)) }), Ok(Effect::Reply(Reply::Committed(o))) if o == cancel)
        );
        assert_eq!((d.generation(), d.parent().tip()), (1, tip));
        assert!(d.issue(200).is_ok());
    }

    #[test]
    fn commitment_and_work_order() {
        let p = Tip {
            hash: [1; 32],
            height: 0,
            work: [2, 0, 0, 0],
        };
        let c = Tip {
            hash: [2; 32],
            height: 1,
            work: [4, 0, 0, 0],
        };
        let ch = vec![Change {
            key: OutPoint {
                txid: [3; 32],
                vout: 0,
            },
            before: None,
            after: Some(Coin {
                sats: 50,
                height: 1,
                coinbase: true,
                script: vec![0x51],
            }),
        }];
        let mut plan = Append {
            staged: None,
            branch: None,
            network: Network::Regtest,
            tip: c,
            raw: vec![0; 100],
            changes: ch,
            overwrite: false,
            mtp: 10,
            lineage_ctx: [0; crate::lineage::CONTEXT_BYTES],
        };
        let base = commitment(&StubCrypto, &plan, 1, 1, p, [4; 32]).unwrap();
        plan.network = Network::Mainnet;
        assert_ne!(
            base,
            commitment(&StubCrypto, &plan, 1, 1, p, [4; 32]).unwrap()
        );
        plan.network = Network::Regtest;
        plan.mtp = 11;
        assert_ne!(
            base,
            commitment(&StubCrypto, &plan, 1, 1, p, [4; 32]).unwrap()
        );
        plan.mtp = 10;
        plan.overwrite = true;
        assert_ne!(
            base,
            commitment(&StubCrypto, &plan, 1, 1, p, [4; 32]).unwrap()
        );
        plan.overwrite = false;
        plan.changes.clear();
        assert_ne!(
            base,
            commitment(&StubCrypto, &plan, 1, 1, p, [4; 32]).unwrap()
        );
        assert!(
            work_gt([0, 1, 0, 0], [u64::MAX, 0, 0, 0])
                && !work_gt([u64::MAX, 0, 0, 0], [0, 1, 0, 0])
        );
    }

    fn regtest_at(height: u32) -> Lineage {
        let mut cur = regtest();
        let t0 = 1_296_688_602u32;
        let bits = 0x207f_ffffu32;
        for h in 1..=height {
            let time = t0 + h;
            let mut hdr = [0u8; 80];
            hdr[0..4].copy_from_slice(&4i32.to_le_bytes());
            hdr[4..36].copy_from_slice(&cur.tip().hash);
            hdr[68..72].copy_from_slice(&time.to_le_bytes());
            hdr[72..76].copy_from_slice(&bits.to_le_bytes());
            let mut advanced = None;
            for nonce in 0u32..1024 {
                hdr[76..80].copy_from_slice(&nonce.to_le_bytes());
                if let Ok(next) = cur.advance(&StubCrypto, &hdr, u64::from(time)) {
                    advanced = Some(next);
                    break;
                }
            }
            cur = advanced.expect("regtest header");
        }
        cur
    }

    #[test]
    fn peer_plan_binds_window_request_and_lease() {
        use crate::peer_read::{Request, SnapshotReply};
        let mut d = Direct::open(7, 1, regtest_at(289), Journal::default()).unwrap();
        let tip = d.parent().tip();
        let q = Request {
            session: 7,
            request: 9,
            height: 2,
            hash: [4; 32],
            witness: true,
        };
        for height in [1, 290] {
            assert_eq!(
                d.plan_peer(0, Request { height, ..q }).err(),
                Some(Fault::NoService)
            );
        }
        assert_eq!(d.plan_peer(2, q).err(), Some(Fault::Corrupt));
        assert_eq!(
            d.plan_peer(1, Request { session: 0, ..q }).err(),
            Some(Fault::Conflict)
        );
        let mut finish = |query, floor, generation, now| {
            let plan = d.plan_peer(1, q).unwrap();
            let reply = SnapshotReply {
                boot: 7,
                id: plan.id(),
                generation,
                tip,
                floor,
                query,
                pinned_ms: 0,
                raw: Vec::new(),
            };
            plan.finish(&StubCrypto, &d, reply, now).unwrap_err()
        };
        assert_eq!(finish(q, 1, 1, 4999), Fault::Corrupt);
        assert_eq!(finish(q, 1, 1, 5000), Fault::Expired);
        assert_eq!(finish(q, 1, 2, 0), Fault::Stale);
        assert_eq!(finish(q, 0, 1, 0), Fault::Conflict);
        for changed in [
            Request { session: 8, ..q },
            Request { request: 10, ..q },
            Request {
                witness: false,
                ..q
            },
            Request { height: 3, ..q },
            Request { hash: [3; 32], ..q },
        ] {
            assert_eq!(finish(changed, 1, 1, 0), Fault::Conflict);
        }
    }

    #[test]
    fn prune_lifecycle_quiescence_and_bounds() {
        let mut low = Direct::open(7, 1, regtest_at(288), Journal::default()).unwrap();
        assert!(low.propose_prune(&StubCrypto, 0).unwrap().is_none());
        assert_eq!((low.serial, low.journal.sequence), (0, 0));

        let chain = regtest_at(289);
        let tip = chain.tip();
        let mut d = Direct::open(7, 1, chain, Journal::default()).unwrap();
        assert_eq!(
            d.propose_prune(&StubCrypto, 289).err(),
            Some(Fault::Corrupt)
        );
        let anchor = d.issue(10).unwrap();
        assert_eq!(d.propose_prune(&StubCrypto, 0).err(), Some(Fault::Busy));
        assert_eq!(d.abandon(anchor), Ok(()));

        let res_t = match d.propose_prune(&StubCrypto, 0).unwrap().expect("prune") {
            Write::ReserveExtension(p) => {
                assert_eq!(*p.payload(), Network::Regtest);
                let r = p.ticket().request;
                assert_eq!(
                    (r.kind, r.sequence, r.generation, r.base),
                    (Kind::Prune, 1, 1, tip)
                );
                p.ticket()
            }
            _ => panic!("expected reserve extension"),
        };
        assert_eq!(d.issue(11).err(), Some(Fault::Busy));
        assert_eq!(d.propose_prune(&StubCrypto, 0).err(), Some(Fault::Busy));

        let prune_t = match d
            .durable(
                &StubCrypto,
                Receipt {
                    ticket: res_t,
                    result: ResultKind::Reserved,
                },
            )
            .unwrap()
        {
            Effect::Persist(w) => match *w {
                Write::Prune(p) => {
                    assert_eq!(*p.payload(), crate::prune::Window { first: 1, last: 1 });
                    assert!(p.ticket().dispatch > res_t.dispatch);
                    p.ticket()
                }
                _ => panic!("expected prune"),
            },
            _ => panic!("expected persist"),
        };
        let out = Outcome {
            request: prune_t.request,
            kind: Kind::Prune,
            generation: 1,
            tip,
        };
        assert!(matches!(
            d.durable(
                &StubCrypto,
                Receipt {
                    ticket: prune_t,
                    result: ResultKind::Terminal(Box::new(out)),
                },
            ),
            Ok(Effect::Reply(Reply::Committed(o))) if o == out
        ));
        assert_eq!((d.generation(), d.parent().tip()), (1, tip));
        assert!(d.propose_prune(&StubCrypto, 1).unwrap().is_none());

        d.journal.sequence = u64::MAX;
        assert_eq!(d.propose_prune(&StubCrypto, 0).err(), Some(Fault::Overflow));
        d.journal.sequence = 1;
        d.serial = u64::MAX;
        assert_eq!(d.propose_prune(&StubCrypto, 0).err(), Some(Fault::Overflow));
        d.serial = 3;
        assert_eq!(
            d.durable(
                &StubCrypto,
                Receipt {
                    ticket: prune_t,
                    result: ResultKind::Terminal(Box::new(out)),
                },
            )
            .err(),
            Some(Fault::Stale)
        );
        assert_eq!(d.propose_prune(&StubCrypto, 0).err(), Some(Fault::Fenced));
    }

    #[test]
    fn prune_rollback_cancel_and_recover() {
        let chain = regtest_at(290);
        let tip = chain.tip();
        let mut d = Direct::open(7, 1, chain.clone(), Journal::default()).unwrap();
        let t0 = d.propose_prune(&StubCrypto, 0).unwrap().unwrap().ticket();
        assert!(matches!(
            d.durable(
                &StubCrypto,
                Receipt {
                    ticket: t0,
                    result: ResultKind::RolledBack,
                },
            ),
            Ok(Effect::Reply(Reply::Failed(Fault::Unavailable)))
        ));
        assert_eq!(d.journal.sequence, 0);

        let res_t = d.propose_prune(&StubCrypto, 1).unwrap().unwrap().ticket();
        let prune_t = match d
            .durable(
                &StubCrypto,
                Receipt {
                    ticket: res_t,
                    result: ResultKind::Reserved,
                },
            )
            .unwrap()
        {
            Effect::Persist(w) => match *w {
                Write::Prune(p) => {
                    assert_eq!(*p.payload(), crate::prune::Window { first: 2, last: 2 });
                    p.ticket()
                }
                _ => panic!("expected prune"),
            },
            _ => panic!("expected persist"),
        };
        let pending = d.journal.clone();
        assert_eq!(
            Direct::open(8, 1, chain.clone(), pending.clone()).err(),
            Some(Fault::Busy)
        );
        assert_eq!(
            Direct::recover(0, 1, chain.clone(), pending.clone()).err(),
            Some(Fault::Corrupt)
        );
        let (mut rec, cancel_w) = Direct::recover(8, 1, chain.clone(), pending).unwrap();
        let rec_t = match cancel_w.expect("cancel write") {
            Write::Cancel(p) => {
                assert_eq!(*p.payload(), Cancellation { generation: 1, tip });
                assert_eq!((p.ticket().boot, p.ticket().dispatch), (8, 1));
                p.ticket()
            }
            _ => panic!("expected cancel"),
        };
        let rec_cancel = Outcome {
            request: rec_t.request,
            kind: Kind::Cancel,
            generation: 1,
            tip,
        };
        assert!(matches!(
            rec.durable(
                &StubCrypto,
                Receipt {
                    ticket: rec_t,
                    result: ResultKind::Terminal(Box::new(rec_cancel)),
                },
            ),
            Ok(Effect::Reply(Reply::Committed(o))) if o == rec_cancel
        ));
        assert_eq!((rec.generation(), rec.parent().tip()), (1, tip));
        assert!(rec.issue(50).is_ok());

        let can_t = match d
            .durable(
                &StubCrypto,
                Receipt {
                    ticket: prune_t,
                    result: ResultKind::RolledBack,
                },
            )
            .unwrap()
        {
            Effect::Persist(w) => {
                assert!(matches!(*w, Write::Cancel(_)));
                w.ticket()
            }
            _ => panic!("expected cancel"),
        };
        let cancel = Outcome {
            request: prune_t.request,
            kind: Kind::Cancel,
            generation: 1,
            tip,
        };
        assert!(matches!(
            d.durable(
                &StubCrypto,
                Receipt {
                    ticket: can_t,
                    result: ResultKind::Terminal(Box::new(cancel)),
                },
            ),
            Ok(Effect::Reply(Reply::Committed(o))) if o == cancel
        ));
        assert_eq!((d.generation(), d.parent().tip()), (1, tip));
        assert!(d.issue(60).is_ok());
    }

    #[test]
    fn prune_rejects_mutated_outcome_stale_permit_and_binds_digest() {
        let chain = regtest_at(289);
        let tip = chain.tip();
        let mut wrong_tip = tip;
        wrong_tip.hash[0] ^= 1;
        for (kind, generation, out_tip) in [
            (Kind::Prune, 2, tip),
            (Kind::Prune, 1, wrong_tip),
            (Kind::Apply, 1, tip),
        ] {
            let mut d = Direct::open(7, 1, chain.clone(), Journal::default()).unwrap();
            let res_t = d.propose_prune(&StubCrypto, 0).unwrap().unwrap().ticket();
            let prune_t = match d
                .durable(
                    &StubCrypto,
                    Receipt {
                        ticket: res_t,
                        result: ResultKind::Reserved,
                    },
                )
                .unwrap()
            {
                Effect::Persist(w) => w.ticket(),
                _ => panic!("expected persist"),
            };
            let bad = Outcome {
                request: prune_t.request,
                kind,
                generation,
                tip: out_tip,
            };
            assert_eq!(
                d.durable(
                    &StubCrypto,
                    Receipt {
                        ticket: prune_t,
                        result: ResultKind::Terminal(Box::new(bad)),
                    },
                )
                .err(),
                Some(Fault::Corrupt)
            );
            assert_eq!(d.propose_prune(&StubCrypto, 0).err(), Some(Fault::Fenced));
        }

        let mut d = Direct::open(7, 1, chain, Journal::default()).unwrap();
        let res_t = d.propose_prune(&StubCrypto, 0).unwrap().unwrap().ticket();
        let _ = d
            .durable(
                &StubCrypto,
                Receipt {
                    ticket: res_t,
                    result: ResultKind::Reserved,
                },
            )
            .unwrap();
        assert_eq!(
            d.durable(
                &StubCrypto,
                Receipt {
                    ticket: res_t,
                    result: ResultKind::RolledBack,
                },
            )
            .err(),
            Some(Fault::Stale)
        );
        assert_eq!(d.propose_prune(&StubCrypto, 0).err(), Some(Fault::Fenced));

        let w = crate::prune::Window { first: 1, last: 1 };
        let base = prune_commitment(&StubCrypto, Network::Regtest, 1, 1, tip, 0, w).unwrap();
        assert_ne!(
            base,
            prune_commitment(&StubCrypto, Network::Mainnet, 1, 1, tip, 0, w).unwrap()
        );
        assert_ne!(
            base,
            prune_commitment(&StubCrypto, Network::Regtest, 2, 1, tip, 0, w).unwrap()
        );
        assert_ne!(
            base,
            prune_commitment(&StubCrypto, Network::Regtest, 1, 2, tip, 0, w).unwrap()
        );
        assert_ne!(
            base,
            prune_commitment(&StubCrypto, Network::Regtest, 1, 1, wrong_tip, 0, w).unwrap()
        );
        assert_ne!(
            base,
            prune_commitment(&StubCrypto, Network::Regtest, 1, 1, tip, 1, w).unwrap()
        );
        assert_ne!(
            base,
            prune_commitment(
                &StubCrypto,
                Network::Regtest,
                1,
                1,
                tip,
                0,
                crate::prune::Window { first: 1, last: 0 }
            )
            .unwrap()
        );
        assert_ne!(
            base,
            prune_commitment(
                &StubCrypto,
                Network::Regtest,
                1,
                1,
                tip,
                0,
                crate::prune::Window { first: 0, last: 1 }
            )
            .unwrap()
        );
    }
}
