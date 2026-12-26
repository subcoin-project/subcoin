use vstd::prelude::*;

verus! {

proof fn lemma_well_formed_valid(raw: &[u8])
    requires
        crate::codec::well_formed(raw),
    ensures
        crate::types::valid(&crate::codec::decoded(raw)),
        crate::coins::status(&crate::codec::decoded(raw)) != 1,
{
    let spend = crate::codec::le_u32_spec(raw, 1);
    let amt0 = crate::codec::le_u64_spec(raw, 6);
    let birth0 = crate::codec::le_u32_spec(raw, 14);
    let amt1 = crate::codec::le_u64_spec(raw, 20);
    let birth1 = crate::codec::le_u32_spec(raw, 28);
    assert(0 <= spend <= u32::MAX as int);
    assert(0 <= amt0 <= u64::MAX as int);
    assert(0 <= birth0 <= u32::MAX as int);
    assert(0 <= amt1 <= u64::MAX as int);
    assert(0 <= birth1 <= u32::MAX as int);
    let f = crate::codec::decoded(raw);
    assert(f.spend as int == spend);
    assert(f.slots[0] == crate::codec::slot_decoded(raw, 5));
    assert(f.slots[1] == crate::codec::slot_decoded(raw, 19));
    assert(f.slots[0].amount as int == amt0);
    assert(f.slots[0].birth as int == birth0);
    assert(f.slots[1].amount as int == amt1);
    assert(f.slots[1].birth as int == birth1);
}

proof fn lemma_decide_and_undo(raw: &[u8], out: &[u8; 65], restored: &[u8; 28])
    requires
        crate::verdict(raw, out),
        !crate::codec::well_formed(raw) ==> crate::output::encoded(raw, out, 1, 0, false, false),
        forall|i: int| 0 <= i < 28 ==>
            #[trigger] restored@[i] == if out@[29 + i] != 0u8 { out@[29 + i] } else { out@[1 + i] },
    ensures
        crate::codec::well_formed(raw) ==> (
            crate::coins::status(&crate::codec::decoded(raw)) != 1
            && out@[0] as int == crate::coins::status(&crate::codec::decoded(raw))
            && (forall|i: int| 0 <= i < 28 ==> #[trigger] restored@[i] == raw@[5 + i])
        ),
        (crate::codec::well_formed(raw) && crate::coins::status(&crate::codec::decoded(raw)) != 0) ==> (
            2u8 <= out@[0] && out@[0] <= 7u8
            && (forall|j: int| 1 <= j < 29 ==> #[trigger] out@[j] == raw@[j + 4])
            && (forall|j: int| 29 <= j < 65 ==> #[trigger] out@[j] == 0u8)
            && (forall|i: int| 0 <= i < 28 ==> #[trigger] restored@[i] == raw@[5 + i])
        ),
        out@[0] == 0u8 ==> (
            crate::codec::well_formed(raw)
            && crate::coins::status(&crate::codec::decoded(raw)) == 0
            && (forall|i: int| 0 <= i < 28 ==> #[trigger] restored@[i] == raw@[5 + i])
        ),
        !crate::codec::well_formed(raw) ==> (
            crate::output::encoded(raw, out, 1, 0, false, false)
            && out@[0] == 1u8
            && (forall|j: int| 1 <= j < 65 ==> #[trigger] out@[j] == 0u8)
            && (forall|i: int| 0 <= i < 28 ==> #[trigger] restored@[i] == 0u8)
        ),
        raw@.len() == 45 ==> (
            !crate::codec::well_formed(raw)
            && out@[0] == 1u8
            && (forall|j: int| 1 <= j < 65 ==> #[trigger] out@[j] == 0u8)
            && (forall|i: int| 0 <= i < 28 ==> #[trigger] restored@[i] == 0u8)
        ),
{
    if !crate::codec::well_formed(raw) {
        assert forall|i: int| 0 <= i < 28 implies #[trigger] restored@[i] == 0u8 by {
            assert(out@[1 + i] == 0u8);
            assert(out@[29 + i] == 0u8);
        }
    } else {
        lemma_well_formed_valid(raw);
        let f = crate::codec::decoded(raw);
        let st = crate::coins::status(&f);
        if st == 0 {
            let take0 = crate::coins::selected(&f, 0);
            let take1 = crate::coins::selected(&f, 1);
            assert forall|i: int| 0 <= i < 28 implies #[trigger] restored@[i] == raw@[5 + i] by {
                if i < 14 {
                    assert(out@[1 + i] == if take0 { 0u8 } else { raw@[5 + i] });
                    assert(out@[29 + i] == if take0 { raw@[5 + i] } else { 0u8 });
                } else {
                    assert(out@[1 + i] == if take1 { 0u8 } else { raw@[5 + i] });
                    assert(out@[29 + i] == if take1 { raw@[5 + i] } else { 0u8 });
                }
            }
        } else {
            assert(2 <= st <= 7);
            assert forall|i: int| 0 <= i < 28 implies #[trigger] restored@[i] == raw@[5 + i] by {
                assert(out@[1 + i] == raw@[5 + i]);
                assert(out@[29 + i] == 0u8);
            }
        }
    }
}

}

#[verus_spec(result =>
    ensures
        crate::verdict(raw, &result.0),
        crate::codec::well_formed(raw) ==> (
            crate::coins::status(&crate::codec::decoded(raw)) != 1
            && result.0@[0] as int == crate::coins::status(&crate::codec::decoded(raw))
            && (forall|i: int| 0 <= i < 28 ==> #[trigger] result.1@[i] == raw@[5 + i])
        ),
        (crate::codec::well_formed(raw) && crate::coins::status(&crate::codec::decoded(raw)) != 0) ==> (
            2u8 <= result.0@[0] && result.0@[0] <= 7u8
            && (forall|j: int| 1 <= j < 29 ==> #[trigger] result.0@[j] == raw@[j + 4])
            && (forall|j: int| 29 <= j < 65 ==> #[trigger] result.0@[j] == 0u8)
            && (forall|i: int| 0 <= i < 28 ==> #[trigger] result.1@[i] == raw@[5 + i])
        ),
        result.0@[0] == 0u8 ==> (
            crate::codec::well_formed(raw)
            && crate::coins::status(&crate::codec::decoded(raw)) == 0
            && (forall|i: int| 0 <= i < 28 ==> #[trigger] result.1@[i] == raw@[5 + i])
        ),
        !crate::codec::well_formed(raw) ==> (
            crate::output::encoded(raw, &result.0, 1, 0, false, false)
            && result.0@[0] == 1u8
            && (forall|j: int| 1 <= j < 65 ==> #[trigger] result.0@[j] == 0u8)
            && (forall|i: int| 0 <= i < 28 ==> #[trigger] result.1@[i] == 0u8)
        ),
        raw@.len() == 45 ==> (
            !crate::codec::well_formed(raw)
            && result.0@[0] == 1u8
            && (forall|j: int| 1 <= j < 65 ==> #[trigger] result.0@[j] == 0u8)
            && (forall|i: int| 0 <= i < 28 ==> #[trigger] result.1@[i] == 0u8)
        ),
)]
pub fn roundtrip(raw: &[u8]) -> ([u8; 65], [u8; 28]) {
    let out = crate::decide(raw);
    let restored = crate::undo(&out);
    proof! {
        reveal(crate::output::pick);
        lemma_decide_and_undo(raw, &out, &restored);
    }
    (out, restored)
}
