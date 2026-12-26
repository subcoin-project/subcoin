use crate::{Result, btc, require, sc};

const MAX_MONEY: u64 = 2_100_000_000_000_000;
const MAX_HEIGHT: u32 = i32::MAX as u32;
const MAX_CHANGES: usize = 9;
const OP_TRUE: u8 = 0x51;

const HASH_LEN: usize = 32;
const KEY_LEN: usize = 36;
const COIN_LEN: usize = 14;
const CHANGE_LEN: usize = KEY_LEN + 1 + COIN_LEN;
const TIP_LEN: usize = 68;
const REQUEST_LEN: usize = 117;
const OUTCOME_LEN: usize = 194;

fn take_array<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N]> {
    let (head, rest) = bytes.split_first_chunk::<N>().ok_or(sc::Fault::Corrupt)?;
    *bytes = rest;
    Ok(*head)
}

fn take_u8(bytes: &mut &[u8]) -> Result<u8> {
    Ok(take_array::<1>(bytes)?[0])
}

fn take_u32(bytes: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_be_bytes(take_array::<4>(bytes)?))
}

fn take_u64(bytes: &mut &[u8]) -> Result<u64> {
    Ok(u64::from_be_bytes(take_array::<8>(bytes)?))
}

fn write_tip(out: &mut Vec<u8>, v: &sc::Tip) -> bool {
    if v.height > MAX_HEIGHT {
        return false;
    }
    out.extend_from_slice(&v.hash);
    out.extend_from_slice(&v.height.to_be_bytes());
    for limb in v.work {
        out.extend_from_slice(&limb.to_be_bytes());
    }
    true
}

fn read_tip(cur: &mut &[u8]) -> Result<sc::Tip> {
    let hash = take_array::<HASH_LEN>(cur)?;
    let height = take_u32(cur)?;
    require(height <= MAX_HEIGHT)?;
    let work = [
        take_u64(cur)?,
        take_u64(cur)?,
        take_u64(cur)?,
        take_u64(cur)?,
    ];
    Ok(sc::Tip { hash, height, work })
}

fn write_key(out: &mut Vec<u8>, v: &btc::OutPoint) {
    out.extend_from_slice(&v.txid);
    out.extend_from_slice(&v.vout.to_be_bytes());
}

fn read_key(cur: &mut &[u8]) -> Result<btc::OutPoint> {
    let txid = take_array::<HASH_LEN>(cur)?;
    let vout = take_u32(cur)?;
    Ok(btc::OutPoint { txid, vout })
}

fn write_coin(out: &mut Vec<u8>, v: &btc::Coin) -> bool {
    if v.sats > MAX_MONEY || v.height > MAX_HEIGHT || v.script.as_slice() != [OP_TRUE] {
        return false;
    }
    out.extend_from_slice(&v.sats.to_be_bytes());
    out.extend_from_slice(&v.height.to_be_bytes());
    out.push(u8::from(v.coinbase));
    out.push(OP_TRUE);
    true
}

fn read_coin(cur: &mut &[u8]) -> Result<btc::Coin> {
    let sats = take_u64(cur)?;
    require(sats <= MAX_MONEY)?;
    let height = take_u32(cur)?;
    require(height <= MAX_HEIGHT)?;
    let coinbase = match take_u8(cur)? {
        0 => false,
        1 => true,
        _ => return Err(sc::Fault::Corrupt.into()),
    };
    require(take_u8(cur)? == OP_TRUE)?;
    Ok(btc::Coin {
        sats,
        height,
        coinbase,
        script: vec![OP_TRUE],
    })
}

fn kind_byte(kind: sc::Kind, terminal: bool) -> Option<u8> {
    match kind {
        sc::Kind::Apply => Some(1),
        sc::Kind::Catalog => Some(2),
        sc::Kind::Stage => Some(3),
        sc::Kind::Cancel => terminal.then_some(4),
        sc::Kind::Prune => Some(5),
    }
}

fn parse_kind(byte: u8, terminal: bool) -> Result<sc::Kind> {
    match byte {
        1 => Ok(sc::Kind::Apply),
        2 => Ok(sc::Kind::Catalog),
        3 => Ok(sc::Kind::Stage),
        4 if terminal => Ok(sc::Kind::Cancel),
        5 => Ok(sc::Kind::Prune),
        _ => Err(sc::Fault::Corrupt.into()),
    }
}

fn write_request(out: &mut Vec<u8>, v: &sc::Request) -> bool {
    let Some(kind) = kind_byte(v.kind, false) else {
        return false;
    };
    if v.sequence == 0 || v.generation == 0 {
        return false;
    }
    out.extend_from_slice(&v.sequence.to_be_bytes());
    out.extend_from_slice(&v.digest);
    out.extend_from_slice(&v.generation.to_be_bytes());
    if !write_tip(out, &v.base) {
        return false;
    }
    out.push(kind);
    true
}

fn read_request(cur: &mut &[u8]) -> Result<sc::Request> {
    let sequence = take_u64(cur)?;
    require(sequence != 0)?;
    let digest = take_array::<HASH_LEN>(cur)?;
    let generation = take_u64(cur)?;
    require(generation != 0)?;
    let base = read_tip(cur)?;
    let kind = parse_kind(take_u8(cur)?, false)?;
    Ok(sc::Request {
        sequence,
        digest,
        generation,
        base,
        kind,
    })
}

pub(crate) fn num(bytes: &[u8]) -> Result<u64> {
    let mut cur = bytes;
    let value = take_u64(&mut cur)?;
    require(cur.is_empty())?;
    Ok(value)
}

pub(crate) fn tip(v: &sc::Tip) -> Vec<u8> {
    let mut out = Vec::with_capacity(TIP_LEN);
    if !write_tip(&mut out, v) {
        return Vec::new();
    }
    out
}

pub(crate) fn parse_tip(bytes: &[u8]) -> Result<sc::Tip> {
    let mut cur = bytes;
    let tip = read_tip(&mut cur)?;
    require(cur.is_empty())?;
    Ok(tip)
}

pub(crate) fn key_bytes(v: &btc::OutPoint) -> [u8; KEY_LEN] {
    let mut out = [0u8; KEY_LEN];
    out[..HASH_LEN].copy_from_slice(&v.txid);
    out[HASH_LEN..].copy_from_slice(&v.vout.to_be_bytes());
    out
}

pub(crate) fn key(v: &btc::OutPoint) -> Vec<u8> {
    key_bytes(v).to_vec()
}

pub(crate) fn parse_key(bytes: &[u8]) -> Result<btc::OutPoint> {
    let mut cur = bytes;
    let key = read_key(&mut cur)?;
    require(cur.is_empty())?;
    Ok(key)
}

pub(crate) fn coin(v: &btc::Coin) -> Vec<u8> {
    let mut out = Vec::with_capacity(COIN_LEN);
    if !write_coin(&mut out, v) {
        return Vec::new();
    }
    out
}

pub(crate) fn parse_coin(bytes: &[u8]) -> Result<btc::Coin> {
    let mut cur = bytes;
    let coin = read_coin(&mut cur)?;
    require(cur.is_empty())?;
    Ok(coin)
}

pub(crate) fn changes(v: &[btc::Change]) -> Vec<u8> {
    if v.is_empty() || v.len() > MAX_CHANGES {
        return Vec::new();
    }
    let Ok(count) = u8::try_from(v.len()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(1 + v.len() * CHANGE_LEN);
    out.push(count);
    for change in v {
        let (tag, entry) = match (&change.before, &change.after) {
            (None, Some(c)) => (1u8, c),
            (Some(c), None) => (0u8, c),
            _ => return Vec::new(),
        };
        write_key(&mut out, &change.key);
        out.push(tag);
        if !write_coin(&mut out, entry) {
            return Vec::new();
        }
    }
    out
}

pub(crate) fn parse_changes(bytes: &[u8]) -> Result<Vec<btc::Change>> {
    let mut cur = bytes;
    let count = usize::from(take_u8(&mut cur)?);
    require((1..=MAX_CHANGES).contains(&count))?;
    require(cur.len() == count * CHANGE_LEN)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let key = read_key(&mut cur)?;
        let tag = take_u8(&mut cur)?;
        let entry = read_coin(&mut cur)?;
        let (before, after) = match tag {
            1 => (None, Some(entry)),
            0 => (Some(entry), None),
            _ => return Err(sc::Fault::Corrupt.into()),
        };
        out.push(btc::Change { key, before, after });
    }
    require(cur.is_empty())?;
    Ok(out)
}

pub(crate) fn request(v: &sc::Request) -> Vec<u8> {
    let mut out = Vec::with_capacity(REQUEST_LEN);
    if !write_request(&mut out, v) {
        return Vec::new();
    }
    out
}

pub(crate) fn parse_request(bytes: &[u8]) -> Result<sc::Request> {
    let mut cur = bytes;
    let req = read_request(&mut cur)?;
    require(cur.is_empty())?;
    Ok(req)
}

pub(crate) fn outcome(v: &sc::Outcome) -> Vec<u8> {
    let Some(kind) = kind_byte(v.kind, true) else {
        return Vec::new();
    };
    if v.generation == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(OUTCOME_LEN);
    if !write_request(&mut out, &v.request) {
        return Vec::new();
    }
    out.push(kind);
    out.extend_from_slice(&v.generation.to_be_bytes());
    if !write_tip(&mut out, &v.tip) {
        return Vec::new();
    }
    out
}

pub(crate) fn parse_outcome(bytes: &[u8]) -> Result<sc::Outcome> {
    let mut cur = bytes;
    let request = read_request(&mut cur)?;
    let kind = parse_kind(take_u8(&mut cur)?, true)?;
    let generation = take_u64(&mut cur)?;
    require(generation != 0)?;
    let tip = read_tip(&mut cur)?;
    require(cur.is_empty())?;
    Ok(sc::Outcome {
        request,
        kind,
        generation,
        tip,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StoreError;

    fn is_corrupt<T>(res: Result<T>) -> bool {
        matches!(res, Err(StoreError::Fault(sc::Fault::Corrupt)))
    }

    fn sample_tip() -> sc::Tip {
        sc::Tip {
            hash: [0x22; 32],
            height: MAX_HEIGHT,
            work: [u64::MAX, 1, 2, u64::MAX],
        }
    }

    fn sample_coin() -> btc::Coin {
        btc::Coin {
            sats: MAX_MONEY,
            height: MAX_HEIGHT,
            coinbase: true,
            script: vec![OP_TRUE],
        }
    }

    fn sample_request(kind: sc::Kind) -> sc::Request {
        sc::Request {
            sequence: u64::MAX,
            digest: [0x33; 32],
            generation: u64::MAX,
            base: sample_tip(),
            kind,
        }
    }

    #[test]
    fn num_roundtrip_and_bounds() {
        for value in [0u64, 1, 0x0102_0304_0506_0708, u64::MAX] {
            let raw = value.to_be_bytes();
            assert_eq!(num(&raw).ok(), Some(value));
            for len in 0..raw.len() {
                assert!(is_corrupt(num(&raw[..len])));
            }
            let mut long = raw.to_vec();
            long.push(0);
            assert!(is_corrupt(num(&long)));
        }
    }

    #[test]
    fn tip_roundtrip_truncation_and_height() {
        let value = sample_tip();
        let raw = tip(&value);
        assert_eq!(raw.len(), TIP_LEN);
        assert_eq!(parse_tip(&raw).ok(), Some(value));

        for len in 0..raw.len() {
            assert!(is_corrupt(parse_tip(&raw[..len])));
        }
        let mut long = raw.clone();
        long.push(0);
        assert!(is_corrupt(parse_tip(&long)));

        let mut bad_height = value;
        bad_height.height = MAX_HEIGHT + 1;
        assert!(tip(&bad_height).is_empty());

        let mut bad_raw = raw;
        bad_raw[32..36].copy_from_slice(&(MAX_HEIGHT + 1).to_be_bytes());
        assert!(is_corrupt(parse_tip(&bad_raw)));
    }

    #[test]
    fn key_roundtrip_and_truncation() {
        let value = btc::OutPoint {
            txid: [0x11; 32],
            vout: u32::MAX,
        };
        let raw = key(&value);
        assert_eq!(raw.len(), KEY_LEN);
        assert_eq!(parse_key(&raw).ok(), Some(value));

        for len in 0..raw.len() {
            assert!(is_corrupt(parse_key(&raw[..len])));
        }
        let mut long = raw;
        long.push(0);
        assert!(is_corrupt(parse_key(&long)));
    }

    #[test]
    fn coin_roundtrip_and_invalid_fields() {
        let value = sample_coin();
        let raw = coin(&value);
        assert_eq!(raw.len(), COIN_LEN);
        assert_eq!(parse_coin(&raw).ok(), Some(value.clone()));

        for len in 0..raw.len() {
            assert!(is_corrupt(parse_coin(&raw[..len])));
        }
        let mut long = raw.clone();
        long.push(0);
        assert!(is_corrupt(parse_coin(&long)));

        let mut bad = value.clone();
        bad.sats = MAX_MONEY + 1;
        assert!(coin(&bad).is_empty());
        let mut bad_raw = raw.clone();
        bad_raw[0..8].copy_from_slice(&u64::MAX.to_be_bytes());
        assert!(is_corrupt(parse_coin(&bad_raw)));

        let mut bad = value.clone();
        bad.height = MAX_HEIGHT + 1;
        assert!(coin(&bad).is_empty());
        let mut bad_raw = raw.clone();
        bad_raw[8..12].copy_from_slice(&(MAX_HEIGHT + 1).to_be_bytes());
        assert!(is_corrupt(parse_coin(&bad_raw)));

        let mut bad_raw = raw.clone();
        bad_raw[12] = 2;
        assert!(is_corrupt(parse_coin(&bad_raw)));

        let mut bad = value;
        bad.script = vec![0x52];
        assert!(coin(&bad).is_empty());
        let mut bad_raw = raw;
        bad_raw[13] = 0x52;
        assert!(is_corrupt(parse_coin(&bad_raw)));
    }

    #[test]
    fn changes_roundtrip_and_invalid_shapes() {
        let mut list = Vec::new();
        for i in 0..MAX_CHANGES {
            let key = btc::OutPoint {
                txid: [i as u8; 32],
                vout: i as u32,
            };
            let entry = btc::Coin {
                sats: i as u64,
                height: i as u32,
                coinbase: i % 2 == 0,
                script: vec![OP_TRUE],
            };
            let (before, after) = if i % 2 == 0 {
                (None, Some(entry))
            } else {
                (Some(entry), None)
            };
            list.push(btc::Change { key, before, after });
        }

        let raw = changes(&list);
        assert_eq!(raw.len(), 1 + MAX_CHANGES * CHANGE_LEN);
        assert_eq!(parse_changes(&raw).ok(), Some(list.clone()));

        for len in 0..raw.len() {
            assert!(is_corrupt(parse_changes(&raw[..len])));
        }
        let mut long = raw.clone();
        long.push(0);
        assert!(is_corrupt(parse_changes(&long)));

        let mut bad_tag = raw;
        bad_tag[1 + KEY_LEN] = 2;
        assert!(is_corrupt(parse_changes(&bad_tag)));

        assert!(changes(&[]).is_empty());
        let mut too_many = list;
        too_many.push(too_many[0].clone());
        assert!(changes(&too_many).is_empty());

        let both_none = btc::Change {
            key: btc::OutPoint {
                txid: [0; 32],
                vout: 0,
            },
            before: None,
            after: None,
        };
        assert!(changes(&[both_none]).is_empty());

        let both_some = btc::Change {
            key: btc::OutPoint {
                txid: [0; 32],
                vout: 0,
            },
            before: Some(sample_coin()),
            after: Some(sample_coin()),
        };
        assert!(changes(&[both_some]).is_empty());

        assert!(is_corrupt(parse_changes(&[0])));
        assert!(is_corrupt(parse_changes(&[10])));
    }

    #[test]
    fn request_roundtrip_truncation_and_kinds() {
        for kind in [
            sc::Kind::Apply,
            sc::Kind::Catalog,
            sc::Kind::Stage,
            sc::Kind::Prune,
        ] {
            let value = sample_request(kind);
            let raw = request(&value);
            assert_eq!(raw.len(), REQUEST_LEN);
            assert_eq!(parse_request(&raw).ok(), Some(value));

            for len in 0..raw.len() {
                assert!(is_corrupt(parse_request(&raw[..len])));
            }
            let mut long = raw;
            long.push(0);
            assert!(is_corrupt(parse_request(&long)));
        }

        assert!(request(&sample_request(sc::Kind::Cancel)).is_empty());
        assert_eq!(request(&sample_request(sc::Kind::Prune)).last(), Some(&5));

        let base_raw = request(&sample_request(sc::Kind::Apply));
        for bad_kind in [0u8, 4, 6, 255] {
            let mut bad = base_raw.clone();
            bad[REQUEST_LEN - 1] = bad_kind;
            assert!(is_corrupt(parse_request(&bad)));
        }

        let mut zero_seq = sample_request(sc::Kind::Apply);
        zero_seq.sequence = 0;
        assert!(request(&zero_seq).is_empty());
        let mut bad = base_raw.clone();
        bad[0..8].copy_from_slice(&0u64.to_be_bytes());
        assert!(is_corrupt(parse_request(&bad)));

        let mut zero_gen = sample_request(sc::Kind::Apply);
        zero_gen.generation = 0;
        assert!(request(&zero_gen).is_empty());
        let mut bad = base_raw;
        bad[40..48].copy_from_slice(&0u64.to_be_bytes());
        assert!(is_corrupt(parse_request(&bad)));
    }

    #[test]
    fn outcome_roundtrip_truncation_and_kinds() {
        for kind in [
            sc::Kind::Apply,
            sc::Kind::Catalog,
            sc::Kind::Stage,
            sc::Kind::Cancel,
        ] {
            let value = sc::Outcome {
                request: sample_request(sc::Kind::Apply),
                kind,
                generation: u64::MAX,
                tip: sample_tip(),
            };
            let raw = outcome(&value);
            assert_eq!(raw.len(), OUTCOME_LEN);
            assert_eq!(parse_outcome(&raw).ok(), Some(value));

            for len in 0..raw.len() {
                assert!(is_corrupt(parse_outcome(&raw[..len])));
            }
            let mut long = raw;
            long.push(0);
            assert!(is_corrupt(parse_outcome(&long)));
        }

        let prune = sc::Outcome {
            request: sample_request(sc::Kind::Prune),
            kind: sc::Kind::Prune,
            generation: 1,
            tip: sample_tip(),
        };
        assert_eq!(parse_outcome(&outcome(&prune)).ok(), Some(prune));

        let bad_zero_gen = sc::Outcome {
            request: sample_request(sc::Kind::Apply),
            kind: sc::Kind::Cancel,
            generation: 0,
            tip: sample_tip(),
        };
        assert!(outcome(&bad_zero_gen).is_empty());

        let base_raw = outcome(&sc::Outcome {
            request: sample_request(sc::Kind::Apply),
            kind: sc::Kind::Cancel,
            generation: u64::MAX,
            tip: sample_tip(),
        });
        for bad_kind in [0u8, 6, 255] {
            let mut bad = base_raw.clone();
            bad[REQUEST_LEN] = bad_kind;
            assert!(is_corrupt(parse_outcome(&bad)));
        }

        let mut bad_inner_kind = base_raw.clone();
        bad_inner_kind[REQUEST_LEN - 1] = 4;
        assert!(is_corrupt(parse_outcome(&bad_inner_kind)));

        let mut bad_gen = base_raw;
        bad_gen[REQUEST_LEN + 1..REQUEST_LEN + 9].copy_from_slice(&0u64.to_be_bytes());
        assert!(is_corrupt(parse_outcome(&bad_gen)));
    }
}
