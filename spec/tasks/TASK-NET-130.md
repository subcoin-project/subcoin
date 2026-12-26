# TASK-NET-130 AnnounceHeaders v1

Normative language-independent rule projection for BIP 130 `sendheaders` negotiation. Pure function with no host calls, no state mutation, and no effect on consensus validation.

## Metadata

- Task `TASK-NET-130` `v1`, Frame `FMT-NET-130`, Evidence `EV-NET-130`, Rule `AnnounceHeaders`
- Owner Subcoin v2 local P2P peer-negotiation layer (`M3 local`, `N1`)
- Spec `B/bip-0130.mediawiki`, Status Deployed, Applicability `mainnet` (`0`) or `default regtest` (`1`), no overrides
- Activation Negotiated over v1 P2P after `version`/`verack` when common protocol version `>= 70012`
- Dependencies None identified in seed (caller requires completed v1 P2P handshake)
- Core Pin `C` Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`
- Core Locations `C/src/node/protocol_version.h#L24-L24`, `C/src/net_processing.cpp#L3902-L3905`, `C/src/net_processing.cpp#L5609-L5625`
- Upstream Test `p2p_sendheaders.py`

## Embedded Frame FMT-NET-130

Contract v1 deterministic test frame, little-endian fixed-width numbers, hex output tags. Exact input length is 9 bytes with no trailing bytes.

- 0 (1B) `version` `u8` = `1`
- 1 (1B) `network` `u8` in `{0, 1}` (`0` mainnet, `1` default regtest)
- 2 (4B) `negotiatedVersion` `u32` LE in `0..2147483647`
- 6 (1B) `ready` `u8` in `{0, 1}`
- 7 (1B) `wantHeaders` `u8` in `{0, 1}`
- 8 (1B) `alreadySent` `u8` in `{0, 1}`

Output is `01` (1B) on dispatch or domain error, or `00` then `u8 send` (`00` or `01`, 2B total) on success. Tags `02`, `03`, and `04` are unused.

## Predicate, Boundaries, and Precedence

1. Dispatch check runs first. Length `!= 9`, `version != 1`, `network` not in `{0, 1}`, `negotiatedVersion > 2147483647`, or non-boolean flag returns only `01`.
2. Pure predicate runs second. `send = 1` iff `ready == 1 && wantHeaders == 1 && alreadySent == 0 && negotiatedVersion >= 70012`, else `send = 0`.
3. Boundaries are `70011` (`00 00`), `70012` (`00 01` when flags allow), `2147483647` (valid max), and `2147483648` (`01`).

## Normative Clauses

- `R-NET-130-01` Evaluate `FMT-NET-130` purely without host calls, mutation, or side effects.
- `R-NET-130-02` Reject invalid envelope, wrong length, trailing bytes, version `> 2147483647`, or non-boolean field with exact output `01`.
- `R-NET-130-03` Return `00 01` iff `ready == 1`, `wantHeaders == 1`, `alreadySent == 0`, and `negotiatedVersion >= 70012`, else `00 00`.
- `R-NET-130-04` Caller emits empty `"sendheaders"` at most once per peer session when `send == 1` and sets `alreadySent = 1`.
- `R-NET-130-05` Caller delays outbound `"sendheaders"` until initial headers sync readiness (`ready == 1`) and falls back to `inv` block announcements when unnegotiated.
- `R-NET-130-06` Inbound `"sendheaders"` sets `prefers_headers = true` and permits, without requiring, block announcements via `headers`.
- `R-NET-130-07` Treat unsolicited or announced headers as untrusted wire input subject to pre-allocation limits and consensus validation without changing validation rules.
- `R-NET-130-08` Never infer full historical validity from a valid `TASK-NET-130` projection or `sendheaders` negotiation.

## State, Effects, Invariants, and Failure Separation

Pure task state and effects are none. Caller updates only per-peer `alreadySent` and `prefers_headers` flags within local kit bounds (8 sessions max, 16 in-flight per peer, 64 MiB receive queue). Invariants enforce determinism, `01`-before-predicate precedence, single-send idempotence, `inv` fallback, and zero consensus impact. Local dispatch failure (`01`) covers bad frame input, operational failure (unsolicited invalid or non-connecting header, timeout, disconnect, `inv` fallback) stays in transport scheduling, and consensus failure belongs solely to validation.

## Field-Annotated Examples

- Positive send (`version=1`, `network=0`, `negotiatedVersion=70012`, `ready=1`, `wantHeaders=1`, `alreadySent=0`) -> `00`, `send=1`.
- Negative threshold (`version=1`, `network=1`, `negotiatedVersion=70011`, `ready=1`, `wantHeaders=1`, `alreadySent=0`) -> `00`, `send=0` (`inv` fallback).
- Negative duplicate (`version=1`, `network=0`, `negotiatedVersion=70016`, `ready=1`, `wantHeaders=1`, `alreadySent=1`) -> `00`, `send=0`.
- Negative dispatch (`version=1`, `network=0`, `negotiatedVersion=2147483648`, `ready=1`, `wantHeaders=1`, `alreadySent=0`) or extra byte -> `01`.

## Proof Obligations and Exclusions

Proof obligations (`EV-NET-130`) verify boundaries (`70011`, `70012`, `2147483647`, `2147483648`), strict `01` rejection, single `"sendheaders"` emission, fallback `inv`, and unsolicited invalid header handling. Exclusions cover full P2P framing, BIP 324 v2 transport, header or block consensus validation, peer scoring policy, neutral vectors, and production Rust code.
