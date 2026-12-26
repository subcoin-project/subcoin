use std::collections::{BTreeMap, BTreeSet};
use subcoin_consensus::sigops::{
    SigOpCost, SigOpError, SigOpFlags, WITNESS_SCALE_FACTOR, p2sh_sigops, script_sigops,
    witness_sigops,
};
use subcoin_consensus::{
    Coin,
    wiretx::{Tx, read_tx},
    witness::{self, WitnessProgram},
};
use subcoin_node::crypto::ScriptVerifier;
fn wit_prog(s: &[u8]) -> Option<(u8, &[u8])> {
    WitnessProgram::decode(s).map(|p| (p.version().as_u8(), p.program()))
}
fn mask_flags(m: u8) -> Result<SigOpFlags, String> {
    match (m & 1 != 0, m & 2 != 0) {
        (false, false) => Ok(SigOpFlags::LegacyOnly),
        (true, false) => Ok(SigOpFlags::P2sh),
        (true, true) => Ok(SigOpFlags::P2shWitness),
        _ => Err(format!("bad mask {m:#x}")),
    }
}
fn hex(s: &str) -> Result<Vec<u8>, String> {
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return Err(format!("bad hex len {}", s.len()));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| e.to_string()))
        .collect()
}
fn tx_sigop_cost(tx: &Tx<'_>, coins: &[Coin], flags: SigOpFlags) -> Result<u64, SigOpError> {
    debug_assert_eq!(tx.inputs.len(), coins.len());
    let mut c = SigOpCost::new();
    for s in tx
        .inputs
        .iter()
        .map(|i| i.script)
        .chain(tx.outputs.iter().map(|o| o.script))
    {
        c.add_legacy_script(s)?;
    }
    for (i, coin) in tx.inputs.iter().zip(coins) {
        c.add_spent_input(
            &coin.script,
            i.script,
            i.witness.last().copied(),
            flags,
            witness::is_p2sh,
            wit_prog,
        )?;
    }
    Ok(c.cost())
}
fn tx_components(tx: &Tx<'_>, coins: &[Coin]) -> Result<(u64, u64, u64), SigOpError> {
    debug_assert_eq!(tx.inputs.len(), coins.len());
    let (mut leg, mut p2sh, mut wit) = (0u64, 0u64, 0u64);
    for s in tx
        .inputs
        .iter()
        .map(|i| i.script)
        .chain(tx.outputs.iter().map(|o| o.script))
    {
        leg = leg
            .checked_add(script_sigops(s, false)?)
            .ok_or(SigOpError::Overflow)?;
    }
    for (i, coin) in tx.inputs.iter().zip(coins) {
        p2sh = p2sh
            .checked_add(p2sh_sigops(&coin.script, i.script, witness::is_p2sh)?)
            .ok_or(SigOpError::Overflow)?;
        wit = wit
            .checked_add(witness_sigops(
                &coin.script,
                i.script,
                i.witness.last().copied(),
                witness::is_p2sh,
                wit_prog,
            )?)
            .ok_or(SigOpError::Overflow)?;
    }
    Ok((leg, p2sh, wit))
}
fn check_sigops_dataset(
    crypto: &ScriptVerifier,
    spends_tsv: &str,
    sigops_tsv: &str,
) -> Result<usize, String> {
    let (mut sp_lines, mut so_lines) = (spends_tsv.lines(), sigops_tsv.lines());
    if sp_lines.next() != Some("id\tcredit_hex\tspend_hex")
        || so_lines.next() != Some("id\tlegacy\tp2sh\twitness\tcost_00\tcost_7f")
    {
        return Err("bad tsv header".into());
    }
    let mut spends = BTreeMap::new();
    for line in sp_lines {
        let cols: Vec<_> = line.split('\t').collect();
        let [id, c, s] = cols.as_slice() else {
            return Err(format!("bad spends row: {line}"));
        };
        if spends.insert(*id, (*c, *s)).is_some() {
            return Err(format!("duplicate spend id {id}"));
        }
    }
    let (mut seen, mut missing, mut bad, mut checked, f00, f7f) = (
        BTreeSet::new(),
        Vec::new(),
        Vec::new(),
        0usize,
        mask_flags(0x00)?,
        mask_flags(0x7f)?,
    );
    for line in so_lines {
        let cols: Vec<_> = line.split('\t').collect();
        let [id, l, p, w, c0, c7] = cols.as_slice() else {
            return Err(format!("bad sigops row: {line}"));
        };
        if !seen.insert(*id) {
            return Err(format!("duplicate sigops id {id}"));
        }
        let u = |s: &str| s.parse::<u64>().map_err(|_| format!("{id}: bad int {s}"));
        let want = (u(l)?, u(p)?, u(w)?, u(c0)?, u(c7)?);
        let Some((c_hex, s_hex)) = spends.remove(*id) else {
            missing.push(*id);
            continue;
        };
        let (credit, spend) = (hex(c_hex)?, hex(s_hex)?);
        let ((fund, fn_), (tx, sn)) = (
            read_tx(crypto, &credit).map_err(|e| format!("{id} credit: {e:?}"))?,
            read_tx(crypto, &spend).map_err(|e| format!("{id} spend: {e:?}"))?,
        );
        if fn_ != credit.len()
            || sn != spend.len()
            || tx.inputs.len() != 1
            || tx.inputs[0].prev.txid != fund.txid
        {
            return Err(format!("{id}: bad pairing"));
        }
        let out = usize::try_from(tx.inputs[0].prev.vout)
            .ok()
            .and_then(|v| fund.outputs.get(v))
            .ok_or_else(|| format!("{id}: bad vout"))?;
        let coins = [Coin {
            sats: u64::try_from(out.value).map_err(|_| format!("{id}: neg value"))?,
            height: 0,
            coinbase: true,
            script: out.script.to_vec(),
        }];
        let (leg, p2sh, wit) = tx_components(&tx, &coins).map_err(|e| format!("{id}: {e:?}"))?;
        let (c00, c7f) = (
            tx_sigop_cost(&tx, &coins, f00).map_err(|e| format!("{id} 00: {e:?}"))?,
            tx_sigop_cost(&tx, &coins, f7f).map_err(|e| format!("{id} 7f: {e:?}"))?,
        );
        let (exp00, exp7f) = (
            leg.checked_mul(WITNESS_SCALE_FACTOR).ok_or("overflow")?,
            leg.checked_add(p2sh)
                .and_then(|x| x.checked_mul(WITNESS_SCALE_FACTOR))
                .and_then(|x| x.checked_add(wit))
                .ok_or("overflow")?,
        );
        if c00 != exp00 || c7f != exp7f || (leg, p2sh, wit, c00, c7f) != want {
            bad.push((*id, want, (leg, p2sh, wit, c00, c7f)));
        }
        checked = checked.checked_add(1).ok_or("count overflow")?;
    }
    if !bad.is_empty() {
        return Err(format!(
            "{} mismatches: {:?}",
            bad.len(),
            &bad[..bad.len().min(5)]
        ));
    }
    if !missing.is_empty() {
        return Err(format!(
            "skipped {} sigops IDs missing from spends.tsv: {:?}",
            missing.len(),
            &missing[..missing.len().min(8)]
        ));
    }
    if !spends.is_empty() {
        return Err(format!(
            "unmatched {} spend IDs: {:?}",
            spends.len(),
            spends.keys().take(8).collect::<Vec<_>>()
        ));
    }
    Ok(checked)
}
#[test]
fn sigops_conformance_matrix() {
    let (spends, sigops) = (
        include_str!("../../../conformance/dispatch/spends.tsv"),
        include_str!("../../../conformance/dispatch/sigops.tsv"),
    );
    let mut joined = spends.to_owned();
    for extra in [
        include_str!("../../../conformance/dispatch/witness.tsv"),
        include_str!("../../../conformance/dispatch/static.tsv"),
    ] {
        joined.push_str(extra.strip_prefix("id\tcredit_hex\tspend_hex\n").unwrap());
    }
    let n = check_sigops_dataset(&ScriptVerifier::new(), &joined, sigops)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(n, 1279);
}
