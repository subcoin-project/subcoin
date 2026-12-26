use alloc::vec::Vec;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_spec(
    ensures
        final(stack)@.len() == old(stack)@.len() + 1,
        final(stack)@.drop_last() == old(stack)@,
        final(stack)@.last()@ == match byte { Some(b) => seq![b], None => seq![] },
))]
fn push_item(stack: &mut Vec<Vec<u8>>, byte: Option<u8>) {
    let mut item = Vec::with_capacity(usize::from(byte.is_some()));
    if let Some(value) = byte {
        item.push(value);
    }
    stack.push(item);
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result =>
    requires
        base < old(stack)@.len(),
    ensures
        if verify && !cond {
            !result && final(stack)@ == old(stack)@
        } else if verify {
            result && final(stack)@ == old(stack)@.take(base as int)
        } else {
            result
            && final(stack)@.len() == (base as int) + 1
            && final(stack)@.take(base as int) == old(stack)@.take(base as int)
            && (final(stack)@[base as int])@ == if cond { seq![1u8] } else { seq![] }
        },
))]
pub fn finish(stack: &mut Vec<Vec<u8>>, base: usize, cond: bool, verify: bool) -> bool {
    if verify && !cond {
        return false;
    }
    stack.truncate(base);
    if !verify {
        push_item(stack, if cond { Some(1) } else { None });
    }
    true
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn same(s: Seq<Vec<u8>>) -> bool {
        s[s.len() - 2]@ =~= s.last()@
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        if old(stack)@.len() < 2 {
            result == None && final(stack)@ == old(stack)@
        } else if verify && !same(old(stack)@) {
            result == Some(false) && final(stack)@ == old(stack)@
        } else if verify {
            result == Some(true) && final(stack)@ == old(stack)@.drop_last().drop_last()
        } else {
            result == Some(true)
            && final(stack)@.len() + 1 == old(stack)@.len()
            && final(stack)@.drop_last() == old(stack)@.drop_last().drop_last()
            && final(stack)@.last()@ == if same(old(stack)@) { seq![1u8] } else { seq![] }
        },
))]
pub fn equal(stack: &mut Vec<Vec<u8>>, verify: bool) -> Option<bool> {
    if stack.len() < 2 {
        return None;
    }
    let base = stack.len() - 2;
    let same = stack[base].as_slice() == stack[base + 1].as_slice();
    Some(finish(stack, base, same, verify))
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result =>
    ensures
        if op == 0x4f {
            result
            && final(stack)@.len() == old(stack)@.len() + 1
            && final(stack)@.drop_last() == old(stack)@
            && final(stack)@.last()@ == seq![0x81u8]
        } else if op >= 0x51 && op <= 0x60 {
            result
            && final(stack)@.len() == old(stack)@.len() + 1
            && final(stack)@.drop_last() == old(stack)@
            && final(stack)@.last()@ == seq![(op - 0x50u8) as u8]
        } else {
            !result && final(stack)@ == old(stack)@
        },
))]
pub fn push_integer(op: u8, stack: &mut Vec<Vec<u8>>) -> bool {
    let value = match op {
        0x4f => 0x81,
        0x51..=0x60 => op - 0x50,
        _ => return false,
    };
    push_item(stack, Some(value));
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        if old(stack)@.len() == 0 {
            result == None && final(stack)@ == old(stack)@
        } else if super::truth::truthy(old(stack)@.last()@) {
            result == Some(true) && final(stack)@ == old(stack)@.drop_last()
        } else {
            result == Some(false) && final(stack)@ == old(stack)@
        },
))]
pub fn verify(stack: &mut Vec<Vec<u8>>) -> Option<bool> {
    if stack.is_empty() {
        return None;
    }
    if !super::truth::cast_to_bool(stack[stack.len() - 1].as_slice()) {
        return Some(false);
    }
    stack.pop();
    Some(true)
}
