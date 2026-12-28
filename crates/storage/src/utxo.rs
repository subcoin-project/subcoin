use crate::{Result, btc, require, sc};

const MAX_MONEY: u64 = 2_100_000_000_000_000;
const MAX_HEIGHT: u32 = i32::MAX as u32;
const MAX_SCRIPT_LEN: usize = 10_000;
const OP_RETURN: u8 = 0x6a;
const HASH_LEN: usize = 32;
const KEY_LEN: usize = HASH_LEN + 4;
pub(crate) const COIN_HEADER_LEN: usize = 8 + 4 + 1 + 2;
const MIN_CHANGE_LEN: usize = KEY_LEN + 1 + COIN_HEADER_LEN;
const CHANGES_HEADER_LEN: usize = 4;
const TAG_SPEND: u8 = 0;
const TAG_CREATE: u8 = 1;
// Conservative bounds: 1MB stripped / 9B min in/out + slack; 300MB >= 24,390*10,052B + outputs.
const MAX_CHANGES: usize = 120_000;
const MAX_CHANGES_BYTES: usize = 300_000_000;

fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N]> {
    let (head, rest) = bytes.split_first_chunk::<N>().ok_or(sc::Fault::Corrupt)?;
    *bytes = rest;
    Ok(*head)
}

fn take_u32(bytes: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_be_bytes(take::<4>(bytes)?))
}

fn coin_len(v: &btc::Coin) -> Option<usize> {
    let ok = v.sats <= MAX_MONEY
        && (1..=MAX_HEIGHT).contains(&v.height)
        && v.script.len() <= MAX_SCRIPT_LEN
        && v.script.first() != Some(&OP_RETURN);
    ok.then(|| COIN_HEADER_LEN.checked_add(v.script.len()))
        .flatten()
}

fn write_coin(out: &mut Vec<u8>, v: &btc::Coin) -> Option<()> {
    coin_len(v)?;
    let len = u16::try_from(v.script.len()).ok()?;
    out.extend_from_slice(&v.sats.to_be_bytes());
    out.extend_from_slice(&v.height.to_be_bytes());
    out.push(u8::from(v.coinbase));
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&v.script);
    Some(())
}

fn read_coin(cur: &mut &[u8]) -> Result<btc::Coin> {
    let sats = u64::from_be_bytes(take::<8>(cur)?);
    require(sats <= MAX_MONEY)?;
    let height = take_u32(cur)?;
    require((1..=MAX_HEIGHT).contains(&height))?;
    let coinbase = match take::<1>(cur)?[0] {
        0 => false,
        1 => true,
        _ => return Err(sc::Fault::Corrupt.into()),
    };
    let len = usize::from(u16::from_be_bytes(take::<2>(cur)?));
    require(len <= MAX_SCRIPT_LEN)?;
    let (script, rest) = cur.split_at_checked(len).ok_or(sc::Fault::Corrupt)?;
    require(script.first() != Some(&OP_RETURN))?;
    *cur = rest;
    Ok(btc::Coin {
        sats,
        height,
        coinbase,
        script: script.to_vec(),
    })
}

fn change_parts(change: &btc::Change) -> Option<(u8, &btc::Coin)> {
    match (&change.before, &change.after) {
        (Some(coin), None) => Some((TAG_SPEND, coin)),
        (None, Some(coin)) => Some((TAG_CREATE, coin)),
        _ => None,
    }
}

fn encode_changes(v: &[btc::Change], max_count: usize, max_bytes: usize) -> Option<Vec<u8>> {
    let count = u32::try_from(v.len())
        .ok()
        .filter(|_| v.len() <= max_count)?;
    let mut total = (CHANGES_HEADER_LEN <= max_bytes).then_some(CHANGES_HEADER_LEN)?;
    for change in v {
        let (_, entry) = change_parts(change)?;
        let entry_len = (KEY_LEN + 1).checked_add(coin_len(entry)?)?;
        total = total.checked_add(entry_len).filter(|&n| n <= max_bytes)?;
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&count.to_be_bytes());
    for change in v {
        let (tag, entry) = change_parts(change)?;
        out.extend_from_slice(&change.key.txid);
        out.extend_from_slice(&change.key.vout.to_be_bytes());
        out.push(tag);
        write_coin(&mut out, entry)?;
    }
    Some(out)
}

fn decode_changes(bytes: &[u8], max_count: usize, max_bytes: usize) -> Result<Vec<btc::Change>> {
    require(bytes.len() <= max_bytes)?;
    let mut cur = bytes;
    let count = usize::try_from(take_u32(&mut cur)?).map_err(|_| sc::Fault::Corrupt)?;
    require(count <= max_count)?;
    let min_bytes = count
        .checked_mul(MIN_CHANGE_LEN)
        .ok_or(sc::Fault::Corrupt)?;
    require(cur.len() >= min_bytes)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let key = btc::OutPoint {
            txid: take::<HASH_LEN>(&mut cur)?,
            vout: take_u32(&mut cur)?,
        };
        let tag = take::<1>(&mut cur)?[0];
        require(tag == TAG_SPEND || tag == TAG_CREATE)?;
        let entry = read_coin(&mut cur)?;
        let (before, after) = if tag == TAG_CREATE {
            (None, Some(entry))
        } else {
            (Some(entry), None)
        };
        out.push(btc::Change { key, before, after });
    }
    require(cur.is_empty())?;
    Ok(out)
}

pub(crate) fn coin(v: &btc::Coin) -> Vec<u8> {
    let Some(len) = coin_len(v) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(len);
    write_coin(&mut out, v).map(|()| out).unwrap_or_default()
}

pub(crate) fn parse_coin(bytes: &[u8]) -> Result<btc::Coin> {
    require(bytes.len() <= COIN_HEADER_LEN + MAX_SCRIPT_LEN)?;
    let mut cur = bytes;
    let coin = read_coin(&mut cur)?;
    require(cur.is_empty())?;
    Ok(coin)
}

pub(crate) fn changes(v: &[btc::Change]) -> Vec<u8> {
    encode_changes(v, MAX_CHANGES, MAX_CHANGES_BYTES).unwrap_or_default()
}

pub(crate) fn parse_changes(bytes: &[u8]) -> Result<Vec<btc::Change>> {
    decode_changes(bytes, MAX_CHANGES, MAX_CHANGES_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StoreError;

    fn is_corrupt<T>(r: Result<T>) -> bool {
        matches!(r, Err(StoreError::Fault(sc::Fault::Corrupt)))
    }
    fn mk_coin(sats: u64, height: u32, coinbase: bool, script: Vec<u8>) -> btc::Coin {
        btc::Coin {
            sats,
            height,
            coinbase,
            script,
        }
    }
    fn mk_key(fill: u8, vout: u32) -> btc::OutPoint {
        btc::OutPoint {
            txid: [fill; 32],
            vout,
        }
    }

    #[test]
    fn coin_edges_and_corruption() {
        let exact = mk_coin(
            0x0001_0203_0405_0607,
            0x1122_3344,
            true,
            vec![0x51, OP_RETURN],
        );
        let raw = coin(&exact);
        assert_eq!(
            raw,
            [
                0, 1, 2, 3, 4, 5, 6, 7, 0x11, 0x22, 0x33, 0x44, 1, 0, 2, 0x51, OP_RETURN
            ]
        );
        for c in [
            exact,
            mk_coin(0, 1, false, vec![]),
            mk_coin(MAX_MONEY, MAX_HEIGHT, true, vec![0x51; MAX_SCRIPT_LEN]),
        ] {
            let enc = coin(&c);
            assert_eq!(enc.len(), COIN_HEADER_LEN + c.script.len());
            assert_eq!(parse_coin(&enc).ok(), Some(c));
        }
        for len in 0..raw.len() {
            assert!(is_corrupt(parse_coin(&raw[..len])));
        }
        assert!(is_corrupt(parse_coin(
            &[raw.as_slice(), &[0u8][..]].concat()
        )));
        assert!(is_corrupt(parse_coin(&vec![
            0;
            COIN_HEADER_LEN
                + MAX_SCRIPT_LEN
                + 1
        ])));
        for bad in [
            mk_coin(MAX_MONEY + 1, 1, false, vec![]),
            mk_coin(0, 0, false, vec![]),
            mk_coin(0, MAX_HEIGHT + 1, false, vec![]),
            mk_coin(0, 1, false, vec![OP_RETURN]),
            mk_coin(0, 1, false, vec![OP_RETURN, 0]),
            mk_coin(0, 1, false, vec![0x51; MAX_SCRIPT_LEN + 1]),
        ] {
            assert!(coin(&bad).is_empty());
        }
        let patches: &[fn(&mut Vec<u8>)] = &[
            |b: &mut Vec<u8>| b[0..8].copy_from_slice(&(MAX_MONEY + 1).to_be_bytes()),
            |b: &mut Vec<u8>| b[8..12].copy_from_slice(&0u32.to_be_bytes()),
            |b: &mut Vec<u8>| b[8..12].copy_from_slice(&(MAX_HEIGHT + 1).to_be_bytes()),
            |b: &mut Vec<u8>| b[12] = 2,
            |b: &mut Vec<u8>| b[13..15].copy_from_slice(&1u16.to_be_bytes()),
            |b: &mut Vec<u8>| b[13..15].copy_from_slice(&3u16.to_be_bytes()),
            |b: &mut Vec<u8>| {
                b[13..15].copy_from_slice(&((MAX_SCRIPT_LEN + 1) as u16).to_be_bytes())
            },
            |b: &mut Vec<u8>| b[15] = OP_RETURN,
        ];
        for patch in patches {
            let mut b = raw.clone();
            patch(&mut b);
            assert!(is_corrupt(parse_coin(&b)));
        }
    }

    #[test]
    fn changes_same_key_truncation_and_bounds() {
        assert_eq!((MAX_CHANGES, MAX_CHANGES_BYTES), (120_000, 300_000_000));
        let zero = 0u32.to_be_bytes();
        assert_eq!(changes(&[]), zero);
        assert_eq!(parse_changes(&zero).ok(), Some(vec![]));
        let (dup, intra) = (mk_key(0xaa, 0), mk_key(0xbb, 7));
        let c0 = mk_coin(50, 91_722, true, vec![0x51]);
        let list = vec![
            btc::Change {
                key: dup,
                before: Some(c0.clone()),
                after: None,
            },
            btc::Change {
                key: dup,
                before: None,
                after: Some(mk_coin(50, 91_842, true, vec![0x52, 0x53])),
            },
            btc::Change {
                key: intra,
                before: None,
                after: Some(mk_coin(0, 91_842, false, vec![])),
            },
            btc::Change {
                key: intra,
                before: Some(mk_coin(0, 91_842, false, vec![])),
                after: None,
            },
        ];
        let raw = changes(&list);
        assert_eq!(
            (&raw[..4], &raw[4..36], &raw[36..40], raw[40]),
            (
                &4u32.to_be_bytes()[..],
                &[0xaa; 32][..],
                &zero[..],
                TAG_SPEND
            )
        );
        assert_eq!(parse_changes(&raw).ok(), Some(list.clone()));
        for len in 0..raw.len() {
            assert!(is_corrupt(parse_changes(&raw[..len])));
        }
        for b in [zero.as_slice(), raw.as_slice()] {
            assert!(is_corrupt(parse_changes(&[b, &[0u8][..]].concat())));
        }
        for bad in [
            btc::Change {
                key: dup,
                before: None,
                after: None,
            },
            btc::Change {
                key: dup,
                before: Some(c0.clone()),
                after: Some(c0),
            },
            btc::Change {
                key: dup,
                before: None,
                after: Some(mk_coin(1, 0, false, vec![])),
            },
            btc::Change {
                key: dup,
                before: Some(mk_coin(1, 1, false, vec![OP_RETURN])),
                after: None,
            },
        ] {
            assert!(changes(&[bad]).is_empty());
        }
        for (idx, val) in [
            (4 + KEY_LEN, 2),
            (4 + KEY_LEN + 1 + COIN_HEADER_LEN, OP_RETURN),
        ] {
            let mut b = raw.clone();
            b[idx] = val;
            assert!(is_corrupt(parse_changes(&b)));
        }
        for count in [3u32, 5, (MAX_CHANGES + 1) as u32, u32::MAX] {
            let mut m = raw.clone();
            m[..4].copy_from_slice(&count.to_be_bytes());
            assert!(is_corrupt(parse_changes(&m)));
        }
        assert!(is_corrupt(parse_changes(
            &(MAX_CHANGES as u32).to_be_bytes()
        )));
        assert!(changes(&vec![list[2].clone(); MAX_CHANGES + 1]).is_empty());
        assert_eq!(
            encode_changes(&list, MAX_CHANGES, raw.len()).as_deref(),
            Some(raw.as_slice())
        );
        assert!(encode_changes(&list, MAX_CHANGES, raw.len() - 1).is_none());
        assert!(encode_changes(&[], MAX_CHANGES, CHANGES_HEADER_LEN - 1).is_none());
        assert_eq!(
            decode_changes(&raw, MAX_CHANGES, raw.len()).ok(),
            Some(list)
        );
        assert!(is_corrupt(decode_changes(&raw, MAX_CHANGES, raw.len() - 1)));
    }
}
