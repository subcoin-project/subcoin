# Subcoin v2 · local validation slices

This workspace prepares an offline conformance test on Studio macOS ARM64. The [neutral task](spec/tasks/UTXO-001.md) defines a bounded spend and undo operation. It excludes Script, output insertion, Bitcoin networking and durable chainstate. Its proof covers only the two-slot decision. The node and full Bitcoin rules remain open.

## Bounded regtest validation

Run `cargo run --offline --locked -p xtask -- differential --suite slice` and `cargo test --offline --locked -p xtask differential`. These compare individual candidates against [Core v31 observations](fixtures/regtest/plain/manifest.tsv). The first 98 valid blocks check tip and work. From 99 each row also compares every coin in the resulting branch. A rejection leaves its parent unchanged. The command tests undo, without selecting or publishing a branch.

The slice uses default regtest heights 1–149, at most 4096 bytes, 1–3 non-witness transactions, version 2, final sequences, zero locktime, 1–2 inputs and one OP_TRUE output. A coinbase carries its minimal height and a one-byte pushed tag in 0x42–0x7f. Ordinary unlocking scripts are empty. Unsupported inputs cannot authorize changes. Rejections concern submitted bytes. Never mark a header permanently invalid from this result. The host provides SHA256d, clock samples and complete parent snapshots. Reply matching cannot prove that local storage returned truthful data.

The standalone UTXO-001 proof and its matching native build use `--cfg subcoin_leaf` to exclude the block modules. All seven input hashes bind the leaf. Unchanged decision bodies also run in the ordinary Cargo build. No block validation or host proof follows from this check.

## Regtest chainstate

Run `cargo run --offline --locked -p xtask -- differential --suite chainstate` for the A/B/C fork and `cargo test --offline --locked -p subcoin-chainstate -p xtask` for retry, overlap and corruption cases. The recording driver supplies in-memory receipts. It checks the active coins against pinned reference snapshots and replays all retained blocks on open. This profile keeps at most 256 entries including genesis. It requires fresh boot IDs and an honest storage adapter. This driver uses no persistent database or network service.

With the pinned Verus tools, `cargo run --offline --locked -p xtask -- verify --scope selection` checks the strict four-limb chainwork comparison. Branch eligibility, addition and publication still need separate proofs.

## Local regtest storage

Use a private local directory on Studio. The SQLite adapter creates new directories only. Opening an existing store requires its original lock and database. Each open increments a boot counter. After open, replay the returned image through chainstate and resolve pending cancellation before admitting work. The storage module owns the exclusive process lock until the last reader closes. It checks SQLite WAL, FULL sync and macOS sync flags. It assumes correct filesystem durability and exclusive directory access.

Run `cargo test --offline --locked -p subcoin-storage`, `cargo test --offline --locked -p xtask durable` and `cargo run --offline --locked -p xtask -- faults --suite storage`. The last command starts local children in fresh temporary directories, exits around a reorganization and checks the reopened tip, coins and outcome. These checks cover process interruption and private ordered changes on the bounded regtest profile. They do not establish power-loss behavior or a production node.

## Draft rule fixtures

The [rule index](spec/formats/projections.csv) lists projected decisions. Read `spec/tasks/<task_id>.md` for each frame, caller obligations and exclusions. Use `conformance/<task_id>/<case>/case.in`, `case.out` and `fields.md` as exact input, expected output and field notes. The [Rust profile](profiles/rust/projections.csv) lists planned implementation targets. Several rules need more than one module. The additional check in the slice coverage command verifies the [fixture manifest](conformance/projections.sha256) against its pin and the files on disk. It does not execute those decisions or certify complete coverage. Among those projections, only UTXO-001 has an executable proof gate.

The [opcode supplement](spec/references/opcode-effects.md) specifies stack effects. Its [examples](fixtures/script/opcode-examples.csv) cover isolated BASE evaluation without flags or final truth checks. Exclude answers from blind inputs. The [raw dispatch suite](spec/formats/dispatch.md) adds wire, Script, signature hash, static cost and block checks. Its [trace](conformance/dispatch/trace.tsv) marks open paths. The pinned projection manifest includes the hashes of the neutral specification and planned projection bindings through dispatch/contracts.sha256.

## Inputs

Use Rust 1.100.1 with rustfmt and Clippy on aarch64-apple-darwin. Install the components with `rustup component add --toolchain 1.100.1 rustfmt clippy`. Use a lock-matched Cargo cache. Check the [tool hashes](verification/pins.toml) and the [reference identity](fixtures/reference/identity.json) against independently retained digests before execution. The standalone observer uses the same Rust compiler as the leaf.

For the offline comparison, obtain the exact signed v31.0 tag and verify the annotated tag bytes, signer, peeled commit and source tree using the recorded independent fingerprint sources. Reject expiry, revocation, bad signatures and source drift. A deliberately changed payload must fail verification. Use the isolated comparison checkout as `$CORE`. Do not use a live node's data directory.

Use Apple clang 21.0.0 and CMake 4.4.4. Set `$OUT` to a fresh absolute writable directory. From Core's depends/packages/boost.mk obtain the exact Boost 1.90.0 CMake archive, check its SHA-256 and unpack it into `$BOOST`. Run both blocks as one Bash script from the workspace root with network access disabled after provisioning.

```bash
set -euo pipefail
cmake -S "$BOOST" -B "$OUT/boost" -DCMAKE_INSTALL_PREFIX="$OUT/deps" \
  '-DBOOST_INCLUDE_LIBRARIES=multi_index;signals2;test' -DBOOST_TEST_HEADERS_ONLY=ON \
  -DBOOST_ENABLE_MPI=OFF -DBOOST_ENABLE_PYTHON=OFF -DBOOST_INSTALL_LAYOUT=system \
  -DBUILD_TESTING=OFF -DCMAKE_DISABLE_FIND_PACKAGE_ICU=ON
cmake --build "$OUT/boost" --target install -j6
cmake -S "$CORE" -B "$OUT/build" -DCMAKE_PREFIX_PATH="$OUT/deps" \
  -DCMAKE_BUILD_TYPE=Release -DENABLE_IPC=OFF -DBUILD_BITCOIN_BIN=OFF \
  -DBUILD_DAEMON=OFF -DENABLE_WALLET=OFF -DBUILD_CLI=OFF -DBUILD_TESTS=OFF \
  -DBUILD_GUI=OFF -DBUILD_KERNEL_LIB=ON -DBUILD_KERNEL_TEST=OFF \
  -DBUILD_SHARED_LIBS=OFF -DWITH_CCACHE=OFF
cmake --build "$OUT/build" --target bitcoinkernel -j8
export SUBCOIN_CORE_TRACE="$OUT/core-trace"
clang++ -std=c++20 -O2 -DBITCOINKERNEL_STATIC -DBOOST_MULTI_INDEX_DISABLE_SERIALIZATION \
  -I"$OUT/build/src" -I"$CORE/src" -I"$CORE/src/secp256k1/include" -isystem "$OUT/deps/include" \
  tools/oracle/core/trace.cpp "$OUT/build/lib/libbitcoinkernel.a" "$OUT/build/lib/libbitcoin_crypto.a" \
  "$OUT/build/lib/libbitcoin_clientversion.a" "$OUT/build/src/libleveldb.a" \
  "$OUT/build/src/libcrc32c.a" "$OUT/build/src/secp256k1/lib/libsecp256k1.a" \
  -framework CoreFoundation -framework Security -o "$SUBCOIN_CORE_TRACE"
```

Record the actual library, adapter and driver hashes outside the workspace. The archive digest in the identity record describes the original build. A rebuild with a different digest requires separate provenance checks before its results can be compared. Use only a trusted, freshly built adapter. The driver runs that executable with the privileges of the caller.

## Compare the slice

```bash
set -euo pipefail
export CARGO_TARGET_DIR="$OUT/cargo"
cargo build --offline --locked -p oracle
for run in first second; do
  "$CARGO_TARGET_DIR/debug/oracle" record --manifest fixtures/reference/slice.toml --out "$OUT/$run" || exit 1
done
cmp "$OUT/first/trace.tsv" "$OUT/second/trace.tsv"
(cd conformance && shasum -a 256 -c manifest)
cargo run --offline --locked -p xtask -- boundaries
cargo run --offline --locked -p xtask -- coverage --neutral spec --cases conformance --profile profiles/rust --scope UTXO-001
```

Use the independently pinned suite index. A local digest list alone cannot authenticate itself. Compare the ID and observation in each trace with [cases.csv](conformance/cases.csv) in order. Local-only results mean no Core predicate was called. For U12 Core checks the output amount first. Require rejection without assigning its error priority to the local wire format. Never count the projected post-spend view as a complete UTXO set. See [observations](spec/observations.md) and [trust boundaries](verification/trusted.csv).


## Bounded spend and undo

The [decision](crates/consensus/src/lib.rs) receives the first 45 bytes at most. Its [output contract](crates/consensus/src/output.rs) specifies the fee by the exact weighted sum of eight bytes. The [verification harness](verification/verus/ledger.rs) calls the same decision and undo functions. For every valid encoding, the restored slots equal the original 28 bytes. A semantic rejection also preserves the result slots. A malformed frame has no decoded parent and returns status 1 with a zero payload. The proof trusts the compiler, verifier, solver, vstd primitives and the mapping of these formulas to the neutral requirements. It excludes stdin, stdout and the OS.

Run in Bash from the workspace root with SUBCOIN_VERUS_DIR pointing to the unpacked, independently checked [Verus distribution](verification/pins.toml). Set OUT to a fresh absolute directory outside the tree. Keep logs there.

```bash
set -euo pipefail
shasum -a 256 -c verification/verus/slice.sha256
(cd crates/consensus/src && "$SUBCOIN_VERUS_DIR/verus" --crate-name subcoin_consensus --crate-type lib --edition 2024 --cfg subcoin_leaf --no-external-by-default --no-cheating --rlimit 60 --num-threads 6 --output-json lib.rs)
cargo test --offline --locked -p conformance-runner
SUBCOIN_CASE_OUT="$OUT/cases" cargo run --offline --locked -p xtask -- cases UTXO-001
```

The cases command checks the pinned contract and fixtures before launching one process per empty directory. Keep its report with the candidate digest. To check the rule end to end, set SUBCOIN_CASE_OUT and SUBCOIN_ERASURE_OUT to two unused paths under OUT and run `cargo run --offline --locked -p xtask -- check-rule U1-FRAME`.

For the negative control use a fresh copy and change only the executable threshold in tx.rs from 100 to 99. Require ordinary compilation, a failed maturity postcondition and U02 returning status 0 instead of 5. A stale hash or compiler error alone does not satisfy the control.

## Check both builds

Use a fresh parent outside the checkout. Run the [check workflow](.github/workflows/checks.yml) and [proof workflow](.github/workflows/proofs.yml) on a disposable preprovisioned worker. Both are manual templates. A runner label alone cannot establish isolation. No hosted run is claimed.

```bash
set -euo pipefail
cargo run --offline --locked -p xtask -- verify --scope slice
SUBCOIN_ERASURE_OUT="$OUT/erasure" cargo run --offline --locked -p xtask -- erasure --scope leaf
```

Compare the source list with an independently authenticated copy of [slice.sha256](verification/verus/slice.sha256). A local manifest cannot authorize its own replacement. The review covers these six no_std modules, the verification-only ledger and default debug builds on aarch64-apple-darwin without Cargo features. Reopen the check for any changed input, configuration, compiler, proof dependency or platform.

The [observer](tools/xtask/observer.rs) records all 16 executable function token trees in temporary copies. In Verus it runs after contract rewriting. Compare the erased pass with native input before standard expansion, removing only the injected Verus marker. Keep delimiters, punctuation spacing and literals. Both sides also see the identical gated proof statement in pick_byte. The MIR check compares executable signatures and bodies after expansion, resolving short names against the fixed module list. The workflow compares each observed MIR with its corresponding plain build. A one-token native-only mutation must fail both comparisons. Compiler-generated ghost functions and library metadata differ across builds.

Trust includes rustc, Verus and its eraser, vstd, Z3, the observer, the pinned compiler's text rendering of MIR and the host. This is build evidence. It cannot prove machine code correctness, establish consensus equivalence, or transfer to another target.

## Offline reference and pilot

The [early mainnet procedure](fixtures/reference/history.md) defines the prefix and purpose of [the fixture manifest](fixtures/manifest.toml). For a fresh recording, authenticate the external framed stream and locally built history executable independently. Set SUBCOIN_CORE_HISTORY and SUBCOIN_EARLY_BLOCKS to those absolute paths. Run the following twice with a new absolute OUT each time.

```bash
set -euo pipefail
cargo run --offline --locked -p oracle -- record --manifest fixtures/manifest.toml --out "$OUT"
test -s "$OUT/complete.txt"
```

Compare complete.txt, trace.csv and coins.sorted.csv. The command checks the early mainnet prefix. [Fork and invalid block observations](fixtures/reference/regtest.md), [Core vector index](fixtures/script/index.csv) and power-of-work tests are separate checks. Never start a reference process with an active node's state.

Use `cargo run --offline --locked -p storage-pilot -- --prefix NEW_DIR < writes.txt` only on small offline samples. A block starts with `B height hash D` for direct apply or `B height hash R` for a private copy and namespace switch. Finish with `E`. In between, use `P key value` for absent-to-live or `S key value` for exact removal. Use lowercase hex. The pilot key is display txid followed by little-endian u32 output index. Values contain little-endian u64 satoshis and u32 birth height, one coinbase byte and up to 10,000 script bytes. Heights start at one. The prefix mode allows 4,096 operations per block. Terminate every record with LF.

Use `--seeded NEW_DIR` to start with `A height hash count`, exactly count lines of `key,value` in strictly ascending key order, then `E`. Use canonical decimal height 1 through 932984 and count 1 through 500000000. All hashes are 64 lowercase hex characters in display order. Start blocks at height + 1. Seeded blocks allow at most 111,111 operations. Authenticate the source, continuity, heights and digests independently. Compare the final sorted export with the reference. These are trusted offline samples, never validation inputs.

Rebuild copies at most 1,024 rows per reservation. A failed publication can leave a pending apply and private rows. Never reuse the directory. The single writer does not model production permits, request digests, reader leases, crash recovery or capacity.

## Mainnet and default regtest contracts

Follow the [neutral protocol](spec/mainnet.md), [clause examples](spec/branches.csv), [reference decisions](spec/references/core.tsv), [transport differences](spec/references/network.tsv) and [planned Rust targets](profiles/rust/targets.csv). The UTXO-001 tables retain their original scope. The full command validates the larger registry. A successful structural check still requires independent review, blind reconstruction and separate execution evidence.

```sh
cargo +1.100.1 run --offline --locked -p xtask -- coverage --neutral spec --cases conformance --profile profiles/rust --scope full
```
