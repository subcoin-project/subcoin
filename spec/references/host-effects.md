# Integrated Observable Host Effects Supplement

Status: `proposed` (`M1b-M3`, `mainnet` `0` and default `regtest` `1`, no overrides).
Core pin: Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321` (local Subcoin guarantees; Core citations are analogies only).

This supplement integrates the bounded rule projections (`TASK-LOCAL-SPEC`, `HOST`, `SEL`, `AUTH`, `OVERLAY`, `PUB`, `REC`, `READ`, `RPC`, `PRUNE`, `SERVE`) and `RG-01..RG-10` into one deterministic host-transition grammar. It captures cross-caller linkage the isolated frames leave implicit. Traces verify modeled step semantics only; they do not prove SQLite/OS/filesystem durability, adapter wiring, full historical validity, or milestone acceptance. Event loop, task wiring, and storage adapter remain in the trust register.

## Record, Identity, and Failure Bindings

| Grammar field | Storage record / Rust boundary | Root identity / owner |
|---|---|---|
| `i<inst>:<rules>` | `node/driver` boot incarnation + `meta.rules_id` (`RulesId`) | Monotone `inst` bumps on `OPEN`; `RulesId` binds network, genesis, deployments, exceptions, validator version |
| `<mode>` | `node/driver` lifecycle (`ok`, `fenced`, `offline`, `exit`) | Driver fence and shutdown gate; `storage` holds exclusive dir lock and publication barrier |
| `g<gen>`, `<tip>@<h>`, `n<ns>`, `f<floor>` | `meta` (`generation`, `tip`, `height`, `active_ns`, `prune_floor`), `blocks`, `active`, `coins`, `undo` | `generation >= 1` never wraps (`MAX=18446744073709551615`); bumps only on published `apply` or `catalog` |
| `q<seq>/<rwm>` | `meta.op_seq`, `meta.retired_watermark`, `outcomes` | `chainstate` proposes `RequestId`; `storage` verifies prior counter; peers never choose IDs |
| `p<op>:<kind>:<base>:<dig>:<wr>` | `pending` + single-use permits (`Reserve/Catalog/Stage/Commit/Prune/CancelPermit`) | At most 1 reservation and 1 unresolved write (`wr`: `r` res, `f` fly, `u` unc) |
| `s<pns>:<base>:<cur>` | `staging` private rebuild/cursor rows (`StagePermit`) | Private namespace `pns != active_ns`; never aliases active `coins` or answers queries |
| `o<op>:<dig>:<base>:<ogen>:<res>` | `outcomes` terminal journal (>=4096 retained + `pending` + `rwm`) | Written atomically with commit; `res` in `{ap,ca,st,pr,cn}` |
| `j<jid>:<inst>:<step>:<base>:<dig>:<jst>` | `chainstate` job table + opaque `Pending` continuation | Bound to `(inst, jid, view, dig, step)`; `step` retires once consumed or cancelled |
| `l<v>/<q>[;<pid>:<pool>:<gen>:<tip>@<h>:<ns>:<pst>]` | `storage` reader pools: 2 `ValidationHandle` (`v`) + 32 `SnapshotHandle` (`q`) | Acquired under barrier via `SELECT meta`; `pst` in `{live,exp,relfail}`; 5000ms query lease |
| `fl<svc><lag>` | BIP159 limited service flag (`svc`) + strict-lead incomplete chain flag (`lag`) | `svc=1` requires 288 recent complete blocks + undo (`dist 0..=287`); never archive in pruned mode |

Failure classes stay disjoint:
- Local dispatch (`01`): malformed framing/domain, absent pinned `get_tip`, `hcand > tip.h`, unknown/mismatched `RulesId` on pin acquire.
- Local authority/reconciliation (`02`, `05` quarantine/mismatch, `06` conflict/stop): `stale_plan(02)`, `auth_reject(02)`, `retired(02)`, `no_service(02)`, `no_permit(02)`, `drop:stale_completion(02)`, `discard_reply(02)`, `context_mismatch(05)`, `quarantine(05)`, `conflict(06)`, `stop(06)`.
- Operational (`03`, `05` fence/expired/unavailable, `relfail`): `busy(03|pre_pin|val_full)`, `fenced(03)`, `unavailable(03|05)`, `expired(05)`, `rel_failed`, `exit:join_timeout_5s`.
- Consensus (`val:exclude`, `val:defer`, `val:unsupported`): emitted only from sealed worker validation, never fabricated by storage, missing data, or timeouts.

## Deterministic Trace Grammar

Each row in `conformance/dispatch/host.tsv` is `id<TAB>before<TAB>event<TAB>after<TAB>effects` (ASCII).

State record (13 space-separated tokens in fixed order):
`i<inst>:<rules> <mode> g<gen> <tip>@<h> n<ns> f<floor> q<seq>/<rwm> p<pend> s<stg> o<out> j<jobs> l<v>/<q>[;<pins>] fl<svc><lag>`
Empty `p`, `s`, `o`, `j` encode as `p-`, `s-`, `o-`, `j-`. Lists use `,` sorted by ID.

Transition rules (`eval(before, event) -> (after, effects)`), evaluated in strict precedence after the following domain and authority checks.

These are sparse one-step observations. Each symbol denotes one immutable exact record, including the network, view, input bytes and payload. A named pin belongs to exactly one pool and instance. Anonymous other leases contribute only to counts. Omitted journal entries in the retained range exist but cannot be addressed by the example. Require all entries and their before-images in a durable implementation. Bind every worker and pin to the current instance. On checked counter overflow stop before issuing effects. Unspecified fields stay unchanged.

A digest binds actual immutable request contents. Revalidate equality of the underlying ordered bytes and all active identifiers at the decision and again under the writer lock. Never accept booleans supplied by a peer as any precondition below. Bind every input, permit, completion, snapshot, cursor, result and cancellation to its original owner. Only a successful inventory, rules, generation, key and read-set check can set a projected match bit. Reject an absent or conflicting durable record and stay fenced on inconsistent storage. No transition leaves exit except a fresh verified process start. Fencing prevents new effects other than cleanup, validation of durable records, reconciliation and authorized cancellation. Diagnostic policy probes remain pure. A retry can lift a fence only if it reconciles the very same unresolved operation after all previous owners stopped and the store passed recovery. An integrity or release failure never clears this way. A pending resume clears the recovery fence only. The single pending writer still blocks competing reservations.

An RPC or peer result here is authorization to encode only. Bind a positive response to its exact read plan, key, bytes and rules at a single generation. RPC bytes use RP-01 through RP-05. For a committed publication record receipt before any reply. In the compact notation reply:ok expands to match receipt then enqueue the reply. announce:tip means enqueue a notification only. Log each enqueue, transport handoff and external observation separately, in that order per channel. An effect can be dropped or interrupted between any two of these events. No handoff holds a snapshot or write transaction. No delivery can alter the durable result.


1. `RESERVE(kind,base,dig,plan_ok,bi_ok)` (`kind` in `{ap,ca,st,pr}`). For cancellation use the existing pending identity.
   - `mode==offline` -> `err:unavailable(05)`; `mode!=ok` -> `err:fenced(03)`.
   - `p!=p-` -> `err:busy(03)`.
   - `base!=g` or `plan_ok==0` -> `err:stale_plan(02)`.
   - `bi_ok==0` -> `err:quarantine(05)`.
   - (`kind in {ap,ca}` and `g==MAX`) or `seq==MAX` -> `err:stop(06)`.
   - Else `seq'=seq+1`, `p'=p<seq'>:<kind>:<base>:<dig>:r`, `g` unchanged; `persist:reserve(op=<seq'>);permit:mint(<kind>,op=<seq'>)`.

2. `PUB(op,kind,cut,pok,gok,biok,arg)` (`cut` in `{0,1,2}`):
   - Bad enum/bool -> `err:dispatch(01)`.
   - For `ap,ca,st,pr`: require `mode==ok`, `p` matches `(op,kind)`, `p.base==g`, `pok==1`, `gok==1`; else `err:auth_reject(02)`.
   - For `cn`: require `mode in {ok,fenced}`, `p.op==op`, `pok==1`, `gok==1` (checked against current `g`, allowing cancel of stale-base pending ops during reconcile); else `err:auth_reject(02)`.
   - Check again that the instance, rules, permit type, sequence, operation digest, current and pending bases and authority match. For cancel bind both old and current bases. Staging must use a fresh unused namespace or its next exact cursor with the same private target and base. Never skip, alias or resume on a changed base. For a namespace swap require a complete independently validated Rebuild and identical selected target. A catalog receipt changes no active data. Recompute lag from the selected eligible winner and incomplete work after every catalog change and apply. In these catalog examples lag is unchanged. A prune can only advance one contiguous floor step with a fresh HE-08 retention recheck under the barrier. Exclude only its own matching pending operation from the mask. Refuse any failed check as `err:auth_reject(02)`.
   - `biok==0` -> `err:quarantine(05)`.
   - `kind in {ap,ca}` and `g==MAX` -> `err:stop(06)`.
   - `cut==0` -> state unchanged; `pub:no_commit(op=<op>)`.
   - `cut in {1,2}` -> atomic commit under publication barrier: `p'=p-`;
     - `ap` (`arg=<tip>@<h>:<ns>:<svc>:<lag>`): `g'=g+1`, `t'=tip`, `n'=ns`, if `ns!=n` then `s'=s-`, `fl'=<svc><lag>`.
     - `ca` (`arg=-`): `g'=g+1`.
     - `st` (`arg=<pns>:<cur>`): `g'=g`, `s'=s<pns>:<g>:<cur>`.
     - `pr` (`arg=<floor>`): `g'=g`, `f'=floor`.
     - `cn` (`arg=-`): `g'=g`; if `mode==fenced` and no `relfail` in `l`, `mode'=ok`.
     Append `<op>:<p.dig>:<p.base>:<g'>:<kind>` to `o`.
     - `cut==1`: `mode'=fenced`; `barrier:commit(op=<op>,g=<g'>,res=<kind>);fence:uncertain` (no reply/announce).
     - `cut==2`: `barrier:commit(op=<op>,g=<g'>,res=<kind>);reply:ok(op=<op>,g=<g'>)` plus `;announce:tip(<t'>,g=<g'>)` iff `kind==ap`, plus `;fence:cleared` iff `mode` changed `fenced->ok`.

3. `RETRY(op,dig,recon)`:
   - `mode==offline` -> `err:unavailable(05)`.
   - `op<=rwm` -> `err:retired(02)`.
   - `op` in `o`: if `o[op].dig!=dig` -> `err:conflict(06)`; else replay `reply:replay(op=<op>,g=<o[op].ogen>,res=<o[op].res>)`, and if `mode==fenced` and `p==p-` and no `relfail` in `l`, set `mode'=ok` and append `;fence:cleared`.
   - `p.op==op`: if `p.dig!=dig` -> `err:conflict(06)`; else if `p.base==g` and `recon==1` -> set `p.wr=r`, if `mode==fenced` and no `relfail` set `mode'=ok`, emit `reconcile:resume(op=<op>,g=<g>)` (+ `;fence:cleared` if lifted); else `reconcile:need_cancel(op=<op>)`.
   - `op<=seq` -> `err:retired(02)`; else `reconcile:fresh(op=<op>)`.

4. `VAL_DONE(jid,inst,step,rules,base,dig,dec)` (`dec` in `{ok,need,rej,def,unsup}`):
   - Unknown `jid`, `inst!=state.inst`, `step!=j[jid].step`, or `inst!=j[jid].inst`, `dig!=j[jid].dig`, or `jst!=run` -> `drop:stale_completion(02)`.
   - `rules!=state.rules` or `base!=g` or `base!=j[jid].base` -> remove `jid`; `reject:context_mismatch(05);job:retire(<jid>)`.
   - `need`: `jst'=need`; `read:val_need(<jid>,step=<step>)`.
   - `ok`/`rej`/`def`/`unsup`: remove `jid`; emit `val:sealed(<jid>,g=<base>,dig=<dig>)` / `val:exclude(<dig>)` / `val:defer(<dig>)` / `val:unsupported(<dig>)`.

5. `READ_DONE(jid,inst,step,pgen,ogen,kok,vkind)` (`vkind` in `{unavail,abs,pres}`):
   - Unknown `jid`, `inst!=state.inst`, `step!=j[jid].step`, or `inst!=j[jid].inst` or `jst!=need` -> `drop:stale_completion(02)`.
   - `j[jid].base!=pgen` or `pgen!=ogen` or `ogen!=g` or `kok==0` -> remove `jid`; `err:stale_read(02);job:retire(<jid>)`.
   - `vkind==unavail` -> remove `jid`; `err:unavailable(03);job:suspend(<jid>)`.
   - Else `step'=step+1`, `jst'=run`; `val:resume(<jid>,step=<step'>)`.

6. `CANCEL_JOB(jid)`:
   - If `jid` in `j`, remove `jid` (`job:cancelled(<jid>)`); else `drop:unknown_job(02)`.

7. `PIN_ACQ(pid,pool,rules)` (`pool` in `{v,q}`):
   - `rules!=state.rules` or duplicate live pin ID -> `err:dispatch(01)`; `mode!=ok` -> `err:unavailable(05)`.
   - `pool==q` and `q>=32` -> `err:busy(pre_pin)`; `pool==v` and `v>=2` -> `err:busy(val_full)`.
   - Else increment pool count, append `<pid>:<pool>:<g>:<t>:<n>:live`; `barrier:pin(<pid>,<pool>,g=<g>,n=<n>)`.

8. `PIN_REL(pid,joined)`:
   - Missing `pid` -> `err:dispatch(01)`.
   - `joined==1` -> remove `pid`, decrement pool count; `release:ok(<pid>)`.
   - `joined==0` -> set `pid.pst=relfail`, keep count occupied (never close live FD), `mode'=fenced`; `err:rel_failed(<pid>);fence:prune_and_work`.

9. `RPC_REQ(req_id,raw_ok)`:
   - A zero request ID makes raw_ok false. `raw_ok==0` -> `rpc:pre_pin(malformed)`; `mode!=ok` -> `rpc:pre_pin(id=<req_id>,unavailable)`; `q>=32` -> `rpc:pre_pin(id=<req_id>,busy)`; else `rpc:admit(id=<req_id>)`.

10. `QRY_READ(pid,qkind,req_id,age,ogen,kok,vkind,hreq)`. Before evaluating a read, reject zero identity, zero generation, non-query pin, a repeated completion, or any non-live named lease with `err:dispatch(01)`. Compute age in milliseconds from the pin using the monotonic clock. A stale lease cannot become live. Each accepted answer consumes its read plan. Release the pin separately.
    - RPC (`qkind in {tip,hdr,coin}`), composing `TASK-LOCAL-READ` then `TASK-LOCAL-RPC`:
      1. Missing `pid` -> `err:dispatch(01)`.
      2. `age>=5000` -> `pid.pst=exp`; `rpc:post_pin(id=<req_id>,g=<pin.gen>,expired);cancel:pin(<pid>)`.
      3. `ogen!=pin.gen` or `g<pin.gen` or `kok==0` -> `err:discard_reply(02)`.
      4. `vkind==unavail` -> `rpc:post_pin(id=<req_id>,g=<pin.gen>,unavailable)`.
      5. `vkind==abs`: if `qkind==tip` -> `err:dispatch(01)`; else `rpc:post_pin(id=<req_id>,g=<pin.gen>,absent)`.
      6. `vkind==pres` -> `rpc:ok(id=<req_id>,g=<pin.gen>,t=<pin.tip>,k=<qkind>)` (never rebinds to `g`).
    - Peer `ServeBlock` (`qkind==blk`), composing `TASK-LOCAL-SERVE` + M3 serving:
      1. Let `ph` be `pin.tip` height (or `t` height if unpinned). If `svc==0` or `kok==0` or `hreq>ph` or `(ph-hreq)>=288` -> `peer:no_service(02)`.
      2. If `age>=5000` -> set `pid.pst=exp` (if present); `peer:expired(05);cancel:pin(<pid>)`.
      3. If `pid` missing or `pid.pst!=live` -> `peer:unavailable(03)`. If `vkind!=pres`, `ogen!=pin.gen`, `g<pin.gen`, failed body/witness verification, or `hreq` below the pinned floor -> set `svc'=0`; `peer:unavailable(03);suspend_svc;trigger_rec`.
      4. Else `peer:serve_auth(00,g=<pin.gen>,h=<hreq>);verify_then_release_before_io`.

11. `UNCERTAIN(op,join_ms)`:
    - Clear `j'=j-`; if `p.op==op`, set `p.wr=u`.
    - `join_ms<=5000` -> `mode'=fenced`; `fence:all;interrupt:sqlite;cancel:jobs;join:ok`.
    - `join_ms>5000` -> `mode'=exit` (live handles untouched); `fence:all;interrupt:sqlite;cancel:jobs;exit:join_timeout_5s`.

12. `CRASH`:
    - `mode'=fenced`, `j'=j-`, `l'=l0/0`, if `p!=p-` reset `p.wr=r`; `crash:volatile_lost`.

13. `OPEN(lock_ok,integ_ok,win_ok)`:
    - Require confirmed termination of old owners by join or process death. Otherwise refuse to open. The trace starts at durable reload. The service input win_ok means all of configured limited profile, complete verified window, successful recovery and no unresolved operation. Suppress it throughout reconciliation.
    - `inst'=inst+1`, `j'=j-`, `l'=l0/0`, if `p!=p-` reset `p.wr=r`.
    - `lock_ok==0` or `integ_ok==0` -> `mode'=offline`, `svc'=0`; `err:unavailable(05);keep_offline`.
    - Else `svc'=win_ok`; if `p!=p-` -> `mode'=fenced`, `open:need_reconcile(i=<inst'>,op=<p.op>,svc=<win_ok>)`; else `mode'=ok`, `open:ok(i=<inst'>,g=<g>,svc=<win_ok>)`.

14. `PRUNE_CHK(hcand,perm,rb)`. Only a policy calculation. Even delete_ok grants no permit. Recheck protection under PUB.
    - `mask = b0 + 2*b1 + 4*b2 + 8*b3` (`b0=(v+q>0)`, `b1=(p!=p-)`, `b2=rb`, `b3=(any relfail in l)`).
    - `hcand>tip.h` -> `err:dispatch(01)`; `perm==0` -> `err:no_permit(02)`.
    - `d=tip.h-hcand`: if `d>=288` and `mask==0` -> `prune:delete_ok(h=<hcand>,d=<d>)`; else `prune:retain(h=<hcand>,d=<d>,m=<mask>)`.

15. `REORG_PLAN(target,fork_h,hist_ok,bip30[,undo_ok,side_ok,bytes])`. Planning creates no durable state. The bracketed fields default to 1,1,0. All flags derive from the authenticated candidate paths. The first needed disconnected body is at fork_h+1. If any disconnect crosses below the floor, required undo is missing or an exact repeat is crossed, propose Rebuild. With missing reconstruction input or side material, retain the active state, recompute lag (strict lead in these traces) and emit `reorg:unavailable(keep_active);need_hist_sorted`. Otherwise emit `reorg:propose_rebuild(fork=<fork_h>)` for Rebuild. A separate authorized stage initializes its cursor. In Delta use `reorg:delta_staged(fork=<fork_h>)` when either suffix exceeds 16 blocks or the next projected footprint reaches 134217728 bytes. Otherwise use `reorg:delta_mem(fork=<fork_h>)`.

16. `RESERVE_CUT(kind,base,dig,plan_ok,bi_ok,cut)` uses rule 1 checks. At cut 0 leave no pending operation or permit and emit `reserve:rolled_back`. At cut 1 persist the reservation, set p.wr=u and fence with `persist:reserve(op=<id>);fence:uncertain` without minting. At cut 2 follow rule 1. `DISPATCH(op)` consumes the matching one-use permit in mode ok, changing p.wr from r to f and emitting `dispatch:once(op=<id>)`. Reject a repeated dispatch with `err:auth_reject(02)`. PUB on r includes this dispatch. On f it processes the same in-flight request, never a second dispatch. A known rollback releases the in-flight slot and requires a newly authorized retry.

## HE-01 Operation Identity and Retry

Cases: `HE01-01`, `HE01-02`, `HE01-03`, `HE01-04`, `HE01-05`.
Links `TASK-LOCAL-AUTH`, `TASK-LOCAL-PUB`, and `TASK-LOCAL-REC`. `RESERVE` allocates `seq+1` and writes `pending` without bumping `generation` (`HE01-01`). `RETRY` against `outcomes` replays the saved `outcome_gen` even after the active chain moved and lifts a cleared-pending fence (`HE01-02`), rejects digest reuse with `06` (`HE01-03`), and rejects retired IDs `<= rwm` with `02` (`HE01-04`). A fresh `RESERVE` from an old generation still fails `stale_plan(02)` even when the same tip hash recurs (`HE01-05`).

## HE-02 Stale Completions and Job Lifecycle

Cases: `HE02-01`, `HE02-02`, `HE02-03`.
Links `TASK-LOCAL-HOST` with `Validation dispatch`. Worker completions carrying a prior boot incarnation (`HE02-01`) or a consumed `step` (`HE02-02`) drop silently with `02`. A live `(jid,inst,step)` completion whose pinned `base` lags the committed generation fails `context_mismatch(05)` and retires the job (`HE02-03`).

## HE-03 Pins, Pool Isolation, and Writer Authority

The driver classifies a fenced request as 03 in TASK-LOCAL-HOST. PIN_ACQ and RPC_REQ express the downstream unavailable observation. No pending writer or failed pin can be bypassed.

Cases: `HE03-01`, `HE03-02`, `HE03-03`, `HE03-04`.
Links `TASK-LOCAL-HOST`, `TASK-LOCAL-AUTH`, and `TASK-LOCAL-READ`. Saturating all 32 shared query leases rejects query 33 with pre-pin `busy` (`HE03-01`) while both dedicated validation handles remain acquirable (`HE03-02`). An outstanding `pending` reservation freezes competing admissions with `03` (`HE03-03`). Storage rechecks before-images inside its write transaction and quarantines mismatches with `05` without mutating active state (`HE03-04`).

## HE-04 Atomic Publication and Staging

Cases: `HE04-01`, `HE04-02`, `HE04-03`, `HE04-04`.
Links `TASK-LOCAL-PUB` and `TASK-LOCAL-SPEC`. Committed `apply` (`cut=2`) bumps `generation`, updates `tip`, records `outcomes`, replies, and emits `announce:tip` (`HE04-01`). Committed `catalog` bumps `generation` without altering `tip` or announcing (`HE04-02`). Committed `stage` advances the private rebuild cursor `s` without bumping `generation` or exposing staged rows (`HE04-03`). Durable `cut=1` (reply lost) commits atomically, fences the host, and suppresses reply and announcement until reconciliation (`HE04-04`).

## HE-05 Crash, Timeout, and Shutdown Fencing

Cases: `HE05-01`, `HE05-02`, `HE05-03`.
Links `TASK-LOCAL-HOST` and `TASK-LOCAL-REC`. Uncertain write completion fences admissions, requests SQLite interrupt, cancels queued jobs, and joins workers within 5000ms before closing handles (`HE05-01`). Exceeding 5000ms forces process exit without closing live worker descriptors (`HE05-02`). While fenced, new snapshot acquisitions fail `unavailable(05)` (`HE05-03`).

## HE-06 Restart and Durable Reconciliation

Cases: `HE06-01`, `HE06-02`, `HE06-03`, `HE06-04`.
Links `TASK-LOCAL-REC` and `TASK-LOCAL-PUB`. Failed lock or integrity checks on `OPEN` increment `inst`, disable `svc`, and stay `offline` with `05`, never opening blank state (`HE06-01`). Intact open with broken 288-block undo disables `svc` and stays `fenced` while `pending` exists (`HE06-02`). Matching `pending` on the same base with reconstructible inputs resumes and clears the fence (`HE06-03`); otherwise `CancelPermit` durably cancels the stale-base `pending` record under fence without bumping `generation` (`HE06-04`).

## HE-07 Pinned Queries, RPC, and Peer Block Serving

Cases: `HE07-01`, `HE07-02`, `HE07-03`, `HE07-04`.
Links `TASK-LOCAL-READ`, `TASK-LOCAL-RPC`, and `TASK-LOCAL-SERVE`. Pinned reads acquired under the publication barrier remain valid at `age=4999ms` across newer commits without rebinding (`HE07-01`), whereas `age=5000ms` expires with `05` before generation mismatch checks (`HE07-02`). Peer `ServeBlock` applies policy cutoff `distance>=288` (`no_service(02)`) before `expired(05)` (`HE07-03`), and missing retained body data inside an advertised window returns `unavailable(03)`, drops `svc` to `0`, and triggers recovery (`HE07-04`).

## HE-08 Retention and reconstruction

Use rules 14 and 15. With a tip at height 300, height 13 is protected. A fork at 12 can still use all 288 retained undo records. A fork at 11 cannot. Test both directions and the independent staging cap.

## HE-09 Cancellation

Apply rules 5, 6, 8 and 14. Suspension removes the live continuation and retains only a request for missing material. A failed lease release protects the data until all owners stop.
