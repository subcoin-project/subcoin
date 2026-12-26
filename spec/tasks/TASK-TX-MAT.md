# TASK-TX-MAT v1

Normative language-independent rule function for `Consensus::CheckTxInputs`, not production Rust or a full Bitcoin message.

## Identity and Context

- IDs `TASK-TX-MAT` v1, `FMT-TX-MAT`, `EV-TX-MAT`, status `Mature` (`T1`, `M1b subset / M2 native`).
- Ownership. This spec owns `TASK-TX-MAT` rules and `FMT-TX-MAT`. Caller binds transaction outpoints and validated `total` from `TASK-TX-BASE` and supplies ordered UTXO slots.
- Dependencies. `TASK-TX-BASE` (context-free sanity, non-coinbase, unique prevouts, `total<=MAX_MONEY`) and per-input UTXO lookup.
- Core Pin `C` Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321` at `C/src/consensus/tx_verify.cpp#L164-L214`, `C/src/consensus/consensus.h#L18-L19`, `C/src/consensus/amount.h#L12-L27`, and `C/src/coins.h#L37-L59`.
- Activation. Active from genesis on `mainnet` (`0`) and `default regtest` (`1`), no overrides, `COINBASE_MATURITY=100`, `MAX_MONEY=2100000000000000`, no complete BIP used.
- Applicability. Context-free sane non-coinbase transactions at spend height `H` with validated `total<=MAX_MONEY`.
- Exclusions. Coinbase transactions, scripts, witnesses, locktimes, sequence locks, sigops, weight, duplicate prevouts, outpoint binding, UTXO mutation, negative signed amounts, regtest overrides, and inferring full historical validity from `00`.

## FMT-TX-MAT

Contract v1 test-only deterministic little-endian frame, exact length `18+13*count` bytes, no trailing bytes.

- `0..1` `version` `u8` (`1`), `1..2` `network` `u8` (`0` mainnet, `1` default regtest).
- `2..6` `H` `u32` (`1..=2147483647`), `6..14` `total` `u64` (`0..=MAX_MONEY`), `14..18` `count` `u32` (`1..=24390`).
- `18+13*i` `slots[i]` (`u8` `kind`, `u64` `value`, `u32` `birth`) in input order, `kind` `0` absent, `1` regular, `2` coinbase, `3` unavailable.
- Hex output tags only (`00` plus `u64` LE `fee` success, `01` local dispatch, `03` operational missing context, `02`/`05`/`06`/`07` consensus, `04` future time unused).

## Normative Clauses

- `R-TX-MAT-01` Pure deterministic function with no host calls, side effects, or state changes.
- `R-TX-MAT-02` Return `01` (local dispatch) if `version!=1`, `network` not in `{0,1}`, length `!=18+13*count`, `H` outside `1..=2147483647`, `total>MAX_MONEY`, or `count` outside `1..=24390`.
- `R-TX-MAT-03` Return `01` (local dispatch) if any slot has `kind>3`, if `kind` in `{0,3}` has `value!=0` or `birth!=0`, or if `kind` in `{1,2}` has `value>MAX_MONEY`, `birth==0`, or `birth>H`.
- `R-TX-MAT-04` After all `01` checks pass, return `03` (operational) if any slot has `kind==3`.
- `R-TX-MAT-05` After `03` passes, return `02` (consensus) if any slot has `kind==0`, matching `C/src/consensus/tx_verify.cpp#L167-L170`.
- `R-TX-MAT-06` After `02` passes, set `nValueIn=0` and scan `i=0..count-1` in order, returning on first failure per `C/src/consensus/tx_verify.cpp#L172-L189`.
- `R-TX-MAT-07` At slot `i`, if `kind==2` and `H-birth<100`, return `05` (consensus) per `C/src/consensus/tx_verify.cpp#L179-L182` and `C/src/consensus/consensus.h#L18-L19`.
- `R-TX-MAT-08` At slot `i`, add `nValueIn+=value` and return `06` (consensus) if `nValueIn>MAX_MONEY` per `C/src/consensus/tx_verify.cpp#L185-L188` and `C/src/consensus/amount.h#L15-L26`.
- `R-TX-MAT-09` After the loop, if `nValueIn<total`, return `07` (consensus) per `C/src/consensus/tx_verify.cpp#L195-L199`.
- `R-TX-MAT-10` Otherwise return `00` plus `u64` LE `fee=nValueIn-total` per `C/src/consensus/tx_verify.cpp#L202-L213`, never emitting `04` or implying full historical validity.

## Invariants and Core Mapping

- Unreachable fee failure. `0<=total<=MAX_MONEY`, loop invariant `0<=nValueIn<=MAX_MONEY`, and `nValueIn>=total` guarantee `0<=fee<=MAX_MONEY`, so `bad-txns-fee-outofrange` at `C/src/consensus/tx_verify.cpp#L202-L210` is unreachable.
- Same-block spends. `birth==H` has depth `0`, valid for `kind==1` (spending an earlier transaction in block `H`) and `05` for `kind==2`.
- Frame vs reference. Core reads `CCoinsViewCache`, checks signed `MoneyRange(coin.out.nValue)` in the loop, and maps overflow and below-out to `TX_CONSENSUS`. `FMT-TX-MAT` checks single-coin value and `1<=birth<=H` as `01`, adds `03` for unavailable context, splits `TX_CONSENSUS` into `06` and `07`, and delegates outpoint binding to `TASK-TX-BASE` callers.

## Field Examples

- Positive `00` with `version=1`, `network=0`, `H=200`, `total=4900`, `count=2`, slot `0` `(2,3000,100)`, slot `1` `(1,2000,200)` yields `00` and `fee=100`.
- Negative `01` with `kind=0` and `value=1`, `birth>H`, or trailing bytes.
- Negative `03` over `02` with slot `0` `kind=0` and slot `1` `kind=3`.
- Negative `02` over `05` with slot `0` immature `kind=2` and slot `1` `kind=0`.
- Negative `05` vs `06` with slot `0` `(1,MAX_MONEY,1)` and slot `1` `(2,1,H)` yields `05` before overflow, while slot `1` `(1,1,H)` yields `06`.
- Negative `07` with valid slots where `nValueIn<total`.

## Proof Obligations

- Precedence `01>03>02>interleaved(05,06)>07>00` and wrap-free `u64` sum (`nValueIn+value<=2*MAX_MONEY<2^64`).
- Boundaries at `H` in `{1,2147483647}`, `count` in `{1,24390}`, depth `99` vs `100`, `nValueIn` at `MAX_MONEY` vs `MAX_MONEY+1`, and `nValueIn==total`.
- Parity on reachable mature and premature block pairs against `C` (see `C/test/functional/feature_block.py#L323-L345` and the D02 regtest fork and order fixtures).
