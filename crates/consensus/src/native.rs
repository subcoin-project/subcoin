//! Native non-genesis block UTXO validation and atomic state transition.
//!
//! Pinned to Bitcoin Core v31.0 (`6574cb40869b96b9ffc79c19dc8f4e467d60f321`)
//! mainnet and default regtest without overrides. Validates raw block bytes
//! against an immutable parent snapshot (`UtxoView`) and returns a private
//! `Transition` without mutating host state or authorizing publication.
//!
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::ancestry::{self, Context};
use crate::bip30::{self, Bip30ConnectClass};
use crate::checker::SigCache;
use crate::engine::ScriptCrypto;
use crate::flags::{self, Network};
use crate::locks::{self, LockDeployment, LockDomainError, RelativeLockInput};
use crate::money;
use crate::precheck::{Block, PrecheckError};
use crate::sigops::{SigOpCost, SigOpError, SigOpFlags};
use crate::spend;
use crate::spend_step::{self, CoinSpend, SpendStepError};
use crate::wiretx::Tx;
use crate::witness::{self, WitnessProgram};
use crate::{Change, Coin, Error, Hash, OutPoint};

const OP_RETURN: u8 = 0x6a;
const MAX_SCRIPT_SIZE: usize = 10_000;

pub use subcoin_primitives::genesis_hash;

/// Read-only exact candidate-branch snapshot at `ctx.parent_hash`.
pub trait UtxoView {
    fn coin(&self, key: &OutPoint) -> Result<Option<Coin>, Error>;
    fn mtp(&self, height: u32) -> Result<u32, Error>;
}

/// Private validated block transition; carries no authority to publish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transition {
    pub hash: Hash,
    pub work: [u64; 4],
    pub changes: Vec<Change>,
    pub fees: u64,
    pub overwrite: bool,
}

/// One prechecked block paired with its contextual parent state for batch validation.
pub struct BatchBlock<'a> {
    pub block: &'a Block<'a>,
    pub ctx: Context,
}

/// Result of cross-block batch validation: longest valid prefix plus first failing block.
#[derive(Debug)]
pub struct BatchValidation {
    pub transitions: Vec<Transition>,
    pub failed: Option<(usize, PrecheckError)>,
}

/// Validates the next non-genesis block on `ctx` against read-only `view`.
pub fn validate<C: ScriptCrypto + Sync, V: UtxoView>(
    crypto: &C,
    raw: &[u8],
    ctx: &Context,
    view: &V,
) -> Result<Transition, PrecheckError> {
    // Height errors take precedence over malformed block bytes.
    checked_height(ctx.parent_height)?;
    let block = Block::check(crypto, raw, ctx.network)?;
    validate_checked(crypto, &block, ctx, view)
}

fn checked_height(parent_height: u32) -> Result<u32, PrecheckError> {
    let height = parent_height
        .checked_add(1)
        .ok_or(PrecheckError::Resource("height-overflow"))?;
    if height > bip30::MAX_BLOCK_HEIGHT {
        return Err(PrecheckError::Resource("height-overflow"));
    }
    Ok(height)
}

/// Validates a block already checked for `ctx.network` with the same hash semantics.
pub fn validate_checked<C: ScriptCrypto + Sync, V: UtxoView>(
    crypto: &C,
    block: &Block<'_>,
    ctx: &Context,
    view: &V,
) -> Result<Transition, PrecheckError> {
    let height = checked_height(ctx.parent_height)?;
    let block_hash = block.hash();
    if block_hash == genesis_hash(ctx.network) {
        return Err(PrecheckError::Unsupported("genesis-block"));
    }
    let work =
        ancestry::contextual_header(crypto, block.header(), ctx).map_err(map_context_error)?;
    ancestry::contextual_block(crypto, block, ctx)?;

    if bip30_enforce(
        ctx.network,
        height,
        &block_hash,
        ctx.bip34_ancestor.as_ref(),
    )? {
        for tx in block.txs() {
            for idx in 0..tx.outputs.len() {
                let vout =
                    u32::try_from(idx).map_err(|_| PrecheckError::Resource("vout-overflow"))?;
                let key = OutPoint {
                    txid: tx.txid,
                    vout,
                };
                if view.coin(&key).map_err(map_view_error)?.is_some() {
                    return Err(PrecheckError::Invalid("bad-txns-BIP30"));
                }
            }
        }
    }

    let script_flags = flags::script_flags(ctx.network, height, &block_hash);
    let sigop_flags = if script_flags.p2sh && script_flags.witness {
        SigOpFlags::P2shWitness
    } else if script_flags.p2sh {
        SigOpFlags::P2sh
    } else {
        SigOpFlags::LegacyOnly
    };
    let (lock_deployment, net_id) = match ctx.network {
        Network::Mainnet => (LockDeployment::Mainnet, 0u8),
        Network::Regtest => (LockDeployment::Regtest, 1u8),
    };

    let Some((coinbase, rest)) = block.txs().split_first() else {
        return Err(PrecheckError::Invalid("bad-blk-length"));
    };

    let mut overlay = Overlay::new(view);
    let mut sigops = SigOpCost::new();
    let mut total_fees = 0u64;

    let coinbase_out = tx_value_out(coinbase)?;
    add_legacy_tx_sigops(&mut sigops, coinbase)?;
    add_tx_outputs(
        &mut overlay,
        coinbase,
        height,
        Some((ctx.network, &block_hash)),
    )?;

    let mut script_jobs: Vec<(&Tx<'_>, Vec<Coin>)> = Vec::with_capacity(rest.len());
    let mut deferred_err: Option<PrecheckError> = None;

    for tx in rest {
        let mut spent_coins = Vec::with_capacity(tx.inputs.len());
        let mut missing = false;
        for inp in &tx.inputs {
            match overlay.get(&inp.prev) {
                Ok(Some(coin)) => spent_coins.push(coin),
                Ok(None) => {
                    deferred_err = Some(PrecheckError::Invalid("bad-txns-inputs-missingorspent"));
                    missing = true;
                    break;
                }
                Err(e) => {
                    deferred_err = Some(e);
                    missing = true;
                    break;
                }
            }
        }
        if missing {
            break;
        }

        let mut value_in = 0u64;
        for coin in &spent_coins {
            let spent = CoinSpend {
                height: coin.height,
                coinbase: coin.coinbase,
                sats: coin.sats,
            };
            if let Err(e) = spend_step::spend_coin(&mut value_in, height, spent) {
                deferred_err = Some(map_spend_error(e));
                break;
            }
        }
        if deferred_err.is_some() {
            break;
        }

        let value_out = match tx_value_out(tx) {
            Ok(v) => v,
            Err(e) => {
                deferred_err = Some(e);
                break;
            }
        };
        if let Err(e) = spend_step::accumulate_tx_fee(&mut total_fees, value_in, value_out) {
            deferred_err = Some(map_spend_error(e));
            break;
        }

        let bip68_active = locks::is_bip68_enforced(lock_deployment, height, tx.version);
        let mut rel_inputs = Vec::with_capacity(tx.inputs.len());
        for (inp, coin) in tx.inputs.iter().zip(&spent_coins) {
            let coin_prev_mtp = if bip68_active
                && !locks::is_relative_lock_disabled(inp.sequence)
                && locks::is_relative_lock_time_based(inp.sequence)
            {
                let prev_h = coin.height.saturating_sub(1);
                if prev_h == ctx.parent_height {
                    ctx.parent_mtp
                } else {
                    match view.mtp(prev_h) {
                        Ok(m) => m,
                        Err(e) => {
                            deferred_err = Some(map_view_error(e));
                            break;
                        }
                    }
                }
            } else {
                0
            };
            rel_inputs.push(RelativeLockInput {
                sequence: inp.sequence,
                coin_height: coin.height,
                coin_prev_mtp,
            });
        }
        if deferred_err.is_some() {
            break;
        }
        let seq_ok = match locks::check_sequence_locks(
            lock_deployment,
            height,
            ctx.parent_mtp,
            tx.version,
            &rel_inputs,
        ) {
            Ok(ok) => ok,
            Err(e) => {
                deferred_err = Some(map_lock_error(e));
                break;
            }
        };
        if !seq_ok {
            deferred_err = Some(PrecheckError::Invalid("bad-txns-nonfinal"));
            break;
        }

        if let Err(e) = add_legacy_tx_sigops(&mut sigops, tx) {
            deferred_err = Some(e);
            break;
        }
        for (inp, coin) in tx.inputs.iter().zip(&spent_coins) {
            if let Err(e) = sigops.add_spent_input(
                &coin.script,
                inp.script,
                inp.witness.last().copied(),
                sigop_flags,
                witness::is_p2sh,
                |s| WitnessProgram::decode(s).map(|p| (p.version().as_u8(), p.program())),
            ) {
                deferred_err = Some(map_sigop_error(e));
                break;
            }
        }
        if deferred_err.is_some() {
            break;
        }

        for (inp, coin) in tx.inputs.iter().zip(&spent_coins) {
            if let Err(e) = overlay.spend(inp.prev, coin.clone()) {
                deferred_err = Some(e);
                break;
            }
        }
        if deferred_err.is_some() {
            break;
        }
        if let Err(e) = add_tx_outputs(&mut overlay, tx, height, None) {
            deferred_err = Some(e);
            break;
        }
        script_jobs.push((tx, spent_coins));
    }

    // Dense blocks parallelize both `SigCache::new` and input verification per tx;
    // small tx-count blocks flatten per input so a single huge-input tx still scales.
    if script_jobs.len() >= 64 {
        crypto
            .verify_batch(script_jobs.len(), &|tx_idx| {
                let (tx, spent_coins) = &script_jobs[tx_idx];
                let cache = SigCache::new(crypto, tx, spent_coins, script_flags)?;
                for input_idx in 0..cache.tx().inputs.len() {
                    spend::verify_input(&cache, input_idx)?;
                }
                Ok(())
            })
            .map_err(map_context_error)?;
    } else {
        // Pre-build caches in tx order; on the first `SigCache::new` error stop and
        // verify only earlier txs, so their script errors beat `cache_err` and
        // `deferred_err` exactly as sequential verification would.
        let mut caches = Vec::with_capacity(script_jobs.len());
        let mut cache_err: Option<Error> = None;
        for (tx, spent_coins) in &script_jobs {
            match SigCache::new(crypto, tx, spent_coins, script_flags) {
                Ok(cache) => caches.push(cache),
                Err(e) => {
                    cache_err = Some(e);
                    break;
                }
            }
        }
        // Flatten inputs in strict (tx_idx, input_idx) order so the earliest
        // script error in sequential order wins under parallel verification.
        let mut flat: Vec<(usize, usize)> = Vec::new();
        for (tx_idx, cache) in caches.iter().enumerate() {
            for input_idx in 0..cache.tx().inputs.len() {
                flat.push((tx_idx, input_idx));
            }
        }
        crypto
            .verify_batch(flat.len(), &|job_idx| {
                let (tx_idx, input_idx) = flat[job_idx];
                spend::verify_input(&caches[tx_idx], input_idx)
            })
            .map_err(map_context_error)?;
        if let Some(e) = cache_err {
            return Err(map_context_error(e));
        }
    }
    if let Some(err) = deferred_err {
        return Err(err);
    }

    if !money::coinbase_within_reward(coinbase_out, net_id, height, total_fees) {
        return Err(PrecheckError::Invalid("bad-cb-amount"));
    }

    let (changes, overwrite) = overlay.into_changes();
    Ok(Transition {
        hash: block_hash,
        work,
        changes,
        fees: total_fees,
        overwrite,
    })
}

struct ScannedBlock {
    hash: Hash,
    work: [u64; 4],
    height: u32,
    net_id: u8,
    coinbase_out: u64,
    total_fees: u64,
    change_start: usize,
    change_end: usize,
    overwrite: bool,
    deferred_err: Option<PrecheckError>,
}

struct BatchScriptJob<'a> {
    block_idx: usize,
    tx: &'a Tx<'a>,
    spent_coins: Vec<Coin>,
    script_flags: flags::ScriptFlags,
}

/// View-free batch scan output ready for parallel script verification after
/// releasing any storage snapshot lease.
pub struct PreparedBatch<'a> {
    scanned: Vec<ScannedBlock>,
    all_jobs: Vec<BatchScriptJob<'a>>,
    all_changes: Vec<Change>,
    early_fail: Option<(usize, PrecheckError)>,
}

/// Scans a contiguous batch of prechecked blocks against `view` (contextual
/// checks, BIP30, UTXO lookups, intra-batch MTP, sigops, and undo collection)
/// without running script verification, so callers can release read snapshots
/// before calling [`PreparedBatch::verify_scripts`].
pub fn prepare_batch_checked<'a, C: ScriptCrypto, V: UtxoView>(
    crypto: &C,
    blocks: &[BatchBlock<'a>],
    view: &V,
) -> PreparedBatch<'a> {
    if blocks.is_empty() {
        return PreparedBatch {
            scanned: Vec::new(),
            all_jobs: Vec::new(),
            all_changes: Vec::new(),
            early_fail: None,
        };
    }

    let mut overlay = Overlay::new(view);
    let mut intra_mtps: Vec<(u32, u32)> = Vec::with_capacity(blocks.len());
    let mut scanned: Vec<ScannedBlock> = Vec::with_capacity(blocks.len());
    let mut all_jobs: Vec<BatchScriptJob<'a>> = Vec::new();
    let mut early_fail: Option<(usize, PrecheckError)> = None;

    for (block_idx, item) in blocks.iter().enumerate() {
        let block = item.block;
        let ctx = &item.ctx;
        intra_mtps.push((ctx.parent_height, ctx.parent_mtp));

        let height = match checked_height(ctx.parent_height) {
            Ok(h) => h,
            Err(e) => {
                early_fail = Some((block_idx, e));
                break;
            }
        };
        let block_hash = block.hash();
        if block_hash == genesis_hash(ctx.network) {
            early_fail = Some((block_idx, PrecheckError::Unsupported("genesis-block")));
            break;
        }
        let work = match ancestry::contextual_header(crypto, block.header(), ctx) {
            Ok(w) => w,
            Err(e) => {
                early_fail = Some((block_idx, map_context_error(e)));
                break;
            }
        };
        if let Err(e) = ancestry::contextual_block(crypto, block, ctx) {
            early_fail = Some((block_idx, e));
            break;
        }

        // Enforce BIP30 against this block's immediate parent view (including earlier blocks in batch).
        let enforce_bip30 = match bip30_enforce(
            ctx.network,
            height,
            &block_hash,
            ctx.bip34_ancestor.as_ref(),
        ) {
            Ok(v) => v,
            Err(e) => {
                early_fail = Some((block_idx, e));
                break;
            }
        };
        if enforce_bip30 {
            let mut dup_err = None;
            'bip30: for tx in block.txs() {
                for idx in 0..tx.outputs.len() {
                    let Ok(vout) = u32::try_from(idx) else {
                        dup_err = Some(PrecheckError::Resource("vout-overflow"));
                        break 'bip30;
                    };
                    let key = OutPoint {
                        txid: tx.txid,
                        vout,
                    };
                    match overlay.get(&key) {
                        Ok(Some(_)) => {
                            dup_err = Some(PrecheckError::Invalid("bad-txns-BIP30"));
                            break 'bip30;
                        }
                        Ok(None) => {}
                        Err(e) => {
                            dup_err = Some(e);
                            break 'bip30;
                        }
                    }
                }
            }
            if let Some(e) = dup_err {
                early_fail = Some((block_idx, e));
                break;
            }
        }

        let script_flags = flags::script_flags(ctx.network, height, &block_hash);
        let sigop_flags = if script_flags.p2sh && script_flags.witness {
            SigOpFlags::P2shWitness
        } else if script_flags.p2sh {
            SigOpFlags::P2sh
        } else {
            SigOpFlags::LegacyOnly
        };
        let (lock_deployment, net_id) = match ctx.network {
            Network::Mainnet => (LockDeployment::Mainnet, 0u8),
            Network::Regtest => (LockDeployment::Regtest, 1u8),
        };

        let Some((coinbase, rest)) = block.txs().split_first() else {
            early_fail = Some((block_idx, PrecheckError::Invalid("bad-blk-length")));
            break;
        };

        let change_start = overlay.changes.len();
        overlay.overwrite = false;
        let mut sigops = SigOpCost::new();
        let mut total_fees = 0u64;

        let coinbase_out = match tx_value_out(coinbase) {
            Ok(v) => v,
            Err(e) => {
                early_fail = Some((block_idx, e));
                break;
            }
        };
        if let Err(e) = add_legacy_tx_sigops(&mut sigops, coinbase) {
            early_fail = Some((block_idx, e));
            break;
        }
        if let Err(e) = add_tx_outputs(
            &mut overlay,
            coinbase,
            height,
            Some((ctx.network, &block_hash)),
        ) {
            early_fail = Some((block_idx, e));
            break;
        }

        let mut deferred_err: Option<PrecheckError> = None;

        for tx in rest {
            let mut spent_coins = Vec::with_capacity(tx.inputs.len());
            let mut missing = false;
            for inp in &tx.inputs {
                match overlay.get(&inp.prev) {
                    Ok(Some(coin)) => spent_coins.push(coin),
                    Ok(None) => {
                        deferred_err =
                            Some(PrecheckError::Invalid("bad-txns-inputs-missingorspent"));
                        missing = true;
                        break;
                    }
                    Err(e) => {
                        deferred_err = Some(e);
                        missing = true;
                        break;
                    }
                }
            }
            if missing {
                break;
            }

            let mut value_in = 0u64;
            for coin in &spent_coins {
                let spent = CoinSpend {
                    height: coin.height,
                    coinbase: coin.coinbase,
                    sats: coin.sats,
                };
                if let Err(e) = spend_step::spend_coin(&mut value_in, height, spent) {
                    deferred_err = Some(map_spend_error(e));
                    break;
                }
            }
            if deferred_err.is_some() {
                break;
            }

            let value_out = match tx_value_out(tx) {
                Ok(v) => v,
                Err(e) => {
                    deferred_err = Some(e);
                    break;
                }
            };
            if let Err(e) = spend_step::accumulate_tx_fee(&mut total_fees, value_in, value_out) {
                deferred_err = Some(map_spend_error(e));
                break;
            }

            let bip68_active = locks::is_bip68_enforced(lock_deployment, height, tx.version);
            let mut rel_inputs = Vec::with_capacity(tx.inputs.len());
            for (inp, coin) in tx.inputs.iter().zip(&spent_coins) {
                let coin_prev_mtp = if bip68_active
                    && !locks::is_relative_lock_disabled(inp.sequence)
                    && locks::is_relative_lock_time_based(inp.sequence)
                {
                    let prev_h = coin.height.saturating_sub(1);
                    if let Some(&(_, m)) = intra_mtps.iter().find(|&&(h, _)| h == prev_h) {
                        m
                    } else {
                        match view.mtp(prev_h) {
                            Ok(m) => m,
                            Err(e) => {
                                deferred_err = Some(map_view_error(e));
                                break;
                            }
                        }
                    }
                } else {
                    0
                };
                rel_inputs.push(RelativeLockInput {
                    sequence: inp.sequence,
                    coin_height: coin.height,
                    coin_prev_mtp,
                });
            }
            if deferred_err.is_some() {
                break;
            }
            let seq_ok = match locks::check_sequence_locks(
                lock_deployment,
                height,
                ctx.parent_mtp,
                tx.version,
                &rel_inputs,
            ) {
                Ok(ok) => ok,
                Err(e) => {
                    deferred_err = Some(map_lock_error(e));
                    break;
                }
            };
            if !seq_ok {
                deferred_err = Some(PrecheckError::Invalid("bad-txns-nonfinal"));
                break;
            }

            if let Err(e) = add_legacy_tx_sigops(&mut sigops, tx) {
                deferred_err = Some(e);
                break;
            }
            for (inp, coin) in tx.inputs.iter().zip(&spent_coins) {
                if let Err(e) = sigops.add_spent_input(
                    &coin.script,
                    inp.script,
                    inp.witness.last().copied(),
                    sigop_flags,
                    witness::is_p2sh,
                    |s| WitnessProgram::decode(s).map(|p| (p.version().as_u8(), p.program())),
                ) {
                    deferred_err = Some(map_sigop_error(e));
                    break;
                }
            }
            if deferred_err.is_some() {
                break;
            }

            for (inp, coin) in tx.inputs.iter().zip(&spent_coins) {
                if let Err(e) = overlay.spend(inp.prev, coin.clone()) {
                    deferred_err = Some(e);
                    break;
                }
            }
            if deferred_err.is_some() {
                break;
            }
            if let Err(e) = add_tx_outputs(&mut overlay, tx, height, None) {
                deferred_err = Some(e);
                break;
            }
            all_jobs.push(BatchScriptJob {
                block_idx,
                tx,
                spent_coins,
                script_flags,
            });
        }

        let stop_after = deferred_err.is_some()
            || !money::coinbase_within_reward(coinbase_out, net_id, height, total_fees);
        scanned.push(ScannedBlock {
            hash: block_hash,
            work,
            height,
            net_id,
            coinbase_out,
            total_fees,
            change_start,
            change_end: overlay.changes.len(),
            overwrite: overlay.overwrite,
            deferred_err,
        });
        if stop_after {
            break;
        }
    }

    let (all_changes, _) = overlay.into_changes();
    PreparedBatch {
        scanned,
        all_jobs,
        all_changes,
        early_fail,
    }
}

impl<'a> PreparedBatch<'a> {
    /// Runs one flat cross-block parallel script verification pass with
    /// lowest-index error precedence and returns the longest valid prefix.
    pub fn verify_scripts<C: ScriptCrypto + Sync>(self, crypto: &C) -> BatchValidation {
        let Self {
            scanned,
            all_jobs,
            all_changes,
            early_fail,
        } = self;
        if scanned.is_empty() {
            return BatchValidation {
                transitions: Vec::new(),
                failed: early_fail,
            };
        }

        const PARALLEL_TX_THRESHOLD: usize = 64;
        let script_fail: Option<(usize, PrecheckError)> = if all_jobs.len() >= PARALLEL_TX_THRESHOLD
        {
            let first_bad_job = AtomicUsize::new(usize::MAX);
            let script_res = crypto.verify_batch(all_jobs.len(), &|job_idx| {
                let job = &all_jobs[job_idx];
                let res = (|| {
                    let cache = SigCache::new(crypto, job.tx, &job.spent_coins, job.script_flags)?;
                    for input_idx in 0..cache.tx().inputs.len() {
                        spend::verify_input(&cache, input_idx)?;
                    }
                    Ok(())
                })();
                if res.is_err() {
                    first_bad_job.fetch_min(job_idx, Ordering::AcqRel);
                }
                res
            });
            match script_res {
                Ok(()) => None,
                Err(err) => {
                    let bad_job = first_bad_job.load(Ordering::Acquire);
                    let bad_block = all_jobs.get(bad_job).map_or(0, |j| j.block_idx);
                    Some((bad_block, map_context_error(err)))
                }
            }
        } else {
            let mut caches: Vec<(usize, SigCache<'_, C>)> = Vec::with_capacity(all_jobs.len());
            let mut cache_fail: Option<(usize, PrecheckError)> = None;
            for job in &all_jobs {
                match SigCache::new(crypto, job.tx, &job.spent_coins, job.script_flags) {
                    Ok(cache) => caches.push((job.block_idx, cache)),
                    Err(e) => {
                        cache_fail = Some((job.block_idx, map_context_error(e)));
                        break;
                    }
                }
            }
            let mut tasks: Vec<(usize, usize)> = Vec::new();
            for (ci, (_, cache)) in caches.iter().enumerate() {
                for input_idx in 0..cache.tx().inputs.len() {
                    tasks.push((ci, input_idx));
                }
            }
            let first_bad_task = AtomicUsize::new(usize::MAX);
            match crypto.verify_batch(tasks.len(), &|task_idx| {
                let (ci, input_idx) = tasks[task_idx];
                let res = spend::verify_input(&caches[ci].1, input_idx);
                if res.is_err() {
                    first_bad_task.fetch_min(task_idx, Ordering::AcqRel);
                }
                res
            }) {
                Ok(()) => cache_fail,
                Err(err) => {
                    let bad_task = first_bad_task.load(Ordering::Acquire);
                    let bad_block = tasks
                        .get(bad_task)
                        .and_then(|&(ci, _)| caches.get(ci))
                        .map_or(0, |&(b, _)| b);
                    Some((bad_block, map_context_error(err)))
                }
            }
        };

        let mut transitions = Vec::with_capacity(scanned.len());
        let mut failed: Option<(usize, PrecheckError)> = None;

        for (block_idx, sb) in scanned.iter().enumerate() {
            if let Some((sb_idx, err)) = script_fail
                && sb_idx == block_idx
            {
                failed = Some((block_idx, err));
                break;
            }
            if let Some(err) = sb.deferred_err {
                failed = Some((block_idx, err));
                break;
            }
            if !money::coinbase_within_reward(sb.coinbase_out, sb.net_id, sb.height, sb.total_fees)
            {
                failed = Some((block_idx, PrecheckError::Invalid("bad-cb-amount")));
                break;
            }
            transitions.push(Transition {
                hash: sb.hash,
                work: sb.work,
                changes: all_changes[sb.change_start..sb.change_end].to_vec(),
                fees: sb.total_fees,
                overwrite: sb.overwrite,
            });
        }

        if failed.is_none() {
            failed = early_fail;
        }

        BatchValidation {
            transitions,
            failed,
        }
    }
}

/// Validates a contiguous batch of prechecked blocks against `view` using one shared
/// cross-block parallel script verification pass while preserving exact sequential
/// consensus semantics, per-block BIP30 parent views, intra-batch MTP lookups,
/// per-block undo journals, and earliest-error precedence.
pub fn validate_batch_checked<C: ScriptCrypto + Sync, V: UtxoView>(
    crypto: &C,
    blocks: &[BatchBlock<'_>],
    view: &V,
) -> BatchValidation {
    prepare_batch_checked(crypto, blocks, view).verify_scripts(crypto)
}

/// Open-addressed `#![no_std]` hash map keyed by `OutPoint` (SHA-256d txid + vout).
/// Eliminates `BTreeMap` O(log N) pointer chasing across 16k+ UTXO mutations/block.
struct OutPointMap {
    slots: Vec<Option<(OutPoint, Option<Coin>)>>,
    len: usize,
}

impl OutPointMap {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            len: 0,
        }
    }

    #[inline]
    fn hash_key(k: &OutPoint) -> usize {
        let head = u64::from_le_bytes([
            k.txid[0], k.txid[1], k.txid[2], k.txid[3], k.txid[4], k.txid[5], k.txid[6], k.txid[7],
        ]);
        let mixed = head
            .wrapping_add(u64::from(k.vout).wrapping_mul(0x9e37_79b9_7f4a_7c15))
            .wrapping_mul(0xbf58_476d_1ce4_e5b9);
        (mixed ^ (mixed >> 32)) as usize
    }

    fn grow(&mut self) {
        let new_cap = if self.slots.is_empty() {
            64
        } else {
            self.slots.len() * 2
        };
        let mask = new_cap - 1;
        let mut next: Vec<Option<(OutPoint, Option<Coin>)>> = vec![None; new_cap];
        for entry in self.slots.drain(..).flatten() {
            let mut idx = Self::hash_key(&entry.0) & mask;
            while next[idx].is_some() {
                idx = (idx + 1) & mask;
            }
            next[idx] = Some(entry);
        }
        self.slots = next;
    }

    #[inline]
    fn get(&self, key: &OutPoint) -> Option<&Option<Coin>> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut idx = Self::hash_key(key) & mask;
        loop {
            match &self.slots[idx] {
                Some((k, v)) if k == key => return Some(v),
                Some(_) => idx = (idx + 1) & mask,
                None => return None,
            }
        }
    }

    fn insert(&mut self, key: OutPoint, val: Option<Coin>) -> Option<Option<Coin>> {
        if self.slots.is_empty() || (self.len + 1) * 10 >= self.slots.len() * 6 {
            self.grow();
        }
        let mask = self.slots.len() - 1;
        let mut idx = Self::hash_key(&key) & mask;
        loop {
            match &mut self.slots[idx] {
                Some((k, existing)) if *k == key => {
                    return Some(core::mem::replace(existing, val));
                }
                Some(_) => idx = (idx + 1) & mask,
                slot @ None => {
                    *slot = Some((key, val));
                    self.len += 1;
                    return None;
                }
            }
        }
    }
}

// The map serves reads, the journal preserves transaction order for undo.
struct Overlay<'a, V: UtxoView> {
    parent: &'a V,
    entries: OutPointMap,
    changes: Vec<Change>,
    overwrite: bool,
}

impl<'a, V: UtxoView> Overlay<'a, V> {
    fn new(parent: &'a V) -> Self {
        Self {
            parent,
            entries: OutPointMap::new(),
            changes: Vec::new(),
            overwrite: false,
        }
    }

    fn get(&self, key: &OutPoint) -> Result<Option<Coin>, PrecheckError> {
        match self.entries.get(key) {
            Some(current) => Ok(current.clone()),
            None => self.parent.coin(key).map_err(map_view_error),
        }
    }

    fn spend(&mut self, key: OutPoint, coin: Coin) -> Result<(), PrecheckError> {
        if matches!(self.entries.insert(key, None), Some(None)) {
            return Err(PrecheckError::Invalid("bad-txns-inputs-missingorspent"));
        }
        self.changes.push(Change {
            key,
            before: Some(coin),
            after: None,
        });
        Ok(())
    }

    fn add(
        &mut self,
        key: OutPoint,
        coin: Coin,
        coinbase: Option<(Network, &Hash)>,
    ) -> Result<(), PrecheckError> {
        if let Some(old) = self.get(&key)? {
            let authorized = coinbase.is_some_and(|(network, hash)| {
                network == Network::Mainnet
                    && bip30::mainnet_repeat_block(coin.height, hash).is_some()
            });
            check_overwrite(coin.coinbase, authorized)?;
            self.spend(key, old)?;
            self.overwrite = true;
        }
        self.entries.insert(key, Some(coin.clone()));
        self.changes.push(Change {
            key,
            before: None,
            after: Some(coin),
        });
        Ok(())
    }

    fn into_changes(self) -> (Vec<Change>, bool) {
        (self.changes, self.overwrite)
    }
}

/// Determine overwrite protection from the candidate hash and its own BIP34 ancestor.
pub fn bip30_enforce(
    network: Network,
    height: u32,
    block_hash: &Hash,
    bip34_ancestor: Option<&Hash>,
) -> Result<bool, PrecheckError> {
    if !bip30::is_valid_non_genesis_height(height) {
        return Err(PrecheckError::Resource("height-overflow"));
    }
    match network {
        Network::Regtest => match (height > 1, bip34_ancestor) {
            (true, None) => Err(PrecheckError::Unsupported("missing-bip34-ancestor")),
            (false, Some(_)) => Err(PrecheckError::Unsupported("unexpected-bip34-ancestor")),
            (_, ancestor) => Ok(height >= bip30::BIP34_IMPLIES_BIP30_LIMIT
                || (bip30::mainnet_repeat_block(height, block_hash).is_none()
                    && ancestor != Some(&[0; 32]))),
        },
        Network::Mainnet => {
            match bip30::classify_mainnet_connect(height, block_hash, bip34_ancestor) {
                Bip30ConnectClass::InvalidHeight => Err(PrecheckError::Resource("height-overflow")),
                Bip30ConnectClass::UnexpectedBip34Ancestor => {
                    Err(PrecheckError::Unsupported("unexpected-bip34-ancestor"))
                }
                Bip30ConnectClass::MissingRequiredBip34Ancestor => {
                    Err(PrecheckError::Unsupported("missing-bip34-ancestor"))
                }
                class => class
                    .enforces_bip30()
                    .ok_or(PrecheckError::Unsupported("bip30-context")),
            }
        }
    }
}

/// For an occupied spendable output. Only an exact mainnet repeat authorizes replacement.
pub fn check_overwrite(coinbase: bool, authorized: bool) -> Result<(), PrecheckError> {
    if coinbase && authorized {
        Ok(())
    } else {
        Err(PrecheckError::Unsupported("unexpected-utxo-overwrite"))
    }
}

pub fn is_unspendable(script: &[u8]) -> bool {
    script.first() == Some(&OP_RETURN) || script.len() > MAX_SCRIPT_SIZE
}

fn tx_value_out(tx: &Tx<'_>) -> Result<u64, PrecheckError> {
    let mut total = 0u64;
    for out in &tx.outputs {
        total = money::add_output(total, out.value)
            .ok_or(PrecheckError::Invalid("bad-txns-txouttotal-toolarge"))?;
    }
    Ok(total)
}

fn add_legacy_tx_sigops(sigops: &mut SigOpCost, tx: &Tx<'_>) -> Result<(), PrecheckError> {
    for inp in &tx.inputs {
        sigops
            .add_legacy_script(inp.script)
            .map_err(map_sigop_error)?;
    }
    for out in &tx.outputs {
        sigops
            .add_legacy_script(out.script)
            .map_err(map_sigop_error)?;
    }
    Ok(())
}

fn add_tx_outputs<V: UtxoView>(
    overlay: &mut Overlay<'_, V>,
    tx: &Tx<'_>,
    height: u32,
    coinbase: Option<(Network, &Hash)>,
) -> Result<(), PrecheckError> {
    for (idx, out) in tx.outputs.iter().enumerate() {
        if is_unspendable(out.script) {
            continue;
        }
        let sats = money::checked_output_value(out.value)
            .ok_or(PrecheckError::Invalid("bad-txns-vout-toolarge"))?;
        let vout = u32::try_from(idx).map_err(|_| PrecheckError::Resource("vout-overflow"))?;
        let coin = Coin {
            sats,
            height,
            coinbase: coinbase.is_some(),
            script: out.script.to_vec(),
        };
        overlay.add(
            OutPoint {
                txid: tx.txid,
                vout,
            },
            coin,
            coinbase,
        )?;
    }
    Ok(())
}

fn map_context_error(err: Error) -> PrecheckError {
    match err {
        Error::Invalid(r) => PrecheckError::Invalid(r),
        Error::Deferred(r) => PrecheckError::Deferred(r),
        Error::Unsupported(r) => PrecheckError::Unsupported(r),
    }
}

fn map_view_error(err: Error) -> PrecheckError {
    match err {
        Error::Invalid(r) => PrecheckError::Unsupported(r),
        Error::Deferred(r) => PrecheckError::Deferred(r),
        Error::Unsupported(r) => PrecheckError::Unsupported(r),
    }
}

fn map_sigop_error(err: SigOpError) -> PrecheckError {
    match err {
        SigOpError::BlockLimitExceeded => PrecheckError::Invalid("bad-blk-sigops"),
        SigOpError::Overflow => PrecheckError::Resource("sigops-overflow"),
    }
}

fn map_spend_error(err: SpendStepError) -> PrecheckError {
    match err {
        SpendStepError::InvalidSpendHeight => PrecheckError::Resource("height-overflow"),
        SpendStepError::InvalidCoinHeight => PrecheckError::Unsupported("invalid-coin-height"),
        SpendStepError::PrematureCoinbaseSpend => {
            PrecheckError::Invalid("bad-txns-premature-spend-of-coinbase")
        }
        SpendStepError::InputValueOutOfRange => {
            PrecheckError::Invalid("bad-txns-inputvalues-outofrange")
        }
        SpendStepError::InputsBelowOutputs => PrecheckError::Invalid("bad-txns-in-belowout"),
        SpendStepError::FeeOutOfRange => PrecheckError::Invalid("bad-txns-fee-outofrange"),
        SpendStepError::AccumulatedFeeOutOfRange => {
            PrecheckError::Invalid("bad-txns-accumulated-fee-outofrange")
        }
    }
}

fn map_lock_error(err: LockDomainError) -> PrecheckError {
    match err {
        LockDomainError::InvalidHeight => PrecheckError::Resource("bip68-height-limit"),
        LockDomainError::InvalidInputCount => PrecheckError::Resource("bip68-input-limit"),
        LockDomainError::InvalidCoinHeight => PrecheckError::Unsupported("invalid-coin-height"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Crypto, OP_TRUE};
    use alloc::collections::BTreeMap;
    use alloc::vec;
    extern crate std;
    use std::sync::Mutex;

    struct TestCrypto;

    fn mix(data: &[u8]) -> Hash {
        let mut s = [
            0x6a09_e667_f3bc_c908u64,
            0xbb67_ae85_84ca_a73b,
            0x3c6e_f372_fe94_f82b,
            0xa54f_f53a_5f1d_36f1,
        ];
        for (i, &b) in data.iter().enumerate() {
            let lane = i & 3;
            s[lane] = s[lane]
                .wrapping_add(u64::from(b).wrapping_add(1))
                .rotate_left(13);
            s[(lane + 1) & 3] ^= s[lane].wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
        for w in &mut s {
            *w ^= (data.len() as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            *w = (*w ^ (*w >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            *w = (*w ^ (*w >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            *w ^= *w >> 31;
        }
        let mut out = [0u8; 32];
        for (i, w) in s.iter().enumerate() {
            out[i * 8..(i + 1) * 8].copy_from_slice(&w.to_le_bytes());
        }
        out
    }

    impl Crypto for TestCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            mix(&mix(msg))
        }
    }

    impl ScriptCrypto for TestCrypto {
        fn sha256(&self, data: &[u8]) -> Hash {
            mix(data)
        }
        fn sha1(&self, data: &[u8]) -> [u8; 20] {
            mix(data)[..20].try_into().unwrap_or([0; 20])
        }
        fn ripemd160(&self, data: &[u8]) -> [u8; 20] {
            mix(data)[..20].try_into().unwrap_or([0; 20])
        }
        fn verify_ecdsa(&self, _: Hash, _: &[u8; 64], _: &[u8]) -> bool {
            false
        }
        fn verify_schnorr(&self, _: Hash, _: &[u8; 64], _: &Hash) -> bool {
            false
        }
        fn check_tweak(&self, _: &Hash, _: Hash, _: &Hash, _: bool) -> bool {
            false
        }
    }

    #[derive(Clone, Default)]
    struct MockView {
        coins: BTreeMap<OutPoint, Coin>,
        mtps: BTreeMap<u32, u32>,
    }

    impl UtxoView for MockView {
        fn coin(&self, key: &OutPoint) -> Result<Option<Coin>, Error> {
            Ok(self.coins.get(key).cloned())
        }
        fn mtp(&self, height: u32) -> Result<u32, Error> {
            self.mtps
                .get(&height)
                .copied()
                .ok_or(Error::Deferred("missing-mtp"))
        }
    }

    fn push_cs(buf: &mut Vec<u8>, n: usize) {
        if n < 0xfd {
            buf.push(n as u8);
        } else {
            buf.push(0xfd);
            buf.extend_from_slice(&(n as u16).to_le_bytes());
        }
    }

    fn encode_tx(ver: u32, ins: &[(OutPoint, &[u8], u32)], outs: &[(i64, &[u8])]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&ver.to_le_bytes());
        push_cs(&mut b, ins.len());
        for (p, sc, seq) in ins {
            b.extend_from_slice(&p.txid);
            b.extend_from_slice(&p.vout.to_le_bytes());
            push_cs(&mut b, sc.len());
            b.extend_from_slice(sc);
            b.extend_from_slice(&seq.to_le_bytes());
        }
        push_cs(&mut b, outs.len());
        for (val, sc) in outs {
            b.extend_from_slice(&val.to_le_bytes());
            push_cs(&mut b, sc.len());
            b.extend_from_slice(sc);
        }
        b.extend_from_slice(&0u32.to_le_bytes());
        b
    }

    fn coinbase_tx(height: u8, outs: &[(i64, &[u8])]) -> Vec<u8> {
        let null = OutPoint {
            txid: [0; 32],
            vout: u32::MAX,
        };
        encode_tx(2, &[(null, &[0x01, height], u32::MAX)], outs)
    }

    fn build_block(ctx: &Context, txs: &[Vec<u8>]) -> Vec<u8> {
        let mut level: Vec<Hash> = txs.iter().map(|t| TestCrypto.sha256d(t)).collect();
        while level.len() > 1 {
            let mut next = Vec::new();
            for pair in level.chunks(2) {
                let mut cat = [0u8; 64];
                cat[..32].copy_from_slice(&pair[0]);
                cat[32..].copy_from_slice(pair.get(1).unwrap_or(&pair[0]));
                next.push(TestCrypto.sha256d(&cat));
            }
            level = next;
        }
        let mut hdr = [0u8; 80];
        hdr[0..4].copy_from_slice(&4i32.to_le_bytes());
        hdr[4..36].copy_from_slice(&ctx.parent_hash);
        hdr[36..68].copy_from_slice(&level[0]);
        hdr[68..72].copy_from_slice(&(ctx.parent_mtp + 1).to_le_bytes());
        hdr[72..76].copy_from_slice(&0x207f_ffffu32.to_le_bytes());
        for nonce in 0u32..4096 {
            hdr[76..80].copy_from_slice(&nonce.to_le_bytes());
            if TestCrypto.sha256d(&hdr)[31] < 0x7f {
                break;
            }
        }
        let mut raw = Vec::from(hdr);
        push_cs(&mut raw, txs.len());
        for t in txs {
            raw.extend_from_slice(t);
        }
        raw
    }

    fn regtest_ctx(parent_height: u32) -> Context {
        Context {
            network: Network::Regtest,
            parent_hash: [0x11; 32],
            parent_height,
            parent_bits: 0x207f_ffff,
            parent_time: 1_000,
            parent_mtp: 1_000,
            epoch_first_time: None,
            bip34_ancestor: (parent_height >= 1).then_some([1; 32]),
            now: 1_100,
        }
    }

    #[test]
    fn checked_validation_matches_raw_validation() {
        let ctx = regtest_ctx(19);
        let view = MockView::default();
        let raw = build_block(&ctx, &[coinbase_tx(20, &[(5_000_000_000, &[OP_TRUE])])]);
        let block = Block::check(&TestCrypto, &raw, ctx.network).unwrap();

        let expected = validate(&TestCrypto, &raw, &ctx, &view).unwrap();
        assert_eq!(
            validate_checked(&TestCrypto, &block, &ctx, &view),
            Ok(expected)
        );

        let wrong_parent = Context {
            parent_hash: [0x22; 32],
            ..ctx
        };
        let expected = Err(PrecheckError::Invalid("bad-prevblk"));
        assert_eq!(validate(&TestCrypto, &raw, &wrong_parent, &view), expected);
        assert_eq!(
            validate_checked(&TestCrypto, &block, &wrong_parent, &view),
            expected
        );
    }

    #[test]
    fn valid_same_block_spend_fees_and_unspendable_omission() {
        let ctx = regtest_ctx(19);
        let mut view = MockView::default();
        let k_a = OutPoint {
            txid: [0xaa; 32],
            vout: 0,
        };
        let c_a = Coin {
            sats: 1_000,
            height: 10,
            coinbase: false,
            script: vec![OP_TRUE],
        };
        view.coins.insert(k_a, c_a.clone());

        let cb = coinbase_tx(20, &[(5_000_000_300, &[OP_TRUE]), (0, &[OP_RETURN, 0x01])]);
        let tx1 = encode_tx(
            2,
            &[(k_a, &[], u32::MAX)],
            &[(800, &[OP_TRUE]), (0, &[OP_RETURN])],
        );
        let k_b = OutPoint {
            txid: TestCrypto.sha256d(&tx1),
            vout: 0,
        };
        let tx2 = encode_tx(2, &[(k_b, &[], u32::MAX)], &[(700, &[OP_TRUE])]);
        let k_c = OutPoint {
            txid: TestCrypto.sha256d(&tx2),
            vout: 0,
        };
        let k_cb = OutPoint {
            txid: TestCrypto.sha256d(&cb),
            vout: 0,
        };
        let raw = build_block(&ctx, &[cb, tx1, tx2]);

        let tr = validate(&TestCrypto, &raw, &ctx, &view).expect("valid block");
        assert_eq!(tr.fees, 300);
        assert!(!tr.overwrite);
        let events: Vec<_> = tr
            .changes
            .iter()
            .map(|c| (c.key, c.before.is_some(), c.after.is_some()))
            .collect();
        assert_eq!(
            events,
            [
                (k_cb, false, true),
                (k_a, true, false),
                (k_b, false, true),
                (k_b, true, false),
                (k_c, false, true)
            ]
        );
        assert_eq!(tr.changes[2].after, tr.changes[3].before);
        assert_eq!(tr.changes[1].before.as_ref(), Some(&c_a));
        assert_eq!(view.coins.get(&k_a), Some(&c_a));
    }

    #[test]
    fn bip30_checks_all_vouts_including_unspendable() {
        let ctx = regtest_ctx(19);
        let cb = coinbase_tx(20, &[(5_000_000_000, &[OP_TRUE]), (0, &[OP_RETURN])]);
        let mut view = MockView::default();
        let collide = OutPoint {
            txid: TestCrypto.sha256d(&cb),
            vout: 1,
        };
        view.coins.insert(
            collide,
            Coin {
                sats: 1,
                height: 5,
                coinbase: false,
                script: vec![OP_TRUE],
            },
        );
        let raw = build_block(&ctx, &[cb]);
        assert_eq!(
            validate(&TestCrypto, &raw, &ctx, &view),
            Err(PrecheckError::Invalid("bad-txns-BIP30"))
        );
    }

    #[test]
    fn coinbase_maturity_and_overclaim_and_script_failure() {
        let k = OutPoint {
            txid: [0x22; 32],
            vout: 0,
        };
        let mut view = MockView::default();
        view.coins.insert(
            k,
            Coin {
                sats: 1_000,
                height: 20,
                coinbase: true,
                script: vec![OP_TRUE],
            },
        );
        let tx = encode_tx(2, &[(k, &[], u32::MAX)], &[(1_000, &[OP_TRUE])]);

        let ctx_imm = regtest_ctx(118);
        let raw_imm = build_block(
            &ctx_imm,
            &[coinbase_tx(119, &[(5_000_000_000, &[OP_TRUE])]), tx.clone()],
        );
        assert_eq!(
            validate(&TestCrypto, &raw_imm, &ctx_imm, &view),
            Err(PrecheckError::Invalid(
                "bad-txns-premature-spend-of-coinbase"
            )),
        );

        let ctx_mat = regtest_ctx(119);
        let raw_mat = build_block(
            &ctx_mat,
            &[coinbase_tx(120, &[(5_000_000_000, &[OP_TRUE])]), tx.clone()],
        );
        assert!(validate(&TestCrypto, &raw_mat, &ctx_mat, &view).is_ok());

        let raw_over = build_block(
            &ctx_mat,
            &[coinbase_tx(120, &[(5_000_000_001, &[OP_TRUE])]), tx.clone()],
        );
        assert_eq!(
            validate(&TestCrypto, &raw_over, &ctx_mat, &view),
            Err(PrecheckError::Invalid("bad-cb-amount"))
        );

        view.coins.get_mut(&k).expect("coin").script = vec![0x00];
        assert!(matches!(
            validate(&TestCrypto, &raw_mat, &ctx_mat, &view),
            Err(PrecheckError::Invalid(_))
        ));
    }

    #[test]
    fn ambient_height_and_bad_coin_data_keep_distinct_errors() {
        let mut view = MockView::default();
        for parent in [bip30::MAX_BLOCK_HEIGHT, u32::MAX] {
            assert_eq!(
                validate(&TestCrypto, &[], &regtest_ctx(parent), &view),
                Err(PrecheckError::Resource("height-overflow"))
            );
        }

        let ctx = regtest_ctx(19);
        let k = OutPoint {
            txid: [0x42; 32],
            vout: 0,
        };
        let cb = coinbase_tx(20, &[(5_000_000_000, &[OP_TRUE])]);
        let tx = encode_tx(2, &[(k, &[], u32::MAX)], &[(1, &[OP_TRUE])]);
        let raw = build_block(&ctx, &[cb, tx]);
        for (height, sats, err) in [
            (
                21,
                u64::MAX,
                PrecheckError::Unsupported("invalid-coin-height"),
            ),
            (
                20,
                u64::MAX,
                PrecheckError::Invalid("bad-txns-inputvalues-outofrange"),
            ),
            (20, 0, PrecheckError::Invalid("bad-txns-in-belowout")),
        ] {
            view.coins.insert(
                k,
                Coin {
                    sats,
                    height,
                    coinbase: false,
                    script: vec![OP_TRUE],
                },
            );
            assert_eq!(validate(&TestCrypto, &raw, &ctx, &view), Err(err));
        }
    }

    #[test]
    fn bip68_ancestor_mtp_and_unavailable_distinction() {
        let ctx = regtest_ctx(19);
        let k = OutPoint {
            txid: [0x33; 32],
            vout: 0,
        };
        let mut view = MockView::default();
        view.coins.insert(
            k,
            Coin {
                sats: 500,
                height: 10,
                coinbase: false,
                script: vec![OP_TRUE],
            },
        );
        let seq = locks::SEQUENCE_LOCKTIME_TYPE_FLAG | 1;
        let tx = encode_tx(2, &[(k, &[], seq)], &[(500, &[OP_TRUE])]);
        let raw = build_block(&ctx, &[coinbase_tx(20, &[(5_000_000_000, &[OP_TRUE])]), tx]);

        assert_eq!(
            validate(&TestCrypto, &raw, &ctx, &view),
            Err(PrecheckError::Deferred("missing-mtp"))
        );
        view.mtps.insert(9, 500);
        assert_eq!(
            validate(&TestCrypto, &raw, &ctx, &view),
            Err(PrecheckError::Invalid("bad-txns-nonfinal"))
        );
        view.mtps.insert(9, 488);
        assert!(validate(&TestCrypto, &raw, &ctx, &view).is_ok());
    }

    #[test]
    fn p2sh_sigops_limit_rejects_before_script() {
        let ctx = regtest_ctx(19);
        let redeem = [0xaeu8; 520];
        let h160 = TestCrypto.ripemd160(&TestCrypto.sha256(&redeem));
        let mut spk = vec![0xa9, 0x14];
        spk.extend_from_slice(&h160);
        spk.push(0x87);
        let mut ssig = vec![0x4d, 0x08, 0x02];
        ssig.extend_from_slice(&redeem);

        let k1 = OutPoint {
            txid: [0x44; 32],
            vout: 0,
        };
        let k2 = OutPoint {
            txid: [0x44; 32],
            vout: 1,
        };
        let mut view = MockView::default();
        view.coins.insert(
            k1,
            Coin {
                sats: 100,
                height: 5,
                coinbase: false,
                script: spk.clone(),
            },
        );
        view.coins.insert(
            k2,
            Coin {
                sats: 100,
                height: 5,
                coinbase: false,
                script: spk,
            },
        );
        let tx = encode_tx(
            2,
            &[(k1, &ssig, u32::MAX), (k2, &ssig, u32::MAX)],
            &[(100, &[OP_TRUE])],
        );
        let raw = build_block(&ctx, &[coinbase_tx(20, &[(5_000_000_000, &[OP_TRUE])]), tx]);
        assert_eq!(
            validate(&TestCrypto, &raw, &ctx, &view),
            Err(PrecheckError::Invalid("bad-blk-sigops"))
        );
    }

    #[test]
    fn regtest_requires_candidate_ancestor() {
        assert_eq!(bip30_enforce(Network::Regtest, 1, &[1; 32], None), Ok(true));
        assert_eq!(
            bip30_enforce(Network::Regtest, 1, &[1; 32], Some(&[1; 32])),
            Err(PrecheckError::Unsupported("unexpected-bip34-ancestor"))
        );
        assert_eq!(
            bip30_enforce(Network::Regtest, 2, &[1; 32], None),
            Err(PrecheckError::Unsupported("missing-bip34-ancestor"))
        );
        assert_eq!(
            bip30_enforce(Network::Regtest, 2, &[1; 32], Some(&[1; 32])),
            Ok(true)
        );
        assert_eq!(
            bip30_enforce(Network::Regtest, 2, &[1; 32], Some(&[0; 32])),
            Ok(false)
        );
    }

    #[test]
    fn skipped_parent_scan_does_not_authorize_replacement() {
        let mut ctx = regtest_ctx(19);
        let cb = coinbase_tx(20, &[(5_000_000_000, &[OP_TRUE])]);
        let key = OutPoint {
            txid: TestCrypto.sha256d(&cb),
            vout: 0,
        };
        let mut view = MockView::default();
        view.coins.insert(
            key,
            Coin {
                sats: 1,
                height: 5,
                coinbase: true,
                script: vec![OP_TRUE],
            },
        );
        let raw = build_block(&ctx, &[cb]);
        assert_eq!(
            validate(&TestCrypto, &raw, &ctx, &view),
            Err(PrecheckError::Invalid("bad-txns-BIP30"))
        );

        // A synthetic null ancestor exercises the skip without authorizing a repeat.
        ctx.bip34_ancestor = Some([0; 32]);
        assert_eq!(
            validate(&TestCrypto, &raw, &ctx, &view),
            Err(PrecheckError::Unsupported("unexpected-utxo-overwrite"))
        );
    }

    #[test]
    fn overlay_overwrite_and_readd_and_mainnet_bip30_context() {
        let k = OutPoint {
            txid: [0x55; 32],
            vout: 0,
        };
        let old = Coin {
            sats: 50,
            height: 91_812,
            coinbase: true,
            script: vec![OP_TRUE],
        };
        let new = Coin {
            sats: 50,
            height: 91_842,
            coinbase: true,
            script: vec![OP_TRUE],
        };
        let mut view = MockView::default();
        view.coins.insert(k, old.clone());

        let mut ov = Overlay::new(&view);
        let hash = bip30::MAINNET_REPEAT_91842_HASH;
        let mut wrong = hash;
        wrong[0] ^= 1;
        for context in [
            None,
            Some((Network::Regtest, &hash)),
            Some((Network::Mainnet, &wrong)),
        ] {
            assert_eq!(
                ov.add(k, new.clone(), context),
                Err(PrecheckError::Unsupported("unexpected-utxo-overwrite"))
            );
        }
        ov.add(k, new.clone(), Some((Network::Mainnet, &hash)))
            .expect("coinbase overwrite");
        let (changes, overwrite) = ov.into_changes();
        assert!(overwrite);
        assert_eq!(
            changes,
            vec![
                Change {
                    key: k,
                    before: Some(old.clone()),
                    after: None
                },
                Change {
                    key: k,
                    before: None,
                    after: Some(new.clone())
                }
            ]
        );

        let mut ov2 = Overlay::new(&view);
        ov2.spend(k, old.clone()).expect("spend parent");
        ov2.add(k, new.clone(), None).expect("re-add spent");
        ov2.spend(k, new.clone()).expect("re-spend");
        let (changes2, overwrite2) = ov2.into_changes();
        assert!(!overwrite2);
        assert_eq!(
            changes2,
            vec![
                Change {
                    key: k,
                    before: Some(old),
                    after: None
                },
                Change {
                    key: k,
                    before: None,
                    after: Some(new.clone())
                },
                Change {
                    key: k,
                    before: Some(new),
                    after: None
                }
            ]
        );

        assert_eq!(
            bip30_enforce(Network::Mainnet, 227_932, &[0; 32], None),
            Err(PrecheckError::Unsupported("missing-bip34-ancestor")),
        );
        assert_eq!(
            bip30_enforce(
                Network::Mainnet,
                bip30::MAINNET_REPEAT_91842_HEIGHT,
                &bip30::MAINNET_REPEAT_91842_HASH,
                None
            ),
            Ok(false),
        );
        assert_eq!(
            bip30_enforce(
                Network::Mainnet,
                bip30::BIP34_IMPLIES_BIP30_LIMIT,
                &[0; 32],
                Some(&bip30::MAINNET_BIP34_HASH)
            ),
            Ok(true),
        );
    }

    /// Records each `verify_batch` count, then runs jobs sequentially in order.
    struct RecordingCrypto {
        counts: Mutex<Vec<usize>>,
    }

    impl RecordingCrypto {
        fn new() -> Self {
            Self {
                counts: Mutex::new(Vec::new()),
            }
        }
    }

    impl Crypto for RecordingCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            mix(&mix(msg))
        }
    }

    impl ScriptCrypto for RecordingCrypto {
        fn sha256(&self, data: &[u8]) -> Hash {
            mix(data)
        }
        fn sha1(&self, data: &[u8]) -> [u8; 20] {
            mix(data)[..20].try_into().unwrap_or([0; 20])
        }
        fn ripemd160(&self, data: &[u8]) -> [u8; 20] {
            mix(data)[..20].try_into().unwrap_or([0; 20])
        }
        fn verify_ecdsa(&self, _: Hash, _: &[u8; 64], _: &[u8]) -> bool {
            false
        }
        fn verify_schnorr(&self, _: Hash, _: &[u8; 64], _: &Hash) -> bool {
            false
        }
        fn check_tweak(&self, _: &Hash, _: Hash, _: &Hash, _: bool) -> bool {
            false
        }
        fn verify_batch(
            &self,
            count: usize,
            check: &(dyn Fn(usize) -> Result<(), Error> + Sync),
        ) -> Result<(), Error> {
            self.counts.lock().unwrap().push(count);
            for i in 0..count {
                check(i)?;
            }
            Ok(())
        }
    }

    fn outpoint(tag: u8) -> OutPoint {
        OutPoint {
            txid: [tag; 32],
            vout: 0,
        }
    }

    fn view_with(coins: &[(u8, Vec<u8>)]) -> MockView {
        let mut view = MockView::default();
        for (tag, script) in coins {
            view.coins.insert(
                outpoint(*tag),
                Coin {
                    sats: 1_000,
                    height: 10,
                    coinbase: false,
                    script: script.clone(),
                },
            );
        }
        view
    }

    fn spend_tx(keys: &[OutPoint]) -> Vec<u8> {
        let ins: Vec<(OutPoint, &[u8], u32)> =
            keys.iter().map(|k| (*k, &[][..], u32::MAX)).collect();
        encode_tx(2, &ins, &[(1, &[OP_TRUE])])
    }

    #[test]
    fn flattened_batch_covers_all_inputs_and_returns_lowest_input_error() {
        let ctx = regtest_ctx(19);
        // Inputs 1 and 3 fail with distinct errors; ascending flatten order
        // must surface input 1's `EVAL_FALSE`, not input 3's stack error.
        let view = view_with(&[
            (0x01, vec![OP_TRUE]),
            (0x02, vec![0x00]),
            (0x03, vec![OP_TRUE]),
            (0x04, vec![0x7c]),
        ]);
        let keys: Vec<OutPoint> = [0x01, 0x02, 0x03, 0x04].map(outpoint).to_vec();
        let crypto = RecordingCrypto::new();
        let raw = build_block(
            &ctx,
            &[
                coinbase_tx(20, &[(5_000_000_000, &[OP_TRUE])]),
                spend_tx(&keys),
            ],
        );
        assert_eq!(
            validate(&crypto, &raw, &ctx, &view),
            Err(PrecheckError::Invalid("EVAL_FALSE"))
        );
        assert_eq!(*crypto.counts.lock().unwrap(), vec![4]);
    }

    #[test]
    fn flattened_batch_spans_multiple_transactions() {
        let ctx = regtest_ctx(19);
        let view = view_with(&[
            (0x01, vec![OP_TRUE]),
            (0x02, vec![OP_TRUE]),
            (0x03, vec![0x00]),
        ]);
        let crypto = RecordingCrypto::new();
        let raw = build_block(
            &ctx,
            &[
                coinbase_tx(20, &[(5_000_000_000, &[OP_TRUE])]),
                spend_tx(&[outpoint(0x01)]),
                spend_tx(&[outpoint(0x02), outpoint(0x03)]),
            ],
        );
        assert_eq!(
            validate(&crypto, &raw, &ctx, &view),
            Err(PrecheckError::Invalid("EVAL_FALSE"))
        );
        assert_eq!(*crypto.counts.lock().unwrap(), vec![3]);
    }

    #[test]
    fn earlier_script_error_beats_later_deferred_error() {
        let ctx = regtest_ctx(19);
        // First tx has a bad script; second tx spends a missing coin, so its
        // `deferred_err` must lose to the earlier script error.
        let view = view_with(&[(0x01, vec![0x00])]);
        let crypto = RecordingCrypto::new();
        let raw = build_block(
            &ctx,
            &[
                coinbase_tx(20, &[(5_000_000_000, &[OP_TRUE])]),
                spend_tx(&[outpoint(0x01)]),
                spend_tx(&[outpoint(0x99)]),
            ],
        );
        assert_eq!(
            validate(&crypto, &raw, &ctx, &view),
            Err(PrecheckError::Invalid("EVAL_FALSE"))
        );
        assert_eq!(*crypto.counts.lock().unwrap(), vec![1]);
    }

    #[test]
    fn batch_validation_matches_sequential_with_intra_batch_spends_and_prefix_cutoff() {
        let crypto = RecordingCrypto::new();
        let view = view_with(&[(0x01, vec![OP_TRUE]), (0x02, vec![0x00])]);
        let ctx1 = regtest_ctx(19);
        // Block 1 spends pre-existing 0x01 and creates a new spendable output.
        let tx1 = spend_tx(&[outpoint(0x01)]);
        let raw1 = build_block(
            &ctx1,
            &[coinbase_tx(20, &[(5_000_000_000, &[OP_TRUE])]), tx1],
        );
        let blk1 = Block::check(&crypto, &raw1, Network::Regtest).unwrap();
        let tx1_id = blk1.txs()[1].txid;

        // Block 2 spends Block 1's output (intra-batch spend!).
        let ctx2 = Context {
            parent_hash: blk1.hash(),
            parent_height: 20,
            parent_mtp: ctx1.parent_mtp + 1,
            ..ctx1
        };
        let raw2 = build_block(
            &ctx2,
            &[
                coinbase_tx(21, &[(5_000_000_000, &[OP_TRUE])]),
                spend_tx(&[OutPoint {
                    txid: tx1_id,
                    vout: 0,
                }]),
            ],
        );
        let blk2 = Block::check(&crypto, &raw2, Network::Regtest).unwrap();

        // Block 3 has a failing script on 0x02 followed by a missing-input deferred error;
        // batch must commit prefix [Block 1, Block 2] and report Block 3's EVAL_FALSE.
        let ctx3 = Context {
            parent_hash: blk2.hash(),
            parent_height: 21,
            parent_mtp: ctx2.parent_mtp + 1,
            ..ctx2
        };
        let raw3 = build_block(
            &ctx3,
            &[
                coinbase_tx(22, &[(5_000_000_000, &[OP_TRUE])]),
                spend_tx(&[outpoint(0x02)]),
                spend_tx(&[outpoint(0x99)]),
            ],
        );
        let blk3 = Block::check(&crypto, &raw3, Network::Regtest).unwrap();

        // Sequential reference for blocks 1 & 2.
        let seq1 = validate_checked(&crypto, &blk1, &ctx1, &view).unwrap();
        let mut view_after_1 = view.clone();
        for ch in &seq1.changes {
            match (&ch.before, &ch.after) {
                (Some(_), None) => {
                    view_after_1.coins.remove(&ch.key);
                }
                (None, Some(c)) => {
                    view_after_1.coins.insert(ch.key, c.clone());
                }
                _ => unreachable!(),
            }
        }
        let seq2 = validate_checked(&crypto, &blk2, &ctx2, &view_after_1).unwrap();

        let batch = validate_batch_checked(
            &crypto,
            &[
                BatchBlock {
                    block: &blk1,
                    ctx: ctx1,
                },
                BatchBlock {
                    block: &blk2,
                    ctx: ctx2,
                },
                BatchBlock {
                    block: &blk3,
                    ctx: ctx3,
                },
            ],
            &view,
        );
        assert_eq!(batch.transitions, vec![seq1, seq2]);
        assert_eq!(
            batch.failed,
            Some((2, PrecheckError::Invalid("EVAL_FALSE")))
        );
    }
}
