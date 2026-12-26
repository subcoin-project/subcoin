use serde_json::Value;
use sha2::{Digest, Sha256};
use std::error::Error;
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::Path;
use std::process::Command;
use std::{env, fs};

pub(super) const SLICE_SHA256: &str = include_str!("../../../verification/verus/slice.sha256");
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) const VERUS_TOOLCHAIN: &str = "1.100.1-aarch64-apple-darwin";
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) const VERUS_TOOLCHAIN: &str = "1.100.1-x86_64-unknown-linux-gnu";
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub(super) const VERUS_TOOLCHAIN: &str = "1.100.1-aarch64-unknown-linux-gnu";
const VERUS_COMMIT: &str = "7c69201dc9760da87be2306d74fc2f281a4fbf50";
const SLICE_FILES: [&str; 7] = [
    "crates/consensus/src/codec.rs",
    "crates/consensus/src/coins.rs",
    "crates/consensus/src/lib.rs",
    "crates/consensus/src/output.rs",
    "crates/consensus/src/tx.rs",
    "crates/consensus/src/types.rs",
    "verification/verus/ledger.rs",
];

const BUNDLE_FILES: [(&str, &str); 8] = [
    (
        "verus",
        "f354b71ad913747eb83da0667957e92d406c9e8ad89e3de934403bf5702c49b3",
    ),
    (
        "rust_verify",
        "4f9dbc17319c58a83c830526ee799610a1db1b95269955e56f7c72675256f529",
    ),
    (
        "z3",
        "edae32f9e37ea4b5bb35310d72f0e352d0dc07626cac4e9e30bc1ea9a5bc8efb",
    ),
    (
        "libverus_builtin.rlib",
        "3acccc7fd8b004630f05aa1cc6e837bfba0e478558fa69987d5528be8738ffb7",
    ),
    (
        "libvstd.rlib",
        "1613708f63b5a4c8f616bf1467106572a916e78b771cee7414d924a6b61ec20a",
    ),
    (
        "libverus_builtin_macros.dylib",
        "55000f2de73b34fa6d4eea242572ed65ba5954e3f15e6986e77d8c4c3ca815c0",
    ),
    (
        "libverus_state_machines_macros.dylib",
        "c3edf07fb5cad3e7a5c51201502152f4a8f1ee987106d67285c3ec1b10e878c3",
    ),
    (
        "vstd.vir",
        "e11250c7bd8b0e6e9b9f0baed0c1123ea3b6a52258125ee34b439674de8c13c5",
    ),
];

const VERIFIED_SYMBOLS: [&str; 19] = [
    "decide",
    "tx::mature",
    "coins::spend",
    "codec::read_u16",
    "codec::read_u32",
    "codec::read_u64",
    "codec::decode_slot",
    "codec::decode",
    "output::u16_le",
    "output::u32_le",
    "output::fee_bytes",
    "output::assemble",
    "output::slot_bytes",
    "output::pick_byte",
    "output::encode",
    "output::undo",
    "ledger::roundtrip",
    "ledger::lemma_well_formed_valid",
    "ledger::lemma_decide_and_undo",
];

pub(super) fn repo_root() -> Result<&'static Path, Box<dyn Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent);
    root.ok_or_else(|| "cannot locate workspace root".into())
}

pub(super) fn verifier() -> Result<Command, Box<dyn Error>> {
    let mut cmd = pinned_verus()?;
    cmd.current_dir(repo_root()?.join("crates/consensus/src"))
        .args([
            "--crate-name",
            "subcoin_consensus",
            "--cfg",
            "subcoin_leaf",
            "lib.rs",
        ]);
    Ok(cmd)
}

pub(super) fn pinned_verus_for_erasure() -> Result<Command, Box<dyn Error>> {
    pinned_verus()
}

fn pinned_verus() -> Result<Command, Box<dyn Error>> {
    let verus_dir = env::var_os("SUBCOIN_VERUS_DIR").ok_or("SUBCOIN_VERUS_DIR is not set")?;
    let verus_dir =
        fs::canonicalize(verus_dir).map_err(|e| format!("canonicalize SUBCOIN_VERUS_DIR: {e}"))?;
    for (name, expected) in BUNDLE_FILES {
        let path = verus_dir.join(name);
        let bytes = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let actual = format!("{:x}", Sha256::digest(bytes));
        if actual != expected {
            return Err(format!("{name}: got {actual}, expected {expected}").into());
        }
    }
    let mut cmd = Command::new(verus_dir.join("verus"));
    cmd.args([
        "--crate-type",
        "lib",
        "--edition",
        "2024",
        "--no-external-by-default",
        "--no-cheating",
        "--rlimit",
        "60",
        "--num-threads",
        "6",
        "--output-json",
    ])
    .env_clear();
    for key in ["PATH", "HOME", "RUSTUP_HOME"] {
        if let Some(val) = env::var_os(key) {
            cmd.env(key, val);
        }
    }
    cmd.env("RUSTUP_TOOLCHAIN", VERUS_TOOLCHAIN)
        .env("VERUS_Z3_PATH", verus_dir.join("z3"));
    Ok(cmd)
}

type Sources = Vec<(&'static str, Vec<u8>)>;

pub(super) fn sources() -> Result<Sources, Box<dyn Error>> {
    pinned_sources(&SLICE_FILES, SLICE_SHA256)
}

fn pinned_sources(paths: &[&'static str], expected: &str) -> Result<Sources, Box<dyn Error>> {
    let mut files = Vec::with_capacity(paths.len());
    let root = repo_root()?;
    let mut manifest = String::new();
    for &rel in paths {
        let bytes = fs::read(root.join(rel)).map_err(|e| format!("read {rel}: {e}"))?;
        writeln!(manifest, "{:x}  {rel}", Sha256::digest(&bytes))?;
        files.push((rel, bytes));
    }
    if manifest != expected {
        return Err("proof source manifest mismatch".into());
    }
    Ok(files)
}

pub fn check() -> Result<(), Box<dyn Error>> {
    sources()?;
    execute(verifier()?, report)
}

pub fn selection() -> Result<(), Box<dyn Error>> {
    let path = "verification/verus/selection.rs";
    pinned_sources(
        &[
            path,
            "crates/chainstate/src/work.rs",
            "crates/chainstate/src/add_work.rs",
            "crates/chainstate/src/preference.rs",
            "crates/chainstate/src/lease.rs",
            "crates/chainstate/src/candidates.rs",
        ],
        include_str!("../../../verification/verus/selection.sha256"),
    )?;
    let mut cmd = pinned_verus()?;
    cmd.current_dir(repo_root()?)
        .args(["--crate-name", "selection", path]);
    execute(cmd, |stdout| {
        verified(
            stdout,
            "selection",
            43,
            &[
                "add_work::add_limb",
                "add_work::add_work",
                "candidates::choose",
                "candidates::has_distinct_hashes",
                "candidates::has_lag",
                "candidates::lemma_distinct_upper_to_all",
                "candidates::lemma_hash_eq_sym",
                "candidates::lemma_winner_keep",
                "candidates::lemma_winner_properties",
                "candidates::lemma_winner_replace",
                "candidates::select_winner",
                "candidates::valid_records",
                "lease::CONFLICT",
                "lease::CORRUPT",
                "lease::EXPIRED",
                "lease::OK",
                "lease::PIN_TTL_MS",
                "lease::STALE",
                "lease::UNSUPPORTED",
                "lease::authorize",
                "preference::hash_cmp",
                "preference::lemma_hash_lt_asymmetric",
                "preference::lemma_hash_lt_transitive",
                "preference::lemma_hash_trichotomy_from",
                "preference::lemma_no_equal_work_active_displacement",
                "preference::lemma_preferred_order",
                "preference::lemma_work_dominance",
                "preference::preferred",
                "work::greater",
            ],
        )
    })
}

fn execute(
    mut cmd: Command,
    check: impl FnOnce(&[u8]) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let output = cmd.output()?;
    io::stdout().write_all(&output.stdout)?;
    io::stderr().write_all(&output.stderr)?;
    if !output.status.success() {
        return Err(format!("verus exited with {}", output.status).into());
    }
    check(&output.stdout)
}

pub(super) fn report(stdout: &[u8]) -> Result<(), Box<dyn Error>> {
    verified(
        stdout,
        "subcoin_consensus",
        VERIFIED_SYMBOLS.len(),
        &VERIFIED_SYMBOLS,
    )
}

fn verified(
    stdout: &[u8],
    name_space: &str,
    checks: usize,
    symbols: &[&str],
) -> Result<(), Box<dyn Error>> {
    let report: Value = serde_json::from_slice(stdout)?;
    let expected_results = serde_json::json!({
        "encountered-error": false, "encountered-vir-error": false,
        "success": true, "verified": checks, "errors": 0,
        "is-verifying-entire-crate": true
    });
    let results = report.get("verification-results");
    if results != Some(&expected_results) {
        return Err(format!("unexpected verification-results: {results:?}").into());
    }
    let commit = report
        .get("verus")
        .and_then(|v| v.get("commit"))
        .and_then(Value::as_str);
    if commit != Some(VERUS_COMMIT) {
        return Err(format!("unexpected verus commit: {commit:?}").into());
    }
    let func_details = report
        .get("func-details")
        .and_then(Value::as_object)
        .ok_or("missing func-details")?;
    for name in symbols {
        let key = format!("{name_space}::{name}");
        if !func_details.contains_key(&key) {
            return Err(format!("missing verified symbol: {key}").into());
        }
    }
    Ok(())
}

// This scope checks individual decisions and separate abstract models.
pub fn fragments() -> Result<(), Box<dyn Error>> {
    let files = [
        "verification/verus/leaves.rs",
        "verification/verus/fragment.rs",
        "verification/verus/witness_binding.rs",
        "verification/verus/publication.rs",
        "verification/verus/atomic.rs",
        "verification/verus/journal_undo.rs",
        "verification/verus/outcomes.rs",
        "verification/verus/readers.rs",
        "crates/consensus/src/tx/locks.rs",
        "crates/consensus/src/tx/money.rs",
        "crates/consensus/src/tx/money_spec.rs",
        "crates/primitives/src/codec/compact.rs",
        "crates/consensus/src/context/bip30.rs",
        "crates/consensus/src/header/target.rs",
        "crates/script/src/push.rs",
        "crates/script/src/encoding.rs",
        "crates/script/src/truth.rs",
        "crates/script/src/operand.rs",
        "crates/p2p/src/budget.rs",
        "verification/verus/dispatch.rs",
        "crates/script/src/decode_num.rs",
        "crates/chainstate/src/retention.rs",
        "crates/chainstate/src/completion.rs",
        "crates/script/src/stack_index.rs",
        "crates/consensus/src/tx/limits.rs",
        "crates/script/src/arithmetic.rs",
        "crates/script/src/cost.rs",
        "crates/chainstate/src/charge.rs",
        "crates/chainstate/src/undo_check.rs",
        "crates/chainstate/src/durable.rs",
        "crates/script/src/step.rs",
        "crates/chainstate/src/batch_bounds.rs",
        "crates/primitives/src/flags.rs",
        "crates/chainstate/src/prune.rs",
        "crates/script/src/dispatch.rs",
        "crates/script/src/shuffle.rs",
        "crates/script/src/sighash_plan.rs",
        "crates/script/src/witness_route.rs",
        "crates/script/src/der.rs",
        "crates/script/src/tap_plan.rs",
        "crates/script/src/control_plan.rs",
        "crates/consensus/src/header/merkle_plan.rs",
        "crates/consensus/src/header/retarget.rs",
        "crates/chainstate/src/prune_history.rs",
        "crates/script/src/sigscan.rs",
        "crates/chainstate/src/read_value.rs",
        "crates/consensus/src/context/median.rs",
        "crates/primitives/src/codec/tx_frame.rs",
        "crates/consensus/src/tx/spend_step.rs",
        "crates/p2p/src/serving.rs",
        "crates/consensus/src/context/deployment.rs",
        "crates/script/src/fetch.rs",
        "crates/consensus/src/header/timestamp.rs",
        "crates/p2p/src/options.rs",
        "crates/script/src/ecdsa_args.rs",
        "crates/script/src/v0_bytes.rs",
        "crates/primitives/src/buried.rs",
        "crates/p2p/src/reservation.rs",
        "crates/script/src/advance.rs",
        "verification/verus/checksig_binding.rs",
        "verification/verus/strict_der.rs",
        "crates/script/src/v0_bind.rs",
        "crates/script/src/eval_one.rs",
        "crates/script/src/encode_num.rs",
        "crates/script/src/result_stack.rs",
        "crates/script/src/initial.rs",
        "crates/script/src/drive.rs",
        "verification/verus/simulation.rs",
    ];
    let pins = include_str!("../../../verification/verus/fragments.sha256");
    pinned_sources(&files, pins)?;
    let cases: [(&str, usize, &[&str]); 3] = [
        (
            "leaves",
            923,
            &[
                "drive::run_loop",
                "budget::eligible",
                "budget::can_read",
                "truth::cast_to_bool",
                "truth::truthy",
                "truth::is_minimal",
                "operand::cltv_ok",
                "step::finish_step",
                "operand::decide",
                "operand::spec_decide",
                "operand::spec_parse",
                "operand::spec_cltv_condition",
                "operand::spec_csv_condition",
                "operand::csv_ok",
                "locks::check_sequence_locks",
                "money::add_money",
                "compact::decode",
                "target::check_pow",
                "bip30::classify_mainnet_connect",
                "push::payload_bounds",
                "decode_num::decode",
                "initial::items_ok",
                "initial::check",
                "result_stack::finish",
                "result_stack::equal",
                "result_stack::verify",
                "result_stack::same",
                "result_stack::push_integer",
                "result_stack::push_item",
                "encode_num::encode",
                "encode_num::digits",
                "encode_num::encoded",
                "encode_num::canonical",
                "encode_num::magnitude",
                "encode_num::width",
                "decode_num::lemma_num_value_matches_fragment_4",
                "retention::may_prune",
                "retention::oldest_required",
                "charge::checked_add",
                "charge::add_coin",
                "charge::add_block",
                "charge::add_change",
                "charge::stage",
                "undo_check::bytes_eq",
                "undo_check::coin_eq",
                "undo_check::opt_coin_eq",
                "undo_check::classify_change",
                "undo_check::spec::lemma_opt_coin_eq_iff_view",
                "undo_check::spec::lemma_check_accept_exact",
                "durable::hash_eq",
                "durable::tip_eq",
                "durable::kind_eq",
                "durable::request_eq",
                "durable::ticket_matches",
                "durable::live",
                "durable::terminal",
                "durable::classify",
                "durable::spec::lemma_fresh_dispatch",
                "step::pre_exec_step",
                "step::check_script_size",
                "step::advance_opcode_pos",
                "step::is_disabled_opcode",
                "step::lemma_step_progress_and_bounds",
                "batch_bounds::batches",
                "batch_bounds::bounds",
                "batch_bounds::lemma_no_overlap",
                "batch_bounds::lemma_contiguous_step",
                "batch_bounds::lemma_covered_steps",
                "batch_bounds::lemma_endpoints_and_final",
                "batch_bounds::lemma_disconnect_covered",
                "batch_bounds::lemma_connect_covered",
                "prune::plan",
                "opcode::classify",
                "opcode::lemma_classify_domain_exhaustive",
                "opcode::lemma_rejects_unsupported_active",
                "flags::script_flags",
                "flags::lemma_single_byte_diff_disqualifies",
                "shuffle::plan_shuffle",
                "shuffle::clone_opt",
                "shuffle::pop_suffix",
                "shuffle::take_or_clone_slot",
                "shuffle::step_append",
                "shuffle::step_suffix",
                "shuffle::apply_shuffle",
                "shuffle::lemma_plan_matches_core_effect",
                "sighash_plan::plan_sighash",
                "sighash_plan::lemma_high_bits_invariance",
                "sighash_plan::lemma_undefined_base_matches_all",
                "sighash_plan::lemma_partition_and_versions",
                "witness_route::decode_witness_script",
                "witness_route::route_script",
                "witness_route::route_program",
                "witness_route::lemma_route_script_partition",
                "witness_route::lemma_route_program_partition",
                "der::parse_lax",
                "der::parse_int",
                "der::copy_be32",
                "der::skip_zeros",
                "tap_plan::is_valid_hash_type",
                "tap_plan::parse_sig_hash_type",
                "tap_plan::plan_tap_sighash",
                "tap_plan::lemma_hash_type_partition",
                "tap_plan::lemma_spend_type_bits",
                "control_plan::plan_control_block",
                "control_plan::path_depth_for_len",
                "control_plan::route_leaf_version",
                "merkle_plan::plan_pair",
                "merkle_plan::is_witness_commitment_script",
                "merkle_plan::pair_sets_mutation",
                "merkle_plan::lemma_usize_fits_bits_rounds",
                "merkle_plan::lemma_plan_level_invariants",
                "retarget::plan_next_bits",
                "retarget::clamp_timespan",
                "retarget::lemma_failure_precedence_and_partition",
                "retarget::lemma_boundary_has_non_negative_epoch_start",
                "retarget::lemma_clamp_relation",
                "encoding::valid_multisig_dummy",
                "witness_binding::lemma_non_all_is_out_of_scope",
                "fetch::fetch",
                "fetch::lemma_fetch_error_precedence",
                "fetch::lemma_fetch_data_route_and_progress",
                "timestamp::max_time",
                "timestamp::check_time",
                "timestamp::read_u32_le",
                "timestamp::read_u64_le",
                "timestamp::encode_ok",
                "timestamp::eval_frame_wire",
                "timestamp::lemma_max_time_bounds",
                "timestamp::lemma_scalar_boundaries_and_precedence",
                "timestamp::lemma_swap_preserves_counts",
                "timestamp::lemma_sorted_index_is_median",
                "timestamp::lemma_median_matches_sorted_upper_middle",
                "options::announce_headers",
                "options::announce_headers_bytes",
                "options::witness_request",
                "options::witness_request_bytes",
                "options::deferred_guard",
                "options::deferred_guard_bytes",
                "options::policy_isolation",
                "options::policy_isolation_bytes",
                "ecdsa_args::prepare",
                "v0_bytes::write",
                "v0_bytes::lemma_script_suffix",
                "v0_bytes::lemma_preimage_layout",
                "v0_bytes::lemma_amount_changes_preimage",
                "v0_bytes::lemma_p2wpkh_all_matches_witness_binding",
                "buried::active",
                "buried::valid_version",
                "buried::mask",
                "buried::lemma_version_precedence",
                "buried::lemma_mask_bits",
                "reservation::capacity",
                "reservation::available",
                "reservation::to_le_u32",
                "reservation::eval_frame_wire",
                "advance::advance",
                "eval_one::eval_one",
                "checksig_binding::lemma_p2wpkh_strict_all_binds_call_and_preimage",
                "checksig_binding::lemma_production_decision_matches_witness_binding",
                "checksig_binding::lemma_non_all_mode_out_of_scope_consensus_unchanged",
                "checksig_binding::lemma_amount_change_changes_bound_preimage",
                "checksig_binding::lemma_v0_p2wpkh_preimage_injective",
                "strict_der::lemma_strict_der_syntax",
                "strict_der::lemma_strict_der_both_integers",
                "strict_der::lemma_strict_der_parses_lax",
                "strict_der::lemma_strict_der_accepted_lengths",
                "strict_der::lemma_strict_der_minimal_pads",
                "strict_der::lemma_strict_der_zero_values",
                "strict_der::lemma_strict_der_leading_sign_padding",
                "strict_der::lemma_strict_der_oversized_scalar_parses",
                "strict_der::lemma_strict_der_prepare_offsets",
                "strict_der::lemma_strict_der_sighash_all_prepare_offsets",
                "v0_bind::lemma_plan_enforcement_and_lazy_equivalence",
                "v0_bind::lemma_amount_changes_bound_preimage",
                "v0_bind::lemma_p2wpkh_all_matches_witness_binding",
                "v0_bind::lemma_p2wpkh_all_amount_theorem",
                "v0_bind::plan",
                "v0_bind::checked_plan",
                "v0_bind::write_preimage",
                "locks::is_final_tx",
                "prune_history::retired_prefix_feasible",
                "prune_history::lemma_valid_history_feasible",
                "prune_history::lemma_reordered_and_boundary_witnesses",
                "sigscan::scan_sigops",
                "sigscan::lemma_scan_sigops_multisig_step",
                "sigscan::lemma_scan_sigops_stops_at_malformed",
                "sigscan::lemma_scan_sigops_skips_push_payload",
                "sigscan::lemma_scan_sigops_upper_bound",
                "read_value::hash_eq",
                "read_value::prev_is_zero",
                "read_value::inspect",
                "read_value::finish",
                "read_value::lemma_typed",
                "read_value::lemma_mutation",
                "read_value::lemma_tip",
                "median::median_time_past",
                "median::from_ring",
                "median::lemma_median_unique",
                "tx_frame::decode_prefix",
                "tx_frame::expects_witness",
                "tx_frame::validate_flags",
                "spend_step::spend_coin",
                "spend_step::accumulate_tx_fee",
                "spend_step::lemma_coin_prefix_accounting",
                "spend_step::lemma_fee_prefix_accounting",
                "spend_step::lemma_maturity_and_precedence",
                "spend_step::lemma_fee_prefix_push",
                "spend_step::lemma_coin_prefix_push",
                "serving::advertise_window",
                "serving::advertise_window_bytes",
                "serving::serve_block",
                "serving::serve_block_bytes",
                "serving::le_u32",
                "deployment::read16",
                "deployment::read32",
                "deployment::transition",
                "deployment::eval_frame_wire",
                "deployment::lemma_boundaries",
                "deployment::lemma_context",
                "completion::guard_done",
                "completion::spec::lemma_guard_proceed_exact",
                "push::get_op",
                "push::is_push_only",
                "limits::check_size",
                "limits::coinbase_script_len_ok",
                "stack_index::within_limit",
                "stack_index::pick_index",
                "cost::multisig_sigops",
                "cost::charge",
                "arithmetic::unary",
                "arithmetic::binary",
                "arithmetic::within",
                "push::scan_tapscript_op_success",
                "push::lemma_scan_tapscript_first_success",
                "push::lemma_scan_tapscript_malformed_prefix_errors",
                "encoding::check_signature_encoding_consensus",
                "fragment::step_fragment",
                "fragment::step_conditional",
                "fragment::decode_script_num_4",
                "fragment::step_tapscript_sigop",
                "witness_binding::encode_preimage",
                "witness_binding::prepare_digest_and_ecdsa",
                "witness_binding::bind_ecdsa_verify_call",
                "witness_binding::lemma_no_trusted_success_bit",
                "witness_binding::lemma_amount_change_changes_preimage",
            ],
        ),
        (
            "dispatch",
            23,
            &[
                "guard_done",
                "model::lemma_start_wf",
                "model::lemma_done_safety",
                "model::lemma_read_safety",
                "model::lemma_cancel_removes",
                "model::lemma_restart_reuse_refreshes_boot",
            ],
        ),
        (
            "publication",
            77,
            &[
                "atomic::lemma_trace_preserves_inv",
                "atomic::lemma_publish_prune_properties",
                "atomic::lemma_trace_no_reuse_after_prune",
                "atomic::vector_uncertain_prune_recovery_and_no_double_consume",
                "simulation::lemma_path_journal_reaches_expected",
                "simulation::lemma_edge_exact",
                "simulation::lemma_legal_edge_preserves_agreement",
                "simulation::lemma_inv_generation_agrees",
                "simulation::theorem_trace_views_agree",
                "simulation::lemma_publish_apply_rejects_wrong_coins",
                "simulation::vector_reorg_stutter_crash_reopen_and_rejections",
                "atomic::lemma_trace_no_double_dispatch",
                "atomic::lemma_uncertain_requires_recovery",
                "outcomes::lemma_trace_resolve",
                "outcomes::lemma_retire_at_4097",
                "readers::lemma_pinned_view_conserved",
                "journal_undo::theorem_journal_undo_inverse",
                "journal_undo::lemma_overlay_matches_replay",
                "journal_undo::lemma_invalid_suffix_no_publication",
                "journal_undo::lemma_witness_bip30_overwrite_requires_rebuild",
            ],
        ),
    ];
    for (name, count, required) in cases {
        let mut cmd = pinned_verus()?;
        cmd.current_dir(repo_root()?)
            .args(["--crate-name", name])
            .arg(format!("verification/verus/{name}.rs"));
        execute(cmd, |out| verified(out, name, count, required))?;
    }
    pinned_sources(&files, pins)?;
    Ok(())
}
