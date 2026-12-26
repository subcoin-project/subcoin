use crate::{Error, Hash, Header};

const GENESIS_TIME: u32 = 1_296_688_602;
const GENESIS_HASH: Hash = [
    0x06, 0x22, 0x6e, 0x46, 0x11, 0x1a, 0x0b, 0x59, 0xca, 0xaf, 0x12, 0x60, 0x43, 0xeb, 0x5b, 0xbf,
    0x28, 0xc3, 0x4f, 0x3a, 0x5e, 0x33, 0x2a, 0x1f, 0xc7, 0xb2, 0xb7, 0x3c, 0xf1, 0x88, 0x91, 0x0f,
];
const REGTEST_BITS: u32 = 0x207f_ffff;
const MAX_HEIGHT: u32 = 149;
const MAX_FUTURE_BLOCK_TIME: u64 = 2 * 60 * 60;
const MTP_WINDOW: usize = 11;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Context {
    height: u32,
    tip: Hash,
    times: [u32; MTP_WINDOW],
    len: u8,
}

impl Context {
    pub fn genesis() -> Self {
        let mut times = [0u32; MTP_WINDOW];
        times[0] = GENESIS_TIME;
        Self {
            height: 0,
            tip: GENESIS_HASH,
            times,
            len: 1,
        }
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn tip(&self) -> Hash {
        self.tip
    }

    pub fn mtp(&self) -> u32 {
        let len = self.len as usize;
        let mut window = self.times;
        let slice = &mut window[..len];
        slice.sort_unstable();
        slice[len / 2]
    }

    pub(crate) fn checked_next(&self, header: &Header, now: u64) -> Result<Self, Error> {
        if header.parent != self.tip {
            return Err(Error::Deferred("prev-blk-not-found"));
        }
        let Some(height) = self.height.checked_add(1) else {
            return Err(Error::Unsupported("height-outside-slice"));
        };
        if height > MAX_HEIGHT {
            return Err(Error::Unsupported("height-outside-slice"));
        }
        if header.bits != REGTEST_BITS {
            return Err(Error::Invalid("bad-diffbits"));
        }
        if header.time <= self.mtp() {
            return Err(Error::Invalid("time-too-old"));
        }
        if u64::from(header.time) > now.saturating_add(MAX_FUTURE_BLOCK_TIME) {
            return Err(Error::Deferred("time-too-new"));
        }
        // All three buried version checks start at height 1 on default v31 regtest.
        if header.version < 4 {
            return Err(Error::Invalid("bad-version"));
        }
        let mut times = self.times;
        let len = self.len as usize;
        let next_len = if len < MTP_WINDOW {
            times[len] = header.time;
            (len + 1) as u8
        } else {
            times.copy_within(1..MTP_WINDOW, 0);
            times[MTP_WINDOW - 1] = header.time;
            MTP_WINDOW as u8
        };
        Ok(Self {
            height,
            tip: header.hash,
            times,
            len: next_len,
        })
    }
}
