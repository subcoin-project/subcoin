use std::collections::BTreeMap;

use subcoin_consensus::ancestry::{Context, contextual_header};
use subcoin_consensus::bip30::{
    self, Bip30ConnectClass, Bip30DisconnectClass, Bip30RepeatBlock, MAINNET_BIP34_HASH,
    MAINNET_BIP34_HEIGHT, classify_mainnet_connect, classify_mainnet_disconnect,
};
use subcoin_consensus::difficulty::next_bits;
use subcoin_consensus::flags::{Network, ScriptFlags, script_flags};
use subcoin_consensus::locks::{LockDeployment, select_locktime_cutoff};
use subcoin_consensus::target::{POW_LIMIT_MAINNET, check_pow};
use subcoin_consensus::{Crypto as _, Error};
use subcoin_node::crypto::ScriptVerifier;

const ACTIVATION_TSV: &str = include_str!("../../../conformance/dispatch/activation.tsv");
const BOUNDARIES_TSV: &str =
    include_str!("../../../conformance/dispatch/activation-boundaries.tsv");
const EXPECTED_HEADERS: usize = 6_248;
const EXPECTED_BOUNDARIES: usize = 51;
const MAX_TSV_ROWS: usize = 8_192;
const RETARGET_INTERVAL: u32 = 2_016;
const TAPROOT_THRESHOLD: usize = 1_815;
const ACTIVATION_HEADER: &str = "height\theader_hex\thash\tparent\tversion_i32\ttime\tbits\tpow_ok\tparent_link\texpected_bits\tparent_mtp\ttaproot_signal";
const BOUNDARIES_HEADER: &str = "event\toffset\theight\thash\tversion_i32\ttime\tparent_mtp\tobserved_bits\texpected_bits\tburied_mask\tmin_version\tcsv_cutoff\tsegwit_commitment_enabled\ttaproot_state\tscript_mask\tbip30_scan\toriginal_coinbase_disconnect_exception";

struct HeaderRow {
    height: u32,
    raw: [u8; 80],
    hash: [u8; 32],
    parent: [u8; 32],
    version: i32,
    time: u32,
    bits: u32,
    pow_ok: bool,
    parent_link: Option<bool>,
    expected_bits: Option<u32>,
    parent_mtp: Option<u32>,
    taproot_signal: bool,
}

struct BoundaryRow<'a> {
    height: u32,
    hash: [u8; 32],
    version: i32,
    time: u32,
    parent_mtp: u32,
    observed_bits: u32,
    expected_bits: u32,
    buried_mask: u8,
    min_version: Option<i32>,
    csv_cutoff: u32,
    segwit_enabled: bool,
    taproot_state: &'a str,
    script_mask: u8,
    bip30_scan: bool,
    disconnect_exempt: bool,
}

fn hex_nibble(b: u8) -> Result<u8, &'static str> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("bad-hex"),
    }
}
fn parse_hex<const N: usize>(s: &str) -> Result<[u8; N], &'static str> {
    let bytes = s.as_bytes();
    if bytes.len() != N.checked_mul(2).ok_or("hex-len-overflow")? {
        return Err("bad-hex-len");
    }
    let mut out = [0u8; N];
    for (dst, pair) in out.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *dst = (hex_nibble(pair[0])? << 4) | hex_nibble(pair[1])?;
    }
    Ok(out)
}
fn parse_display_hash(s: &str) -> Result<[u8; 32], &'static str> {
    let mut h = parse_hex::<32>(s)?;
    h.reverse();
    Ok(h)
}
fn parse_bool(s: &str) -> Result<bool, &'static str> {
    match s {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err("bad-bool"),
    }
}
fn parse_hex_u32(s: &str) -> Result<u32, &'static str> {
    if s.len() != 8 {
        return Err("bad-hex32");
    }
    u32::from_str_radix(s, 16).map_err(|_| "bad-hex32")
}
fn parse_hex_u8(s: &str) -> Result<u8, &'static str> {
    if s.len() != 2 {
        return Err("bad-hex8");
    }
    u8::from_str_radix(s, 16).map_err(|_| "bad-hex8")
}
fn parse_opt<T>(
    s: &str,
    f: fn(&str) -> Result<T, &'static str>,
) -> Result<Option<T>, &'static str> {
    if s == "-" { Ok(None) } else { f(s).map(Some) }
}
fn flip(mut h: [u8; 32]) -> [u8; 32] {
    h[0] ^= 0x01;
    h
}
fn rev(mut h: [u8; 32]) -> [u8; 32] {
    h.reverse();
    h
}
fn taproot_signal(v: i32) -> bool {
    ((v as u32) & 0xe000_0000) == 0x2000_0000 && ((v as u32) & 4) != 0
}
fn script_mask(f: ScriptFlags) -> u8 {
    u8::from(f.p2sh)
        | (u8::from(f.witness) << 1)
        | (u8::from(f.taproot) << 2)
        | (u8::from(f.dersig) << 3)
        | (u8::from(f.cltv) << 4)
        | (u8::from(f.csv) << 5)
        | (u8::from(f.nulldummy) << 6)
}

fn parse_headers(tsv: &str) -> Result<Vec<HeaderRow>, &'static str> {
    let mut lines = tsv.lines();
    if lines.next() != Some(ACTIVATION_HEADER) {
        return Err("bad-activation-header");
    }
    let mut out = Vec::new();
    for line in lines {
        if out.len() >= MAX_TSV_ROWS {
            return Err("row-limit");
        }
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() != 12 {
            return Err("bad-header-cols");
        }
        out.push(HeaderRow {
            height: c[0].parse().map_err(|_| "bad-height")?,
            raw: parse_hex::<80>(c[1])?,
            hash: parse_display_hash(c[2])?,
            parent: parse_display_hash(c[3])?,
            version: c[4].parse().map_err(|_| "bad-ver")?,
            time: c[5].parse().map_err(|_| "bad-time")?,
            bits: parse_hex_u32(c[6])?,
            pow_ok: parse_bool(c[7])?,
            parent_link: parse_opt(c[8], parse_bool)?,
            expected_bits: parse_opt(c[9], parse_hex_u32)?,
            parent_mtp: parse_opt(c[10], |s| s.parse().map_err(|_| "bad-mtp"))?,
            taproot_signal: parse_bool(c[11])?,
        });
    }
    Ok(out)
}

fn parse_boundaries(tsv: &str) -> Result<Vec<BoundaryRow<'_>>, &'static str> {
    let mut lines = tsv.lines();
    if lines.next() != Some(BOUNDARIES_HEADER) {
        return Err("bad-boundaries-header");
    }
    let mut out = Vec::new();
    for line in lines {
        if out.len() >= MAX_TSV_ROWS {
            return Err("row-limit");
        }
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() != 17 || c[0].is_empty() {
            return Err("bad-boundary-cols");
        }
        let _offset: i8 = c[1].parse().map_err(|_| "bad-offset")?;
        out.push(BoundaryRow {
            height: c[2].parse().map_err(|_| "bad-height")?,
            hash: parse_display_hash(c[3])?,
            version: c[4].parse().map_err(|_| "bad-ver")?,
            time: c[5].parse().map_err(|_| "bad-time")?,
            parent_mtp: c[6].parse().map_err(|_| "bad-mtp")?,
            observed_bits: parse_hex_u32(c[7])?,
            expected_bits: parse_hex_u32(c[8])?,
            buried_mask: parse_hex_u8(c[9])?,
            min_version: parse_opt(c[10], |s| s.parse().map_err(|_| "bad-min-ver"))?,
            csv_cutoff: c[11].parse().map_err(|_| "bad-cutoff")?,
            segwit_enabled: parse_bool(c[12])?,
            taproot_state: c[13],
            script_mask: parse_hex_u8(c[14])?,
            bip30_scan: parse_bool(c[15])?,
            disconnect_exempt: parse_bool(c[16])?,
        });
    }
    Ok(out)
}

fn build_context(
    rows: &[HeaderRow],
    by_height: &BTreeMap<u32, usize>,
    idx: usize,
    prior: usize,
    parent_mtp: u32,
) -> Option<Context> {
    let row = rows.get(idx)?;
    let parent = rows.get(idx.checked_sub(1)?)?;
    if parent.height.checked_add(1) != Some(row.height) {
        return None;
    }
    let epoch_first_time = if row.height % RETARGET_INTERVAL == 0 {
        Some(
            rows.get(*by_height.get(&row.height.checked_sub(RETARGET_INTERVAL)?)?)?
                .time,
        )
    } else {
        None
    };
    let win_start = idx.checked_sub(prior)?;
    let win_h0 = rows.get(win_start)?.height;
    let bip34_ancestor = if row.height > MAINNET_BIP34_HEIGHT
        && win_h0 <= MAINNET_BIP34_HEIGHT
        && MAINNET_BIP34_HEIGHT <= parent.height
    {
        let off = usize::try_from(MAINNET_BIP34_HEIGHT.checked_sub(win_h0)?).ok()?;
        Some(rows.get(win_start.checked_add(off)?)?.hash)
    } else {
        None
    };
    Some(Context {
        network: Network::Mainnet,
        parent_hash: parent.hash,
        parent_height: parent.height,
        parent_bits: parent.bits,
        parent_time: parent.time,
        parent_mtp,
        epoch_first_time,
        bip34_ancestor,
        now: u64::from(row.time),
    })
}

#[test]
fn mainnet_activation_headers_and_windows() {
    let crypto = ScriptVerifier::new();
    let rows = parse_headers(ACTIVATION_TSV).expect("parse activation.tsv");
    assert_eq!(rows.len(), EXPECTED_HEADERS);
    let mut by_height = BTreeMap::<u32, usize>::new();
    let (mut run, mut links, mut mtps, mut bits_ok, mut retargets, mut ctx_ok, mut deferred_ctx) =
        (0usize, 0, 0, 0, 0, 0usize, 0);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(
            i32::from_le_bytes([row.raw[0], row.raw[1], row.raw[2], row.raw[3]]),
            row.version
        );
        assert_eq!(&row.raw[4..36], &row.parent[..]);
        assert_eq!(
            u32::from_le_bytes([row.raw[68], row.raw[69], row.raw[70], row.raw[71]]),
            row.time
        );
        assert_eq!(
            u32::from_le_bytes([row.raw[72], row.raw[73], row.raw[74], row.raw[75]]),
            row.bits
        );
        assert_eq!(crypto.sha256d(&row.raw), row.hash);
        assert!(row.pow_ok && check_pow(&row.hash, row.bits, &POW_LIMIT_MAINNET).is_ok());
        assert_eq!(taproot_signal(row.version), row.taproot_signal);
        let prior = if i > 0 {
            assert!(row.height > rows[i - 1].height);
            if rows[i - 1].height.checked_add(1) == Some(row.height) {
                assert_eq!(row.parent_link, Some(true));
                assert_eq!(row.parent, rows[i - 1].hash);
                links += 1;
                let p = run;
                run = run.checked_add(1).expect("run overflow");
                p
            } else {
                assert_eq!(
                    (row.parent_link, row.parent_mtp, row.expected_bits),
                    (None, None, None)
                );
                run = 1;
                0
            }
        } else {
            assert_eq!(
                (row.parent_link, row.parent_mtp, row.expected_bits),
                (None, None, None)
            );
            run = 1;
            0
        };
        let mtp = if prior >= 11 {
            let mut win = [0u32; 11];
            for (slot, anc) in win.iter_mut().zip(&rows[i - 11..i]) {
                *slot = anc.time;
            }
            win.sort_unstable();
            assert_eq!(row.parent_mtp, Some(win[5]));
            mtps += 1;
            Some(win[5])
        } else {
            assert_eq!(row.parent_mtp, None);
            None
        };
        if prior > 0 {
            let prev = &rows[i - 1];
            let is_retarget = row.height % RETARGET_INTERVAL == 0;
            let epoch_t = if is_retarget {
                row.height
                    .checked_sub(RETARGET_INTERVAL)
                    .and_then(|h| by_height.get(&h))
                    .map(|&j| rows[j].time)
            } else {
                None
            };
            if !is_retarget || epoch_t.is_some() {
                let exp = next_bits(Network::Mainnet, prev.height, prev.bits, prev.time, epoch_t)
                    .expect("next_bits");
                assert_eq!(exp, row.bits);
                if let Some(tsv_exp) = row.expected_bits {
                    assert_eq!(tsv_exp, exp);
                } else {
                    assert!(is_retarget);
                }
                bits_ok += 1;
                if is_retarget {
                    retargets += 1;
                }
            } else {
                assert!(matches!(
                    next_bits(Network::Mainnet, prev.height, prev.bits, prev.time, None),
                    Err(Error::Deferred(_))
                ));
            }
            if let Some(m) = mtp {
                if let Some(ctx) = build_context(&rows, &by_height, i, prior, m) {
                    assert_ne!(
                        contextual_header(&crypto, &row.raw, &ctx).expect("contextual_header"),
                        [0; 4]
                    );
                    ctx_ok += 1;
                } else {
                    deferred_ctx += 1;
                }
            }
        }
        assert!(by_height.insert(row.height, i).is_none());
    }
    eprintln!(
        "links={links} mtps={mtps} bits={bits_ok} retargets={retargets} contextual={ctx_ok} missing={deferred_ctx}"
    );
    assert_eq!(
        (links, mtps, bits_ok, retargets, ctx_ok, deferred_ctx),
        (6230, 6090, 6230, 8, 6090, 0)
    );
    assert_eq!(ctx_ok.checked_add(deferred_ctx), Some(mtps));
    for (start, signals) in [(681_408u32, 823), (683_424, 1690), (685_440, 1983)] {
        let i0 = *by_height.get(&start).expect("taproot period");
        let n = usize::try_from(RETARGET_INTERVAL).expect("interval");
        let slice = &rows[i0..i0.checked_add(n).expect("end")];
        assert_eq!(
            slice.last().expect("last").height,
            start + RETARGET_INTERVAL - 1
        );
        assert_eq!(slice.iter().filter(|r| r.taproot_signal).count(), signals);
        assert_eq!(signals >= TAPROOT_THRESHOLD, start == 685_440);
    }
}

#[test]
fn mainnet_activation_boundaries_and_exceptions() {
    let crypto = ScriptVerifier::new();
    let rows = parse_headers(ACTIVATION_TSV).expect("headers");
    let bounds = parse_boundaries(BOUNDARIES_TSV).expect("boundaries");
    assert_eq!(bounds.len(), EXPECTED_BOUNDARIES);
    let by_height: BTreeMap<u32, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (r.height, i))
        .collect();
    let bip34_hash = rows[*by_height.get(&MAINNET_BIP34_HEIGHT).expect("bip34")].hash;
    assert_eq!(bip34_hash, MAINNET_BIP34_HASH);
    let mut boundary_ctx = 0usize;
    for b in &bounds {
        let idx = *by_height
            .get(&b.height)
            .expect("boundary in activation.tsv");
        let h = &rows[idx];
        assert_eq!(
            (h.hash, h.version, h.time, h.bits, h.parent_mtp),
            (
                b.hash,
                b.version,
                b.time,
                b.observed_bits,
                Some(b.parent_mtp)
            )
        );
        assert_eq!(b.observed_bits, b.expected_bits);
        assert!(check_pow(&b.hash, b.observed_bits, &POW_LIMIT_MAINNET).is_ok());
        if let Some(ctx) = build_context(&rows, &by_height, idx, 11, b.parent_mtp) {
            assert_eq!(
                next_bits(
                    Network::Mainnet,
                    ctx.parent_height,
                    ctx.parent_bits,
                    ctx.parent_time,
                    ctx.epoch_first_time
                ),
                Ok(b.expected_bits)
            );
            assert_ne!(
                contextual_header(&crypto, &h.raw, &ctx).expect("boundary ctx"),
                [0; 4]
            );
            boundary_ctx += 1;
        }
        assert_eq!(
            script_mask(script_flags(Network::Mainnet, b.height, &b.hash)),
            b.script_mask
        );
        assert_eq!(
            select_locktime_cutoff(
                LockDeployment::Mainnet,
                b.height,
                b.time,
                Some(b.parent_mtp)
            ),
            Ok(b.csv_cutoff)
        );
        let exp_buried = u8::from(b.height >= 227_931)
            | (u8::from(b.height >= 363_725) << 1)
            | (u8::from(b.height >= 388_381) << 2)
            | (u8::from(b.height >= 419_328) << 3)
            | (u8::from(b.height >= 481_824) << 4);
        let exp_min_v = if b.height >= 388_381 {
            Some(4)
        } else if b.height >= 363_725 {
            Some(3)
        } else if b.height >= 227_931 {
            Some(2)
        } else {
            None
        };
        let exp_tap = if b.height < 681_408 {
            "DEFINED"
        } else if b.height < 687_456 {
            "STARTED"
        } else if b.height < 709_632 {
            "LOCKED_IN"
        } else {
            "ACTIVE"
        };
        assert_eq!(
            (
                b.buried_mask,
                b.min_version,
                b.segwit_enabled,
                b.taproot_state
            ),
            (exp_buried, exp_min_v, b.height >= 481_824, exp_tap)
        );
        if let Some(mv) = b.min_version {
            assert!(b.version >= mv);
        }
        if b.height <= MAINNET_BIP34_HEIGHT {
            assert_eq!(
                classify_mainnet_connect(b.height, &b.hash, None).enforces_bip30(),
                Some(b.bip30_scan)
            );
            assert_eq!(
                classify_mainnet_connect(b.height, &b.hash, Some(&bip34_hash)),
                Bip30ConnectClass::UnexpectedBip34Ancestor
            );
        } else {
            assert_eq!(
                classify_mainnet_connect(b.height, &b.hash, None),
                Bip30ConnectClass::MissingRequiredBip34Ancestor
            );
            assert_eq!(
                classify_mainnet_connect(b.height, &b.hash, Some(&bip34_hash)),
                Bip30ConnectClass::SkipBip34ImpliesBip30
            );
            assert!(!b.bip30_scan);
            for bad in [flip(bip34_hash), rev(bip34_hash)] {
                assert_eq!(
                    classify_mainnet_connect(b.height, &b.hash, Some(&bad)),
                    Bip30ConnectClass::EnforceBip34AncestorMismatch
                );
            }
        }
        let disc = classify_mainnet_disconnect(b.height, &b.hash);
        assert_eq!(
            disc == Bip30DisconnectClass::OriginalCoinbaseMismatchExempt,
            b.disconnect_exempt
        );
        assert_eq!(
            bip30::is_mainnet_bip30_unspendable(b.height, &b.hash),
            b.disconnect_exempt
        );
    }
    assert_eq!(boundary_ctx, EXPECTED_BOUNDARIES);
    for (h, exp_mask, norm_mask) in [(170_060u32, 0x00u8, 0x07u8), (692_261, 0x7b, 0x7f)] {
        let hash = rows[by_height[&h]].hash;
        assert_eq!(
            script_mask(script_flags(Network::Mainnet, h, &hash)),
            exp_mask
        );
        for sib in [flip(hash), rev(hash)] {
            assert_eq!(
                script_mask(script_flags(Network::Mainnet, h, &sib)),
                norm_mask
            );
        }
    }
    for (h, rep) in [
        (91_842u32, Bip30RepeatBlock::Height91842),
        (91_880, Bip30RepeatBlock::Height91880),
    ] {
        let hash = rows[by_height[&h]].hash;
        assert_eq!(
            classify_mainnet_connect(h, &hash, None),
            Bip30ConnectClass::SkipGrandfatheredRepeat(rep)
        );
        assert_eq!(
            classify_mainnet_disconnect(h, &hash),
            Bip30DisconnectClass::HistoricalOverwriteRequiresRebuild(rep)
        );
        for sib in [flip(hash), rev(hash)] {
            assert_eq!(
                classify_mainnet_connect(h, &sib, None),
                Bip30ConnectClass::EnforceBeforeBip34Activation
            );
            assert_eq!(
                classify_mainnet_disconnect(h, &sib),
                Bip30DisconnectClass::StandardUndo
            );
        }
    }
    for h in [91_722u32, 91_812] {
        let hash = rows[by_height[&h]].hash;
        assert_eq!(
            classify_mainnet_connect(h, &hash, None),
            Bip30ConnectClass::EnforceBeforeBip34Activation
        );
        assert_eq!(
            classify_mainnet_disconnect(h, &hash),
            Bip30DisconnectClass::OriginalCoinbaseMismatchExempt
        );
        for sib in [flip(hash), rev(hash)] {
            assert!(!bip30::is_mainnet_bip30_unspendable(h, &sib));
            assert_eq!(
                classify_mainnet_disconnect(h, &sib),
                Bip30DisconnectClass::StandardUndo
            );
        }
    }
    let idx = by_height[&481_825];
    let h = &rows[idx];
    let ctx = build_context(&rows, &by_height, idx, 11, h.parent_mtp.expect("mtp")).expect("ctx");
    let mut bad_nonce = h.raw;
    bad_nonce[76] ^= 1;
    assert_eq!(
        contextual_header(&crypto, &bad_nonce, &ctx),
        Err(Error::Invalid("high-hash"))
    );
    assert_eq!(
        contextual_header(
            &crypto,
            &h.raw,
            &Context {
                parent_hash: flip(ctx.parent_hash),
                ..ctx
            }
        ),
        Err(Error::Invalid("bad-prevblk"))
    );
    assert_eq!(
        contextual_header(
            &crypto,
            &h.raw,
            &Context {
                parent_bits: ctx.parent_bits ^ 1,
                ..ctx
            }
        ),
        Err(Error::Invalid("bad-diffbits"))
    );
    assert_eq!(
        contextual_header(
            &crypto,
            &h.raw,
            &Context {
                parent_mtp: h.time,
                ..ctx
            }
        ),
        Err(Error::Invalid("time-too-old"))
    );
    assert_eq!(
        contextual_header(
            &crypto,
            &h.raw,
            &Context {
                now: u64::from(h.time) - 7_201,
                ..ctx
            }
        ),
        Err(Error::Deferred("time-too-new"))
    );
    let r_idx = by_height[&683_424];
    let r_ctx = build_context(
        &rows,
        &by_height,
        r_idx,
        11,
        rows[r_idx].parent_mtp.expect("mtp"),
    )
    .expect("rctx");
    assert!(matches!(
        contextual_header(
            &crypto,
            &rows[r_idx].raw,
            &Context {
                epoch_first_time: None,
                ..r_ctx
            }
        ),
        Err(Error::Deferred(_))
    ));
    assert!(
        parse_hex::<32>("zz").is_err()
            && parse_display_hash("00").is_err()
            && parse_headers("bad\n").is_err()
            && parse_boundaries("bad\n").is_err()
    );
}

#[test]
fn genesis_binds_network_header_work_and_exact_body() {
    use subcoin_chainstate::lineage::Lineage;
    use subcoin_consensus::precheck::PrecheckError;
    let crypto = ScriptVerifier::new();
    let mut outcomes = [0; 2];
    for line in include_str!("../../../conformance/dispatch/genesis.tsv")
        .lines()
        .skip(1)
    {
        let fields: Vec<_> = line.split('\t').collect();
        let network = match fields[1] {
            "0" => Network::Mainnet,
            "1" => Network::Regtest,
            _ => panic!("bad network"),
        };
        let mut raw = parse_hex::<285>(fields[2]).unwrap();
        let result = Lineage::genesis(&crypto, network, &raw);
        match fields[3] {
            "wrong-network" => assert_eq!(result, Err(PrecheckError::Invalid("wrong-network"))),
            "install-empty" => {
                let lineage = result.unwrap();
                assert_eq!(lineage.tip().height, 0);
                assert_eq!(lineage.tip().hash, crypto.sha256d(&raw[..80]));
                let work = match network {
                    Network::Mainnet => 4295032833,
                    Network::Regtest => 2,
                };
                assert_eq!(lineage.tip().work, [work, 0, 0, 0]);
                let ctx = lineage.context(1780000000);
                assert_eq!(ctx.parent_time, ctx.parent_mtp);
                assert_eq!(ctx.epoch_first_time, Some(ctx.parent_time));
                assert_eq!(ctx.bip34_ancestor, None);
                raw[284] ^= 1;
                assert_eq!(
                    Lineage::genesis(&crypto, network, &raw),
                    Err(PrecheckError::Invalid("wrong-network"))
                );
            }
            _ => panic!("bad expected result"),
        }
        outcomes[usize::from(fields[3] == "install-empty")] += 1;
    }
    assert_eq!(outcomes, [2, 2]);
}

#[test]
fn contiguous_header_batch_is_all_or_nothing() {
    use subcoin_chainstate::{
        headers::{BatchError, MAX_HEADERS, check},
        lineage::Lineage,
    };
    use subcoin_consensus::precheck::PrecheckError;
    let crypto = ScriptVerifier::new();
    let row = include_str!("../../../conformance/dispatch/genesis.tsv")
        .lines()
        .find(|l| l.starts_with("GEN-1-1\t"))
        .unwrap();
    let raw = parse_hex::<285>(row.split('\t').nth(2).unwrap()).unwrap();
    let genesis = Lineage::genesis(&crypto, Network::Regtest, &raw).unwrap();
    let start = u32::from_le_bytes(raw[68..72].try_into().unwrap());
    let mut prev = genesis.tip().hash;
    let mut headers = Vec::new();
    for i in 1..=MAX_HEADERS as u32 {
        let mut header = [0; 80];
        header[..4].copy_from_slice(&4i32.to_le_bytes());
        header[4..36].copy_from_slice(&prev);
        header[68..72].copy_from_slice(&(start + i).to_le_bytes());
        header[72..76].copy_from_slice(&0x207fffffu32.to_le_bytes());
        prev = (0..512u32)
            .find_map(|n| {
                header[76..].copy_from_slice(&n.to_le_bytes());
                let hash = crypto.sha256d(&header);
                (hash[31] < 127).then_some(hash)
            })
            .unwrap();
        headers.push(header);
    }
    let run = |h: &[[u8; 80]]| check(&crypto, &genesis, u64::from(start), h);
    let batch = run(&headers).unwrap();
    assert_eq!(batch.parent(), genesis.tip().hash);
    assert_eq!((batch.tips().len(), batch.tip().hash), (MAX_HEADERS, prev));
    let first = run(&headers[..1]).unwrap();
    assert_eq!(
        check(&crypto, first.lineage(), u64::from(start), &headers[1..])
            .unwrap()
            .into_lineage(),
        batch.into_lineage()
    );
    assert!(matches!(
        run(&headers[1..]),
        Err(BatchError::UnknownParent(_))
    ));
    assert_eq!(run(&[]), Err(BatchError::Empty));
    assert!(matches!(
        check(&crypto, &genesis, u64::from(start) - 7199, &headers),
        Err(BatchError::Header {
            index: 1,
            error: PrecheckError::Deferred("time-too-new")
        })
    ));
    headers.swap(MAX_HEADERS - 1, MAX_HEADERS - 2);
    assert_eq!(
        run(&headers),
        Err(BatchError::Header {
            index: MAX_HEADERS - 2,
            error: PrecheckError::Invalid("bad-prevblk")
        })
    );
    headers.push([0; 80]);
    assert_eq!(run(&headers), Err(BatchError::Oversize));
}
