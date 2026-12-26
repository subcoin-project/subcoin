use crate::{Coin, Error};

use crate::OP_TRUE;

pub(crate) fn check(prev: &Coin, unlock: &[u8]) -> Result<(), Error> {
    if prev.script.as_slice() != [OP_TRUE] {
        return Err(Error::Unsupported("unsupported-script-pubkey"));
    }
    if !unlock.is_empty() {
        return Err(Error::Unsupported("unsupported-script-sig"));
    }
    Ok(())
}

pub(crate) fn coinbase_height(script: &[u8], height: u32) -> Result<(), Error> {
    let (buf, len) = encode_height(height);
    let Some(rest) = script.strip_prefix(&buf[..len]) else {
        return Err(Error::Invalid("bad-cb-height"));
    };
    match rest {
        [0x01, tag] if (0x42..=0x7f).contains(tag) => Ok(()),
        _ => Err(Error::Unsupported("unsupported-coinbase-script")),
    }
}

fn encode_height(height: u32) -> ([u8; 6], usize) {
    let mut buf = [0u8; 6];
    if height == 0 {
        return (buf, 1);
    }
    if height <= 16 {
        buf[0] = (OP_TRUE - 1) + height as u8;
        return (buf, 1);
    }
    let mut n = height;
    let mut len = 0usize;
    while n > 0 {
        buf[1 + len] = (n & 0xff) as u8;
        n >>= 8;
        len += 1;
    }
    if buf[len] & 0x80 != 0 {
        buf[1 + len] = 0x00;
        len += 1;
    }
    buf[0] = len as u8;
    (buf, 1 + len)
}
