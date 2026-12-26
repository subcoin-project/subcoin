#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {

#[verifier::opaque]
pub open spec fn pick(r: u8, u: u8) -> u8 {
    if u != 0 { u } else { r }
}


pub open spec fn le_u64(
    b0: u8,
    b1: u8,
    b2: u8,
    b3: u8,
    b4: u8,
    b5: u8,
    b6: u8,
    b7: u8,
) -> int {
    b0 as int
        + b1 as int * 0x100
        + b2 as int * 0x1_0000
        + b3 as int * 0x100_0000
        + b4 as int * 0x1_0000_0000
        + b5 as int * 0x100_0000_0000
        + b6 as int * 0x1_0000_0000_0000
        + b7 as int * 0x100_0000_0000_0000
}

pub open spec fn encoded(
    raw: &[u8],
    out: &[u8; 65],
    status: u8,
    fee: u64,
    take0: bool,
    take1: bool,
) -> bool {
    out@[0] == status
        && (if status == 1 {
            forall|j: int| 1 <= j < 65 ==> out@[j] == 0u8
        } else if status == 0 {
            (forall|j: int| 1 <= j < 15 ==> out@[j] == if take0 { 0u8 } else { raw@[j + 4] })
                && (forall|j: int| 15 <= j < 29 ==> out@[j] == if take1 { 0u8 } else { raw@[j + 4] })
                && (forall|j: int| 29 <= j < 43 ==> out@[j] == if take0 { raw@[j - 24] } else { 0u8 })
                && (forall|j: int| 43 <= j < 57 ==> out@[j] == if take1 { raw@[j - 24] } else { 0u8 })
                && le_u64(
                    out@[57],
                    out@[58],
                    out@[59],
                    out@[60],
                    out@[61],
                    out@[62],
                    out@[63],
                    out@[64],
                ) == fee as int
        } else {
            (forall|j: int| 1 <= j < 29 ==> out@[j] == raw@[j + 4])
                && (forall|j: int| 29 <= j < 65 ==> out@[j] == 0u8)
        })
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result@[0] as int + result@[1] as int * 256 == v as int,
))]
fn u16_le(v: u16) -> [u8; 2] {
    [(v % 256) as u8, (v / 256) as u8]
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result@[0] as int
            + result@[1] as int * 0x100
            + result@[2] as int * 0x1_0000
            + result@[3] as int * 0x100_0000 == v as int,
))]
fn u32_le(v: u32) -> [u8; 4] {
    let lo = u16_le((v % 0x1_0000) as u16);
    let hi = u16_le((v / 0x1_0000) as u16);
    [lo[0], lo[1], hi[0], hi[1]]
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        le_u64(
            result@[0],
            result@[1],
            result@[2],
            result@[3],
            result@[4],
            result@[5],
            result@[6],
            result@[7],
        ) == fee as int,
))]
fn fee_bytes(fee: u64) -> [u8; 8] {
    let lo = u32_le((fee % 0x1_0000_0000) as u32);
    let hi = u32_le((fee / 0x1_0000_0000) as u32);
    [lo[0], lo[1], lo[2], lo[3], hi[0], hi[1], hi[2], hi[3]]
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        offset as int + 14 <= raw.len() as int,
    ensures
        forall|i: int| 0 <= i < 14 ==> result@[i] == if keep { raw@[offset as int + i] } else { 0u8 },
))]
fn slot_bytes(raw: &[u8], offset: usize, keep: bool) -> [u8; 14] {
    if keep {
        [
            raw[offset],
            raw[offset + 1],
            raw[offset + 2],
            raw[offset + 3],
            raw[offset + 4],
            raw[offset + 5],
            raw[offset + 6],
            raw[offset + 7],
            raw[offset + 8],
            raw[offset + 9],
            raw[offset + 10],
            raw[offset + 11],
            raw[offset + 12],
            raw[offset + 13],
        ]
    } else {
        [0u8; 14]
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result@[0] == status,
        forall|j: int| 1 <= j < 15 ==> result@[j] == r0@[j - 1],
        forall|j: int| 15 <= j < 29 ==> result@[j] == r1@[j - 15],
        forall|j: int| 29 <= j < 43 ==> result@[j] == u0@[j - 29],
        forall|j: int| 43 <= j < 57 ==> result@[j] == u1@[j - 43],
        forall|j: int| 57 <= j < 65 ==> result@[j] == fb@[j - 57],
))]
fn assemble(
    status: u8,
    r0: &[u8; 14],
    r1: &[u8; 14],
    u0: &[u8; 14],
    u1: &[u8; 14],
    fb: &[u8; 8],
) -> [u8; 65] {
    [
        status, r0[0], r0[1], r0[2], r0[3], r0[4], r0[5], r0[6], r0[7], r0[8], r0[9], r0[10],
        r0[11], r0[12], r0[13], r1[0], r1[1], r1[2], r1[3], r1[4], r1[5], r1[6], r1[7], r1[8],
        r1[9], r1[10], r1[11], r1[12], r1[13], u0[0], u0[1], u0[2], u0[3], u0[4], u0[5], u0[6],
        u0[7], u0[8], u0[9], u0[10], u0[11], u0[12], u0[13], u1[0], u1[1], u1[2], u1[3], u1[4],
        u1[5], u1[6], u1[7], u1[8], u1[9], u1[10], u1[11], u1[12], u1[13], fb[0], fb[1], fb[2],
        fb[3], fb[4], fb[5], fb[6], fb[7],
    ]
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == pick(res_byte, undo_byte),
))]
fn pick_byte(res_byte: u8, undo_byte: u8) -> u8 {
    #[cfg(verus_keep_ghost)]
    proof! { reveal(pick); }
    if undo_byte != 0 { undo_byte } else { res_byte }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        status <= 7,
        status != 1 ==> raw.len() == 44,
    ensures
        encoded(raw, &result, status, fee, take0, take1),
        status == 0 ==> le_u64(
            result@[57],
            result@[58],
            result@[59],
            result@[60],
            result@[61],
            result@[62],
            result@[63],
            result@[64],
        ) == fee as int,
))]
pub fn encode(raw: &[u8], status: u8, fee: u64, take0: bool, take1: bool) -> [u8; 65] {
    if status == 1 {
        let z14 = [0u8; 14];
        let z8 = [0u8; 8];
        assemble(1, &z14, &z14, &z14, &z14, &z8)
    } else if status == 0 {
        let r0 = slot_bytes(raw, 5, !take0);
        let r1 = slot_bytes(raw, 19, !take1);
        let u0 = slot_bytes(raw, 5, take0);
        let u1 = slot_bytes(raw, 19, take1);
        let fb = fee_bytes(fee);
        assemble(0, &r0, &r1, &u0, &u1, &fb)
    } else {
        let r0 = slot_bytes(raw, 5, true);
        let r1 = slot_bytes(raw, 19, true);
        let z14 = [0u8; 14];
        let z8 = [0u8; 8];
        assemble(status, &r0, &r1, &z14, &z14, &z8)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        forall|i: int| 0 <= i < 28 ==>
            result@[i] == pick(out@[1 + i], out@[29 + i]),
))]
pub fn undo(out: &[u8; 65]) -> [u8; 28] {
    [
        pick_byte(out[1], out[29]),
        pick_byte(out[2], out[30]),
        pick_byte(out[3], out[31]),
        pick_byte(out[4], out[32]),
        pick_byte(out[5], out[33]),
        pick_byte(out[6], out[34]),
        pick_byte(out[7], out[35]),
        pick_byte(out[8], out[36]),
        pick_byte(out[9], out[37]),
        pick_byte(out[10], out[38]),
        pick_byte(out[11], out[39]),
        pick_byte(out[12], out[40]),
        pick_byte(out[13], out[41]),
        pick_byte(out[14], out[42]),
        pick_byte(out[15], out[43]),
        pick_byte(out[16], out[44]),
        pick_byte(out[17], out[45]),
        pick_byte(out[18], out[46]),
        pick_byte(out[19], out[47]),
        pick_byte(out[20], out[48]),
        pick_byte(out[21], out[49]),
        pick_byte(out[22], out[50]),
        pick_byte(out[23], out[51]),
        pick_byte(out[24], out[52]),
        pick_byte(out[25], out[53]),
        pick_byte(out[26], out[54]),
        pick_byte(out[27], out[55]),
        pick_byte(out[28], out[56]),
    ]
}
