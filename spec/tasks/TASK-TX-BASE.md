# TASK-TX-BASE v1

## Metadata

- **Identity** `TASK-TX-BASE` v1, format `FMT-TX-BASE`, evidence `EV-TX-BASE`, owner `TxSanity`, class `consensus`, tier `T1`, milestone `M1b subset / M2 native`.
- **Core Pin** `C` at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321` (active consensus rule).
- **Core Locations** `C/src/consensus/tx_check.cpp#L11-L60`, `C/src/primitives/transaction.h#L30-L55`, `C/src/primitives/transaction.h#L121-L124`, `C/src/primitives/transaction.h#L150-L152`, `C/src/primitives/transaction.h#L241-L268`, `C/src/primitives/transaction.h#L291-L294`, `C/src/primitives/transaction.h#L341-L344`, `C/src/consensus/amount.h#L12-L27`, `C/src/consensus/consensus.h#L13-L24`.
- **Activation and Applicability** Apply to decoded transactions on mainnet and default regtest, no complete BIP used, no overrides, excluding the genesis initialization bypass (witness-bearing via stripped `TX_NO_WITNESS` projection).
- **Dependencies and Seed** Use TASK-CODEC-SIZE for canonical lengths. See `C/src/serialize.h#L330-L359`, `C/src/primitives/transaction_identifier.h#L66-L66`, `C/src/primitives/transaction.h#L66-L66` and `C/src/primitives/transaction.h#L142-L142`. Seed reference `C/src/test/data/tx_invalid.json`.

## State, Effects, and Failures

Pure deterministic function with no host calls, state mutations, or side effects. Local dispatch and decode errors return hex `01`. Consensus failures return 1-byte hex tags `02` and `05` through `0c`. Tags `03` (missing context) and `04` (future time) are unused. Operational failures (host OOM, I/O) stay outside task outputs and never map to consensus tags.

## FMT-TX-BASE

Contract v1 little-endian frame, raw hash bytes, no trailing bytes.

- **Envelope** `frame_ver` (`u8`, must equal `1`), `network` (`u8`, `0` mainnet or `1` default regtest), `tx_body` (`10..=4000000` bytes).
- **Body (`TX_NO_WITNESS`)** No SegWit marker or flag, `vin_count` `0` decodes as zero inputs, scripts uninterpreted.
- **Fields (v31)** `version` (`u32` LE, 4B), `vin_count` (`CompactSize`), `vin` (`prevout.hash` 32B raw, `prevout.n` `u32` LE 4B, `scriptSig` `CompactSize` + bytes, `nSequence` `u32` LE 4B), `vout_count` (`CompactSize`), `vout` (`nValue` `i64` LE 8B signed `CAmount`, `scriptPubKey` `CompactSize` + bytes), `nLockTime` (`u32` LE, 4B).
- **CompactSize** Canonical LE `0..=252` (1B), `253..=65535` (`0xfd`+`u16`), `65536..=4294967295` (`0xfe`+`u32`), `>=4294967296` (`0xff`+`u64`).
- **Output** Success `00` + `u64` LE `total_out` + `u8` `is_coinbase` (`0` or `1`, 10B). Failure is 1-byte hex tag only.

## Normative Clauses and Precedence

Evaluate strictly in order and stop on first failure.

- `R-TX-BASE-01` Return `01` if `frame_ver != 1`, `network` not in `{0, 1}`, or `tx_body.len()` outside `10..=4000000`.
- `R-TX-BASE-02` Return `01` on non-canonical `CompactSize`, truncated field, stream exhaustion, or trailing bytes after `nLockTime`.
- `R-TX-BASE-03` Bound allocations before reading (`vin_count <= rem/41`, `vout_count <= rem/9`, `script_len <= rem`, where `rem` is unread `tx_body` bytes) and return `01` on violation.
- `R-TX-BASE-04` Return `02` (`bad-txns-vin-empty`) if `vin.len() == 0`.
- `R-TX-BASE-05` Return `05` (`bad-txns-vout-empty`) if `vout.len() == 0`.
- `R-TX-BASE-06` Return `06` (`bad-txns-oversize`) if `tx_body.len() * 4 > 4000000` (`tx_body.len() > 1000000`).
- `R-TX-BASE-07` Set `total_out = 0` and loop `vout[j]` in index order through `R-TX-BASE-08` to `R-TX-BASE-10`.
- `R-TX-BASE-08` Return `07` (`bad-txns-vout-negative`) if `vout[j].nValue < 0`.
- `R-TX-BASE-09` Return `08` (`bad-txns-vout-toolarge`) if `vout[j].nValue > 2100000000000000` (`MAX_MONEY`).
- `R-TX-BASE-10` Add `vout[j].nValue` to `total_out` without overflow and return `09` (`bad-txns-txouttotal-toolarge`) if `total_out > 2100000000000000` (`!MoneyRange`).
- `R-TX-BASE-11` Return `0a` (`bad-txns-inputs-duplicate`) if any two inputs share `(prevout.hash, prevout.n)`.
- `R-TX-BASE-12` Define `is_null(p)` as 32 zero bytes in `p.hash` and `p.n == 0xffffffff`, and `is_coinbase` as `vin.len() == 1` and `is_null(vin[0].prevout)`.
- `R-TX-BASE-13` If `is_coinbase`, return `0b` (`bad-cb-length`) if `vin[0].scriptSig.len() < 2` or `> 100`.
- `R-TX-BASE-14` If not `is_coinbase`, return `0c` (`bad-txns-prevout-null`) if any input has `is_null(vin[i].prevout)`.
- `R-TX-BASE-15` Return `00` + `u64` LE `total_out` + `u8` `is_coinbase`.
- `R-TX-BASE-16` Check witness-bearing transactions equivalently via their stripped `TX_NO_WITNESS` projection.

## Examples (Field Annotations)

- **Positive regular** `frame_ver=1`, `network=0`, `vin_count=1` non-null `prevout`, `vout_count=1`, `nValue=1000` returns `00` + `1000` (`u64`) + `0`.
- **Positive coinbase** `vin_count=1`, `prevout=(00*32, 0xffffffff)`, `scriptSig.len()=2`, `nValue=0` returns `00` + `0` (`u64`) + `1`.
- **Negative duplicate** `vin_count=2` with equal `(hash, n)` and valid `vout` returns `0a`.
- **Negative dispatch** `vin_count=0` with SegWit flag `01` and inputs returns `01` (no witness marker).

## Exclusions and Proof Obligations

Excludes witness decoding, script evaluation, UTXO lookup, fees, subsidy, locktime, BIP68, coinbase maturity, and mempool policy. Do not infer full historical validity from a valid projected operation.

Proof obligations cover 9-way reject parity and short-circuit order with `CheckTransaction`, boundaries (`10`, `1000000`, `1000001`, `4000000`, `0`, `MAX_MONEY`, coinbase `scriptSig` `1`, `2`, `100`, `101`, multi-input null prevout giving `0c`), overflow-free sum, bounded decode, and witness-projection equivalence.
