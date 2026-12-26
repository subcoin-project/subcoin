#[path = "sigscan.rs"]
mod sigscan;

use super::push::get_op;

pub use crate::cost::{
    CostError as SigOpError, MAX_BLOCK_SIGOPS_COST, MAX_PUBKEYS_PER_MULTISIG, WITNESS_SCALE_FACTOR,
};
pub use sigscan::scan_sigops as script_sigops;

const OP_PUSHDATA4: u8 = 0x4e;
#[cfg(test)]
const OP_RESERVED: u8 = 0x50;
#[cfg(test)]
const OP_1: u8 = 0x51;
const OP_16: u8 = 0x60;
const WITNESS_V0_KEYHASH_LEN: usize = 20;
const WITNESS_V0_SCRIPTHASH_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigOpFlags {
    LegacyOnly,
    P2sh,
    P2shWitness,
}

impl SigOpFlags {
    pub const fn p2sh(self) -> bool {
        matches!(self, Self::P2sh | Self::P2shWitness)
    }

    pub const fn witness(self) -> bool {
        matches!(self, Self::P2shWitness)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SigOpCost {
    cost: u64,
}

impl SigOpCost {
    pub const fn new() -> Self {
        Self { cost: 0 }
    }

    pub const fn cost(self) -> u64 {
        self.cost
    }

    pub fn add_scaled(&mut self, sigops: u64) -> Result<(), SigOpError> {
        self.cost = crate::cost::charge(self.cost, sigops, true)?;
        Ok(())
    }

    pub fn add_unscaled(&mut self, sigops: u64) -> Result<(), SigOpError> {
        self.cost = crate::cost::charge(self.cost, sigops, false)?;
        Ok(())
    }

    pub fn add_legacy_script(&mut self, script: &[u8]) -> Result<(), SigOpError> {
        self.add_scaled(script_sigops(script, false)?)
    }

    pub fn add_spent_input<Fp, Fw>(
        &mut self,
        prevout_spk: &[u8],
        script_sig: &[u8],
        witness_top: Option<&[u8]>,
        flags: SigOpFlags,
        is_p2sh: Fp,
        witness_program: Fw,
    ) -> Result<(), SigOpError>
    where
        Fp: Fn(&[u8]) -> bool,
        Fw: Fn(&[u8]) -> Option<(u8, &[u8])>,
    {
        let mut next = *self;
        if flags.p2sh() {
            next.add_scaled(p2sh_sigops(prevout_spk, script_sig, &is_p2sh)?)?;
        }
        if flags.witness() {
            let wit = witness_sigops(
                prevout_spk,
                script_sig,
                witness_top,
                &is_p2sh,
                &witness_program,
            )?;
            next.add_unscaled(wit)?;
        }
        *self = next;
        Ok(())
    }
}

fn last_push_only_data(script: &[u8]) -> Option<&[u8]> {
    let mut offset = 0usize;
    let mut last_data: &[u8] = &[];
    while offset < script.len() {
        let op = get_op(script, offset).ok()??;
        if op.opcode > OP_16 || op.next <= offset || op.next > script.len() {
            return None;
        }
        last_data = if op.opcode <= OP_PUSHDATA4 {
            op.data.unwrap_or(&[])
        } else {
            &[]
        };
        offset = op.next;
    }
    Some(last_data)
}

pub fn p2sh_sigops<Fp>(
    prevout_spk: &[u8],
    script_sig: &[u8],
    is_p2sh: Fp,
) -> Result<u64, SigOpError>
where
    Fp: Fn(&[u8]) -> bool,
{
    if !is_p2sh(prevout_spk) {
        return Ok(0);
    }
    last_push_only_data(script_sig).map_or(Ok(0), |redeem| script_sigops(redeem, true))
}

pub fn witness_sigops<Fp, Fw>(
    prevout_spk: &[u8],
    script_sig: &[u8],
    witness_top: Option<&[u8]>,
    is_p2sh: Fp,
    witness_program: Fw,
) -> Result<u64, SigOpError>
where
    Fp: Fn(&[u8]) -> bool,
    Fw: Fn(&[u8]) -> Option<(u8, &[u8])>,
{
    if let Some((ver, prog)) = witness_program(prevout_spk) {
        return witness_program_sigops(ver, prog, witness_top);
    }
    if !is_p2sh(prevout_spk) {
        return Ok(0);
    }
    let Some(redeem) = last_push_only_data(script_sig) else {
        return Ok(0);
    };
    witness_program(redeem).map_or(Ok(0), |(ver, prog)| {
        witness_program_sigops(ver, prog, witness_top)
    })
}

fn witness_program_sigops(
    ver: u8,
    prog: &[u8],
    witness_top: Option<&[u8]>,
) -> Result<u64, SigOpError> {
    if ver != 0 {
        return Ok(0);
    }
    match prog.len() {
        WITNESS_V0_KEYHASH_LEN => Ok(1),
        WITNESS_V0_SCRIPTHASH_LEN => witness_top.map_or(Ok(0), |s| script_sigops(s, true)),
        _ => Ok(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P2SH: [u8; 23] = [
        0xa9, 0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x87,
    ];
    fn is_p2sh(s: &[u8]) -> bool {
        s.len() == 23 && s[0] == 0xa9 && s[1] == 0x14 && s[22] == 0x87
    }
    fn wit_prog(s: &[u8]) -> Option<(u8, &[u8])> {
        if !(4..=42).contains(&s.len()) || usize::from(s[1]) + 2 != s.len() {
            return None;
        }
        let v = match s[0] {
            0x00 => 0,
            OP_1..=OP_16 => s[0] - OP_RESERVED,
            _ => return None,
        };
        Some((v, &s[2..]))
    }

    #[test]
    fn accurate_inaccurate_and_malformed() {
        assert_eq!(script_sigops(&[0xac, 0xad, 0xba, 0x01, 0xac], false), Ok(2));
        assert_eq!(script_sigops(&[0x51, 0xae, 0x60, 0xaf], true), Ok(17));
        assert_eq!(script_sigops(&[0x51, 0xae, 0x60, 0xaf], false), Ok(40));
        for s in [
            &[0xae][..],
            &[0x00, 0xae],
            &[0x4f, 0xae],
            &[0x50, 0xae],
            &[0x01, 0x03, 0xae],
        ] {
            assert_eq!(script_sigops(s, true), Ok(20));
        }
        assert_eq!(script_sigops(&[0xac, 0x03, 0x01, 0xac], false), Ok(1));
        assert_eq!(script_sigops(&[0x52, 0xae, 0x4c], true), Ok(2));
    }

    #[test]
    fn p2sh_and_witness_variants() {
        assert_eq!(p2sh_sigops(&[0x51], &[0x02, 0x52, 0xae], is_p2sh), Ok(0));
        assert_eq!(p2sh_sigops(&P2SH, &[0x02, 0x52, 0xae], is_p2sh), Ok(2));
        assert_eq!(
            p2sh_sigops(&P2SH, &[0x50, 0x02, 0x52, 0xae], is_p2sh),
            Ok(2)
        );
        for bad in [
            &[0u8; 0][..],
            &[0x02, 0x52, 0xae, 0x00],
            &[0x02, 0x52, 0xae, 0x50],
            &[0x02, 0x52, 0xae, 0x61],
            &[0x02, 0x52, 0xae, 0x02, 0x00],
        ] {
            assert_eq!(p2sh_sigops(&P2SH, bad, is_p2sh), Ok(0));
        }
        let (mut wpkh, mut wsh, mut tr, mut v2) = ([0u8; 22], [0u8; 34], [0u8; 34], [0u8; 22]);
        (wpkh[1], wsh[1], tr[0], tr[1], v2[0], v2[1]) = (20, 32, OP_1, 32, 0x52, 20);
        assert_eq!(
            witness_sigops(&wpkh, &[0x61], None, is_p2sh, wit_prog),
            Ok(1)
        );
        assert_eq!(witness_sigops(&wsh, &[], None, is_p2sh, wit_prog), Ok(0));
        assert_eq!(
            witness_sigops(&wsh, &[], Some(&[0x53, 0xae]), is_p2sh, wit_prog),
            Ok(3)
        );
        let (mut sh_wpkh, mut sh_wsh) = ([0u8; 23], [0u8; 35]);
        (sh_wpkh[0], sh_wpkh[2], sh_wsh[0], sh_wsh[2]) = (22, 20, 34, 32);
        assert_eq!(
            witness_sigops(&P2SH, &sh_wpkh, None, is_p2sh, wit_prog),
            Ok(1)
        );
        assert_eq!(
            witness_sigops(&P2SH, &sh_wsh, Some(&[0x52, 0xaf]), is_p2sh, wit_prog),
            Ok(2)
        );
        let mut non_push = [0u8; 24];
        non_push[..23].copy_from_slice(&sh_wpkh);
        non_push[23] = 0x61;
        assert_eq!(
            witness_sigops(&P2SH, &non_push, None, is_p2sh, wit_prog),
            Ok(0)
        );
        for z in [&tr[..], &[0x51, 0x02, 0x4e, 0x73], &v2, &[0x00, 0x02, 1, 2]] {
            assert_eq!(
                witness_sigops(z, &[], Some(&[0xac]), is_p2sh, wit_prog),
                Ok(0)
            );
        }
    }

    #[test]
    fn cost_flags_cap_and_overflow() {
        let mut wpkh = [0u8; 22];
        wpkh[1] = 20;
        let mut c = SigOpCost::new();
        assert_eq!(c.add_legacy_script(&[0x52, 0xae]), Ok(()));
        assert_eq!(
            c.add_spent_input(
                &P2SH,
                &[0x02, 0x52, 0xae],
                None,
                SigOpFlags::LegacyOnly,
                is_p2sh,
                wit_prog
            ),
            Ok(())
        );
        assert_eq!(c.cost(), 80);
        assert_eq!(
            c.add_spent_input(
                &P2SH,
                &[0x02, 0x52, 0xae],
                None,
                SigOpFlags::P2sh,
                is_p2sh,
                wit_prog
            ),
            Ok(())
        );
        assert_eq!(
            c.add_spent_input(&wpkh, &[], None, SigOpFlags::P2sh, is_p2sh, wit_prog),
            Ok(())
        );
        assert_eq!(c.cost(), 88);
        assert_eq!(
            c.add_spent_input(&wpkh, &[], None, SigOpFlags::P2shWitness, is_p2sh, wit_prog),
            Ok(())
        );
        assert_eq!(c.add_unscaled(MAX_BLOCK_SIGOPS_COST - 89), Ok(()));
        assert_eq!(c.add_unscaled(1), Err(SigOpError::BlockLimitExceeded));
        assert_eq!(c.add_scaled(u64::MAX), Err(SigOpError::Overflow));
        assert_eq!(c.add_unscaled(u64::MAX), Err(SigOpError::Overflow));
        assert_eq!(c.cost(), MAX_BLOCK_SIGOPS_COST);
    }
}
