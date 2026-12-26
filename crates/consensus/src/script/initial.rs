use super::fragment::ScriptVersion;
use alloc::vec::Vec;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitialError {
    StackSize,
    PushSize,
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (forall|k: int|
            0 <= k && k < stack@.len()
            ==> #[trigger] stack@[k]@.len() <= 520
        ),
))]
fn items_ok(stack: &[Vec<u8>]) -> bool {
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i as int <= stack@.len(),
            forall|k: int| 0 <= k && k < i as int ==> #[trigger] stack@[k]@.len() <= 520,
        decreases stack@.len() - i,
    ))]
    while i < stack.len() {
        if !super::push::is_eval_push_size_ok(stack[i].len()) {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == if version == ScriptVersion::Tapscript && stack@.len() > 1000 {
            Err(InitialError::StackSize)
        } else if version != ScriptVersion::Base &&
            exists|k:int| 0 <= k < stack@.len() && #[trigger] stack@[k]@.len() > 520 {
            Err(InitialError::PushSize)
        } else { Ok(()) },
))]
pub fn check(version: ScriptVersion, stack: &[Vec<u8>]) -> Result<(), InitialError> {
    if matches!(version, ScriptVersion::Tapscript)
        && !super::stack_index::within_limit(stack.len(), 0)
    {
        return Err(InitialError::StackSize);
    }
    if !matches!(version, ScriptVersion::Base) && !items_ok(stack) {
        return Err(InitialError::PushSize);
    }
    Ok(())
}
