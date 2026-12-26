use std::collections::BTreeMap;
use std::error::Error;

const EXEC_FNS: [(&str, &str); 16] = [
    ("read_u16", "codec::read_u16"),
    ("read_u32", "codec::read_u32"),
    ("read_u64", "codec::read_u64"),
    ("decode_slot", "codec::decode_slot"),
    ("decode", "codec::decode"),
    ("spend", "coins::spend"),
    ("u16_le", "output::u16_le"),
    ("u32_le", "output::u32_le"),
    ("fee_bytes", "output::fee_bytes"),
    ("slot_bytes", "output::slot_bytes"),
    ("assemble", "output::assemble"),
    ("pick_byte", "output::pick_byte"),
    ("encode", "output::encode"),
    ("undo", "output::undo"),
    ("mature", "tx::mature"),
    ("decide", "decide"),
];

const ALLOWED_EXTRAS: [&str; 19] = [
    "codec::le_u16_spec",
    "codec::le_u32_spec",
    "codec::le_u64_spec",
    "codec::slot_well_formed",
    "codec::slot_decoded",
    "codec::well_formed",
    "codec::decoded",
    "coins::selected",
    "coins::sum",
    "coins::status",
    "coins::fee",
    "output::pick",
    "output::le_u64",
    "output::encoded",
    "types::valid",
    "verdict",
    "ledger::roundtrip",
    "ledger::lemma_decide_and_undo",
    "ledger::lemma_well_formed_valid",
];

pub(super) fn compare(native: &str, verified: &str) -> Result<(), Box<dyn Error>> {
    let (native_fns, verified_fns) = (parse_fns(native)?, parse_fns(verified)?);
    if let Some(n) = native_fns
        .keys()
        .copied()
        .find(|&n| !EXEC_FNS.iter().any(|&(s, _)| s == n))
    {
        return Err(format!("unexpected native fn: {n}").into());
    }
    if let Some(n) = verified_fns
        .keys()
        .copied()
        .find(|&n| !EXEC_FNS.iter().any(|&(_, q)| q == n) && !ALLOWED_EXTRAS.contains(&n))
    {
        return Err(format!("unexpected verified fn: {n}").into());
    }
    for &(short, full) in &EXEC_FNS {
        let nat = native_fns
            .get(short)
            .ok_or_else(|| format!("missing native fn: {short}"))?;
        let ver = verified_fns
            .get(full)
            .ok_or_else(|| format!("missing verified fn: {full}"))?;
        let norm = normalize_native(nat);
        if norm != *ver {
            return Err(first_diff(short, full, &norm, ver).into());
        }
    }
    Ok(())
}

/// Verifies strict 1-to-1 lockstep MIR equality between plain `rustc` and
/// `verus --compile` across all executable functions in the 67-file native
/// `leaves` crate (including `drive::run_loop`), with reverse-inventory checking
/// of every remaining verified-only function.
///
/// Normalization is strictly one-way (verified -> native) outside string literals:
/// - Inside `"..."` string literals: compared byte-for-byte verbatim.
/// - Outside string literals: allows only `copy _` / `copy (` (native) matching
///   `move _` / `move (` (verified, from `#[cfg_attr(not(verus_keep_ghost), derive(Copy))]`),
///   fixed `core::`/`alloc::`/`std::` standard-library prefixes, and module prefixes
///   explicitly referenced in the matched function's own pinned source module.
/// - Native crate-local qualifiers are NEVER stripped, preventing `a::f` == `b::f` collapse.
/// - Every verified match is consumed 1-to-1; every unconsumed verified function must be
///   an erased Verus ghost/spec/proof stub (`explicit panic`, `not implemented`, `arrow_*`
///   datatype projector, or ghost-only spec enum variant constructor).
pub(super) fn compare_native(
    native: &str,
    verified: &str,
    mod_imports: &BTreeMap<String, Vec<String>>,
) -> Result<usize, Box<dyn Error>> {
    const STD_PREFIXES: &[&str] = &[
        "core::cmp::Ordering::",
        "core::result::",
        "core::option::",
        "core::fmt::",
        "core::ops::",
        "core::cmp::",
        "core::convert::",
        "core::slice::",
        "core::mem::",
        "core::iter::",
        "core::marker::",
        "core::num::",
        "core::ptr::",
        "core::hint::",
        "core::array::",
        "core::clone::",
        "core::default::",
        "std::cmp::",
        "alloc::vec::",
        "alloc::boxed::",
        "alloc::slice::",
    ];
    const GHOST_ENUM_CONSTRUCTORS: &[&str] = &[
        "prune_history::Step::Prune",
        "fetch::SpecFetchAction::PushData",
        "fetch::SpecFetchAction::Active",
        "advance::SpecAdvanceAction::PushData",
        "advance::SpecAdvanceAction::Active",
    ];
    const GHOST_ARROW_PROJECTORS: &[&str] = &[
        "prune_history::<impl at verification/verus/../../crates/chainstate/src/prune_history.rs:38:1: 38:20>::arrow_0",
        "prune_history::<impl at verification/verus/../../crates/chainstate/src/prune_history.rs:38:1: 38:20>::arrow_Prune_0",
        "fetch::<impl at verification/verus/../../crates/consensus/src/script/fetch.rs:30:1: 30:25>::arrow_PushData_0",
        "fetch::<impl at verification/verus/../../crates/consensus/src/script/fetch.rs:30:1: 30:25>::arrow_Active_0",
        "advance::<impl at verification/verus/../../crates/consensus/src/script/advance.rs:37:1: 37:27>::arrow_popped_operand",
        "advance::<impl at verification/verus/../../crates/consensus/src/script/advance.rs:37:1: 37:27>::arrow_PushData_0",
        "advance::<impl at verification/verus/../../crates/consensus/src/script/advance.rs:37:1: 37:27>::arrow_Conditional_popped_operand",
        "advance::<impl at verification/verus/../../crates/consensus/src/script/advance.rs:37:1: 37:27>::arrow_Active_0",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_rs",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_key",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_hash_type",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_preimage",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_digest",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_succeeded",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_Called_rs",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_Called_key",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_Called_hash_type",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_Called_preimage",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_Called_digest",
        "checksig_binding::<impl at verification/verus/checksig_binding.rs:33:1: 34:27>::arrow_Called_succeeded",
    ];

    let (native_fns, verified_fns) = (parse_fns_vec(native)?, parse_fns_vec(verified)?);
    let verified_names: std::collections::BTreeSet<&str> =
        verified_fns.iter().map(|(k, _)| *k).collect();
    let mut consumed = vec![false; verified_fns.len()];
    let mut matched = 0usize;
    let mut saw_run_loop = false;
    let mut saw_money = false;

    for (nk, nb) in &native_fns {
        let is_cfg_derive = nk.contains("::<impl at ")
            && matches!(
                nk.rsplit("::").next(),
                Some(
                    "fmt"
                        | "eq"
                        | "ne"
                        | "assert_fields_are_eq"
                        | "clone"
                        | "cmp"
                        | "partial_cmp"
                        | "hash"
                )
            )
            && !verified_names.contains(nk);
        if is_cfg_derive {
            continue;
        }
        // Bind each native function to its verified qualified name by NAME ONLY before
        // inspecting bodies, excluding Verus-erased spec/proof stubs. Fail closed if
        // more than one distinct verified qualified name matches (prevents cross-module swaps).
        let mut distinct_names = std::collections::BTreeSet::new();
        let mut cand_indices = Vec::new();
        for (vi, (vk, vb)) in verified_fns.iter().enumerate() {
            if consumed[vi] || is_verus_erased_stub(vb) {
                continue;
            }
            let name_ok = *vk == *nk
                || (!vk.contains("<impl ")
                    && vk.ends_with(&format!("::{nk}"))
                    && vk.matches("::").count() == nk.matches("::").count() + 1);
            if name_ok {
                distinct_names.insert(*vk);
                cand_indices.push(vi);
            }
        }
        if distinct_names.len() != 1 {
            return Err(format!(
                "ambiguous or missing verified binding for native fn {nk}: {distinct_names:?}"
            )
            .into());
        }
        let mut hit = None;
        for vi in cand_indices {
            let (vk, vb) = &verified_fns[vi];
            let own_mod = vk.split("::").next().unwrap_or("");
            let extra = mod_imports.get(own_mod).map(Vec::as_slice).unwrap_or(&[]);
            if lockstep_mir_eq(nb, vb, STD_PREFIXES, extra) {
                hit = Some(vi);
                break;
            }
        }
        let Some(vi) = hit else {
            return Err(format!("native MIR mismatch for fn: {nk}").into());
        };
        consumed[vi] = true;
        if *nk == "run_loop" || nk.ends_with("::run_loop") {
            saw_run_loop = true;
        }
        if *nk == "in_money_range" || nk.ends_with("::in_money_range") {
            saw_money = true;
        }
        matched += 1;
    }

    // Reverse inventory check: every unconsumed verified function must be an erased
    // Verus spec/proof stub, a pinned ghost projector with verified MIR shape, or a
    // pinned ghost enum constructor.
    for (vi, (vk, vb)) in verified_fns.iter().enumerate() {
        if consumed[vi] {
            continue;
        }
        if is_verus_erased_stub(vb)
            || (GHOST_ARROW_PROJECTORS.contains(vk) && is_verus_arrow_projector(vb))
            || (GHOST_ENUM_CONSTRUCTORS.contains(vk) && is_single_block_enum_ctor(vk, vb))
        {
            continue;
        }
        return Err(format!("unexpected unconsumed verified fn: {vk}").into());
    }

    if !saw_run_loop || !saw_money {
        return Err("native MIR check missed required run_loop or in_money_range".into());
    }
    Ok(matched)
}

fn is_verus_arrow_projector(body: &str) -> bool {
    // Strictly validate every basic-block statement and terminator of a Verus-generated
    // datatype projector: require a genuine `vstd::prelude::is_variant::<...>` call,
    // permit ONLY local (`_N`) targets (forbidding any deref write `(*_...) =`), and
    // permit ONLY projector assignments (`&_1`, `const "..."`, `[move _M]`, `(_1 as ...)`,
    // `move _M`/`copy _M`), Verus/panic calls, `switchInt`, `goto`, `return;`, `unreachable;`.
    let mut has_is_variant_call = false;
    let mut in_bb = false;
    for raw in body.lines() {
        let s = raw.trim();
        if s.starts_with("bb") && s.ends_with(": {") {
            in_bb = true;
            continue;
        }
        if !in_bb {
            continue;
        }
        if s == "}" {
            in_bb = false;
            continue;
        }
        if s == "return;"
            || s == "unreachable;"
            || (s.starts_with("goto -> bb") && s.ends_with(';'))
            || (s.starts_with("switchInt(") && s.ends_with(';'))
        {
            continue;
        }
        let Some((lhs, rhs)) = s.split_once(" = ") else {
            return false;
        };
        // LHS must be a plain local `_N` (never a deref like `(*_1)` or field write).
        let lhs_ok = lhs.starts_with('_') && lhs[1..].bytes().all(|b| b.is_ascii_digit());
        if !lhs_ok {
            return false;
        }
        let is_call = rhs.contains("-> [return:") || rhs.contains("-> unwind");
        if is_call {
            if rhs.starts_with("vstd::prelude::is_variant::<") {
                has_is_variant_call = true;
            } else if rhs.starts_with("vstd::pervasive::unreached(")
                || rhs.starts_with("core::panicking::panic(")
                || rhs.starts_with("vstd::prelude::")
            {
                // Allowed Verus ghost/panic helper call.
            } else {
                return false;
            }
        } else {
            let pure_ok = rhs == "&_1;"
                || (rhs.starts_with("const \"") && rhs.ends_with("\";"))
                || (rhs.starts_with("[move _") && rhs.ends_with("];"))
                || (rhs.starts_with("[copy _") && rhs.ends_with("];"))
                || (rhs.starts_with("move ((_1 as ") && rhs.ends_with(");"))
                || (rhs.starts_with("copy ((_1 as ") && rhs.ends_with(");"))
                || (rhs.starts_with("((_1 as ") && rhs.ends_with(");"))
                || (rhs.starts_with("move _") && rhs.ends_with(';'))
                || (rhs.starts_with("copy _") && rhs.ends_with(';'))
                || (rhs.starts_with("&_") && rhs.ends_with(';'))
                || (rhs.starts_with("discriminant(") && rhs.ends_with(';'))
                || rhs == "const ();";
            if !pure_ok {
                return false;
            }
        }
    }
    has_is_variant_call
}

fn is_single_block_enum_ctor(vk: &str, body: &str) -> bool {
    if body.contains("bb1:") {
        return false;
    }
    let mut in_bb0 = false;
    let mut stmts = Vec::new();
    for line in body.lines() {
        let s = line.trim();
        if s == "bb0: {" {
            in_bb0 = true;
            continue;
        }
        if in_bb0 {
            if s == "}" {
                break;
            }
            stmts.push(s);
        }
    }
    // Single-block enum constructor: `_0 = <vk>(...);` followed only by `return;`.
    let want_prefix = format!("_0 = {vk}(");
    stmts.len() == 2 && stmts[0].starts_with(&want_prefix) && stmts[1] == "return;"
}

fn is_verus_erased_stub(body: &str) -> bool {
    if body.contains("bb1:") {
        return false;
    }
    let mut in_bb0 = false;
    let mut stmts = Vec::new();
    for line in body.lines() {
        let s = line.trim();
        if s == "bb0: {" {
            in_bb0 = true;
            continue;
        }
        if in_bb0 {
            if s == "}" {
                break;
            }
            stmts.push(s);
        }
    }
    !stmts.is_empty()
        && stmts.iter().all(|st| {
            st.contains("core::panicking::panic(const \"explicit panic\")")
                || st.contains("core::panicking::panic(const \"not implemented\")")
        })
}

fn token_boundary_before(bytes: &[u8], idx: usize) -> bool {
    idx == 0 || {
        let prev = bytes[idx - 1];
        !(prev.is_ascii_alphanumeric() || prev == b'_' || prev == b':')
    }
}

fn lockstep_mir_eq(nb: &str, vb: &str, std_prefixes: &[&str], mod_prefixes: &[String]) -> bool {
    let (n, v) = (nb.as_bytes(), vb.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    let mut in_str = false;
    while i < n.len() && j < v.len() {
        if in_str {
            if n[i] != v[j] {
                return false;
            }
            if n[i] == b'\\' && i + 1 < n.len() && j + 1 < v.len() {
                if n[i + 1] != v[j + 1] {
                    return false;
                }
                i += 2;
                j += 2;
                continue;
            }
            if n[i] == b'"' {
                in_str = false;
            }
            i += 1;
            j += 1;
            continue;
        }
        if n[i] == b'"' && v[j] == b'"' {
            in_str = true;
            i += 1;
            j += 1;
            continue;
        }
        if token_boundary_before(n, i) && token_boundary_before(v, j) {
            if (nb[i..].starts_with("copy _") && vb[j..].starts_with("move _"))
                || (nb[i..].starts_with("copy (") && vb[j..].starts_with("move ("))
            {
                i += 5;
                j += 5;
                continue;
            }
            // Allow exact compiler-trimmed `core::array::` -> `array::` and `std::` -> `core::`.
            if nb[i..].starts_with("array::") && vb[j..].starts_with("core::array::") {
                j += 6;
                continue;
            }
            if nb[i..].starts_with("std::") && vb[j..].starts_with("core::") {
                i += 5;
                j += 6;
                continue;
            }
            let mut skipped = false;
            for pref in std_prefixes {
                if vb[j..].starts_with(pref) && !nb[i..].starts_with(pref) {
                    j += pref.len();
                    skipped = true;
                    break;
                }
            }
            if skipped {
                continue;
            }
            // Forbid skipping a module prefix on `vb` if `nb[i..]` is already
            // lowercase-module-qualified (e.g. `a::check` must NEVER match `b::a::check`).
            let nb_mod_qualified = n[i..].first().is_some_and(u8::is_ascii_lowercase) && {
                let id_len = n[i..]
                    .iter()
                    .take_while(|&&b| b.is_ascii_alphanumeric() || b == b'_')
                    .count();
                nb[i + id_len..].starts_with("::")
            };
            if !nb_mod_qualified {
                for pref in mod_prefixes {
                    if vb[j..].starts_with(pref.as_str()) && !nb[i..].starts_with(pref.as_str()) {
                        j += pref.len();
                        skipped = true;
                        break;
                    }
                }
            }
            if skipped {
                continue;
            }
        }
        if n[i] == v[j] {
            i += 1;
            j += 1;
            continue;
        }
        return false;
    }
    i == n.len() && j == v.len() && !in_str
}

fn parse_fns_vec(mir: &str) -> Result<Vec<(&str, String)>, Box<dyn Error>> {
    let (mut fns, mut cur) = (Vec::new(), None::<(&str, String)>);
    for line in mir.lines() {
        if let Some((name, mut body)) = cur.take() {
            if line.starts_with("fn ") {
                return Err(format!("unclosed fn: {name}").into());
            }
            body.push('\n');
            body.push_str(line);
            if line == "}" {
                fns.push((name, body));
            } else {
                cur = Some((name, body));
            }
        } else if let Some(rest) = line.strip_prefix("fn ") {
            let (name, sig) = rest
                .split_once('(')
                .ok_or_else(|| format!("bad fn header: {line}"))?;
            cur = Some((name, format!("({sig}")));
        }
    }
    if let Some((name, _)) = cur {
        return Err(format!("unclosed fn: {name}").into());
    }
    Ok(fns)
}

fn parse_fns(mir: &str) -> Result<BTreeMap<&str, String>, Box<dyn Error>> {
    let (mut fns, mut cur) = (BTreeMap::new(), None::<(&str, String)>);
    for line in mir.lines() {
        if let Some((name, mut body)) = cur.take() {
            if line.starts_with("fn ") {
                return Err(format!("unclosed fn: {name}").into());
            }
            body.push('\n');
            body.push_str(line);
            if line == "}" {
                if fns.insert(name, body).is_some() {
                    return Err(format!("duplicate fn: {name}").into());
                }
            } else {
                cur = Some((name, body));
            }
        } else if let Some(rest) = line.strip_prefix("fn ") {
            let (name, sig) = rest
                .split_once('(')
                .ok_or_else(|| format!("bad fn header: {line}"))?;
            cur = Some((name, format!("({sig}")));
        }
    }
    if let Some((name, _)) = cur {
        return Err(format!("unclosed fn: {name}").into());
    }
    Ok(fns)
}

fn normalize_native(s: &str) -> String {
    let (bytes, is_id) = (s.as_bytes(), |b: u8| b.is_ascii_alphanumeric() || b == b'_');
    let (mut out, mut i, mut last) = (String::with_capacity(s.len()), 0, 0);
    while i < bytes.len() {
        if !is_id(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && is_id(bytes[i]) {
            i += 1;
        }
        let (ident, before) = (&s[start..i], &s[..start]);
        let repl = match ident {
            "Frame" if !before.ends_with("::") => Some("types::Frame"),
            "Slot" if !before.ends_with("::") => Some("types::Slot"),
            "Option" if !before.ends_with("::") => Some("core::option::Option"),
            _ if before.ends_with(" = ") && bytes.get(i) == Some(&b'(') => EXEC_FNS
                .iter()
                .find_map(|&(k, v)| (k == ident).then_some(v)),
            _ => None,
        };
        if let Some(q) = repl {
            out.push_str(&s[last..start]);
            out.push_str(q);
            last = i;
        }
    }
    out.push_str(&s[last..]);
    out.replace(" as Try>", " as core::ops::Try>")
        .replace(" as FromResidual<", " as core::ops::FromResidual<")
}

fn first_diff(short: &str, full: &str, got: &str, want: &str) -> String {
    let (mut a, mut b, mut n) = (got.lines(), want.lines(), 1usize);
    loop {
        match (a.next(), b.next()) {
            (Some(x), Some(y)) if x == y => n += 1,
            (x, y) => return format!("MIR mismatch in {short} ({full}) line {n}: {x:?} != {y:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_normalized_and_rejects_bad_mir() {
        let (mut nat, mut ver) = (String::new(), String::new());
        let dn = "(_1: &[u8]) -> Option<Frame> {\n    _2 = decode_slot(_1);\n    _3 = <Option<Slot> as Try>::branch(_2);\n    _0 = <Option<Frame> as FromResidual<Option<u8>>>::from_residual(_3);\n    _4 = types::Frame;\n}\n";
        let dv = "(_1: &[u8]) -> core::option::Option<types::Frame> {\n    _2 = codec::decode_slot(_1);\n    _3 = <core::option::Option<types::Slot> as core::ops::Try>::branch(_2);\n    _0 = <core::option::Option<types::Frame> as core::ops::FromResidual<core::option::Option<u8>>>::from_residual(_3);\n    _4 = types::Frame;\n}\n";
        let leaf = "() -> u8 {\n    _0 = Add(const 1_u8, const 2_u8);\n}\n";
        for &(s, q) in &EXEC_FNS {
            let (nb, vb) = if s == "decode" {
                (dn, dv)
            } else {
                (leaf, leaf)
            };
            nat.extend(["fn ", s, nb]);
            ver.extend(["fn ", q, vb]);
        }
        ver.push_str("fn verdict(_1: &[u8]) -> bool {\n    _0 = const true;\n}\n");
        assert!(compare(&nat, &ver).is_ok());
        assert!(compare(&nat.replacen("Add(", "Sub(", 1), &ver).is_err());
        assert!(compare(&nat, &format!("{ver}fn ghost::extra() {{\n}}\n")).is_err());
        assert!(compare(&format!("{nat}fn extra() {{\n}}\n"), &ver).is_err());
        assert!(compare(&format!("{nat}fn decide() {{\n}}\n"), &ver).is_err());
        assert!(compare(nat.rsplit_once("fn decide").unwrap().0, &ver).is_err());
        assert!(
            compare(
                &nat.replacen("_4 = types::Frame;", "_4 = Bar;", 1),
                &ver.replacen("_4 = types::Frame;", "_4 = types::Bar;", 1)
            )
            .is_err()
        );
        assert!(compare(&format!("{nat}fn decide() {{\n"), &ver).is_err());
    }

    #[test]
    fn native_lockstep_rejects_path_collapse_literal_mutation_swap_and_extra_exec() {
        let mut imports = BTreeMap::new();
        imports.insert("drive".to_owned(), vec!["drive::".to_owned()]);
        imports.insert("money".to_owned(), vec!["money::".to_owned()]);
        imports.insert("m1".to_owned(), vec!["m1::".to_owned()]);
        imports.insert("m2".to_owned(), vec!["m2::".to_owned()]);

        let nat = "\
fn run_loop() -> () {\n    _0 = a::check(const \"a::x\");\n}\n\
fn in_money_range() -> () {\n    _0 = const ();\n}\n\
fn m1::f() -> u8 {\n    _0 = const 1_u8;\n}\n\
fn m2::f() -> u8 {\n    _0 = const 2_u8;\n}\n";
        let ver = "\
fn drive::run_loop() -> () {\n    _0 = a::check(const \"a::x\");\n}\n\
fn money::in_money_range() -> () {\n    _0 = const ();\n}\n\
fn m1::f() -> u8 {\n    _0 = const 1_u8;\n}\n\
fn m2::f() -> u8 {\n    _0 = const 2_u8;\n}\n\
fn money::spec_ghost() -> bool {\n    bb0: {\n        _2 = core::panicking::panic(const \"explicit panic\") -> unwind continue;\n    }\n}\n";
        assert_eq!(compare_native(nat, ver, &imports).unwrap(), 4);

        // Control 1: distinct qualified calls a::check vs b::check must NOT collapse.
        assert!(compare_native(nat, &ver.replace("a::check", "b::check"), &imports).is_err());

        // Control 2: string literal "a::x" vs "b::x" must NOT collapse.
        assert!(compare_native(nat, &ver.replace("\"a::x\"", "\"b::x\""), &imports).is_err());

        // Control 3: swapping bodies between m1::f and m2::f must fail.
        let swapped = ver
            .replace(
                "fn m1::f() -> u8 {\n    _0 = const 1_u8;\n}",
                "fn m1::f() -> u8 {\n    _0 = const 2_u8;\n}",
            )
            .replacen(
                "fn m2::f() -> u8 {\n    _0 = const 2_u8;\n}",
                "fn m2::f() -> u8 {\n    _0 = const 1_u8;\n}",
                1,
            );
        assert!(compare_native(nat, &swapped, &imports).is_err());

        // Control 4: unconsumed non-stub verified function must fail reverse inventory.
        let extra = format!(
            "{ver}fn m1::sneaky() -> u8 {{\n    bb0: {{\n        _0 = const 9_u8;\n        return;\n    }}\n}}\n"
        );
        assert!(compare_native(nat, &extra, &imports).is_err());

        // Control 5: qualified native `a::check` must NOT match `b::a::check` even when `b::` is imported.
        let mut imp_with_b = imports.clone();
        imp_with_b.get_mut("drive").unwrap().push("b::".to_owned());
        assert!(compare_native(nat, &ver.replace("a::check", "b::a::check"), &imp_with_b).is_err());

        // Control 6: ambiguous unqualified native `f` matching both `m1::f` and `m2::f` must fail closed.
        let ambig_nat = nat
            .replace("fn m1::f()", "fn f()")
            .replace("fn m2::f()", "fn f()");
        assert!(compare_native(&ambig_nat, ver, &imports).is_err());

        // Control 7: impostor `arrow_attack` (unallowlisted) AND allowlisted projector name
        // returning literal "= vstd::prelude::is_variant::<" without a real call must both fail.
        let arrow_impostor = format!(
            "{ver}fn m1::<impl at x:1:1: 1:2>::arrow_attack() -> &str {{\n    bb0: {{\n        _0 = const \"= vstd::prelude::is_variant::<\";\n        return;\n    }}\n}}\n"
        );
        assert!(compare_native(nat, &arrow_impostor, &imports).is_err());

        let allowlisted_arrow_bad = format!(
            "{ver}fn prune_history::<impl at verification/verus/../../crates/chainstate/src/prune_history.rs:38:1: 38:20>::arrow_0() -> &str {{\n    bb0: {{\n        _0 = const \"= vstd::prelude::is_variant::<\";\n        return;\n    }}\n}}\n"
        );
        assert!(compare_native(nat, &allowlisted_arrow_bad, &imports).is_err());

        // Control 8: allowlisted projector with BOTH a genuine `is_variant` call AND an
        // unrelated memory write `(*_1) = const 1_u8;` must fail.
        let allowlisted_arrow_write = format!(
            "{ver}fn prune_history::<impl at verification/verus/../../crates/chainstate/src/prune_history.rs:38:1: 38:20>::arrow_0() -> () {{\n    bb0: {{\n        _4 = vstd::prelude::is_variant::<&Step>(move _5, move _6) -> [return: bb1, unwind continue];\n    }}\n    bb1: {{\n        (*_1) = const 1_u8;\n        return;\n    }}\n}}\n"
        );
        assert!(compare_native(nat, &allowlisted_arrow_write, &imports).is_err());

        // Control 8b: allowlisted projector with genuine `is_variant` call AND `drop(...)`
        // terminator must fail (dropping can run side-effecting destructors).
        let allowlisted_arrow_drop = format!(
            "{ver}fn prune_history::<impl at verification/verus/../../crates/chainstate/src/prune_history.rs:38:1: 38:20>::arrow_0() -> () {{\n    bb0: {{\n        _4 = vstd::prelude::is_variant::<&Step>(move _5, move _6) -> [return: bb1, unwind continue];\n    }}\n    bb1: {{\n        drop(_1) -> [return: bb2, unwind continue];\n    }}\n    bb2: {{\n        return;\n    }}\n}}\n"
        );
        assert!(compare_native(nat, &allowlisted_arrow_drop, &imports).is_err());

        // Control 9: allowlisted enum constructor name with non-constructor body must fail.
        let allowlisted_ctor_bad = format!(
            "{ver}fn prune_history::Step::Prune() -> u8 {{\n    bb0: {{\n        _0 = const 42_u8;\n        return;\n    }}\n}}\n"
        );
        assert!(compare_native(nat, &allowlisted_ctor_bad, &imports).is_err());
    }
}
