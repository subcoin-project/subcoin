# TASK-LOCAL-SPEC Observable Trace Contract

## Metadata

- **Task ID** `TASK-LOCAL-SPEC`
- **Format ID** `FMT-LOCAL-SPEC`
- **Evidence ID** `EV-LOCAL-SPEC`
- **Owner** `spec/protocol.md` (`RefineTrace`, Subcoin guarantee, M1b to M3)
- **Status** `proposed`
- **Applicability** Mainnet (`00`) and default regtest (`01`), all observable emissions
- **Dependencies** `RulesId`, sealed consensus deltas, chainstate permit authority, `TASK-LOCAL-HOST`
- **Inputs** Contract v1 6-byte deterministic frame
- **Proof obligations** `P0` neutral trace refinement, initialization, induction, explicit bounds, and executable forward simulation including errors. `X1` legal trace, extra effect, stale observation, and duplicate checks
- **Activation context** Genesis onward on mainnet (`00`) and default regtest (`01`), no overrides. Stored approvals cannot cross distinct `RulesId` values (network, genesis, deployments, exceptions, validation version)
- **Core location and status** Local Subcoin guarantee, not Core consensus. Core analogue `C/src/validation.cpp#L2292-L2315` (`ConnectBlock`, especially `C/src/validation.cpp#L2305-L2315` on upgrade check limits), `C` fixed at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`. Seed test `feature_block.py` is an analogue only
- **Exclusions** Undiscovered branches, block arrival liveness, throughput, artifact serving, universal Core equivalence, and unverified crypto, compiler, OS, or adapter internals

## FMT-LOCAL-SPEC

Contract v1 test-only little-endian raw-byte frame, exact length 6 bytes, no trailing bytes.

- Byte 0 `version` (`u8`) `01`
- Byte 1 `network` (`u8`) `00` mainnet or `01` default regtest, no overrides
- Byte 2 `action` (`u8`) `00` read reply, `01` durable publication, `02` outbound scheduling
- Byte 3 `hasAuthorizedDecision` (`u8`) boolean `00` or `01`
- Byte 4 `observationExact` (`u8`) boolean `00` or `01`
- Byte 5 `duplicateEmission` (`u8`) boolean `00` or `01`

Returns one hex tag byte, empty task payload, no other effects, fixed precedence.

1. Length `!= 6` or any field outside its stated domain returns `01`
2. `hasAuthorizedDecision == 00` returns `02`
3. `observationExact == 00` returns `05`
4. `duplicateEmission == 01` returns `06`
5. Otherwise returns `00`

Contract v1 tags `03` (missing context) and `04` (future time) are unused here.

## Predicate, State, and Effects

Pure rule-level predicate with no host calls, state mutation, or side effects. Output `00` checks one projected observable step and never implies full historical chain validity.

Consensus failures (reject, defer, unsupported) stay distinct from operational failures (conflict, uncertain write, expired snapshot, unavailable data) and local dispatch failures (`01`, `02`, `05`, `06`).

Trust relies on assumptions A1 (reviewed rules and crypto contracts), A2 (Verus, compiler, runtime semantics), A3 (single writer, atomic isolated storage, truthful sync, no undetected rollback), and A4 (host validates stale peers, RPC, clocks, and worker order).

## Normative Clauses

- `R-LOCAL-SPEC-01` Every finite execution under A1 through A4 projects to one permitted history in observable order while unobservable steps may stutter.
- `R-LOCAL-SPEC-02` Every committed generation names a valid chain, checked chainwork, shared deployment context, and exact live coin set.
- `R-LOCAL-SPEC-03` Every read reply (`action 00`) observes one committed generation active during invocation without mixing old coins with a newer tip.
- `R-LOCAL-SPEC-04` Every durable publication (`action 01`) uses a single-use chainstate permit rechecked against the eligible winner and expected generation after every async step.
- `R-LOCAL-SPEC-05` Every outbound tip announcement (`action 02`) names an already committed generation and never mints validation or commit authority.
- `R-LOCAL-SPEC-06` Recovery preserves the acknowledged transition prefix while later generations may legitimately reorganize that chain.
- `R-LOCAL-SPEC-07` Replayed outcomes require a new delivery identity so duplicate emissions fail with `06`, while external consumers order by generation without expecting exactly-once transport.
- `R-LOCAL-SPEC-08` Consensus returns sealed deltas, chainstate selects and permits, storage executes checked atomic writes, and adapters hold no validation or selection state.
- `R-LOCAL-SPEC-09` Framing errors (`01`) precede unauthorized (`02`), wrong observation (`05`), and duplicate emission (`06`).
- `R-LOCAL-SPEC-10` A valid `00` projection verifies single-step trace compliance only and does not prove full historical validity or physical adapter soundness.

## Field Annotation Examples

- Positive `version=01, network=00, action=00, hasAuthorizedDecision=01, observationExact=01, duplicateEmission=00` yields `00`
- Framing `version=01, network=02, action=00, hasAuthorizedDecision=01, observationExact=01, duplicateEmission=00` yields `01`
- Unauthorized `version=01, network=01, action=01, hasAuthorizedDecision=00, observationExact=00, duplicateEmission=01` yields `02`
- Stale observation `version=01, network=00, action=00, hasAuthorizedDecision=01, observationExact=00, duplicateEmission=01` yields `05`
- Duplicate `version=01, network=00, action=02, hasAuthorizedDecision=01, observationExact=01, duplicateEmission=01` yields `06`
