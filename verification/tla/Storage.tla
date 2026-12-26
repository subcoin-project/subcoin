---- MODULE Storage ----
EXTENDS Naturals, Sequences, FiniteSets, Ledger

(* Use one lease per pool and one private batch per reservation.
   Atomic persistence, process exclusion and successful joins are assumptions.
   NONE is an untyped TLC model value so optional records compare safely. *)

CONSTANT NONE
PropIds == {1, 2}
MaxOps == 3
OpIds == 1..MaxOps
MaxGen == 3
NsIds == {0, 1, 2}
Paths == {"Delta", "Rebuild"}

EmptyOutcome ==
    [status |-> "none", gen |-> 0, tip |-> NONE, path |-> NONE]

CommittedOutcome(g, t, p) ==
    [status |-> "committed", gen |-> g, tip |-> t, path |-> p]

CancelledOutcome ==
    [status |-> "cancelled", gen |-> 0, tip |-> NONE, path |-> NONE]

IdleWriter ==
    [phase |-> "idle", opId |-> 0, prop |-> 0, attempts |-> 0]

IdleProp ==
    [status |-> "idle", target |-> NONE, baseGen |-> 0,
     baseTip |-> NONE, newUtxo |-> {}, path |-> NONE]

StaleProp ==
    [status |-> "stale", target |-> NONE, baseGen |-> 0,
     baseTip |-> NONE, newUtxo |-> {}, path |-> NONE]

NoCommitMeta ==
    [committed |-> FALSE, baseGen |-> 0, prevGen |-> 0,
     baseTip |-> NONE, prevTip |-> NONE, target |-> NONE]

PoolAllowsQuery(qLease, vLease, fault) ==
    IF fault = "sharedQuery"
    THEN qLease = NONE /\ vLease = NONE
    ELSE qLease = NONE

PoolAllowsVal(qLease, vLease, fault) ==
    IF fault = "sharedValidation"
    THEN qLease = NONE /\ vLease = NONE
    ELSE vLease = NONE

NeedsUndo(baseTip, target) ==
    ForkPoint(baseTip, target) # baseTip

ChoosePath(baseTip, target, undoRetained) ==
    IF NeedsUndo(baseTip, target) /\ ~undoRetained
    THEN "Rebuild"
    ELSE "Delta"

DeltaUndoValid(path, baseTip, target, undoRetained) ==
    (path = "Delta" /\ NeedsUndo(baseTip, target)) => undoRetained

SnapshotsFenced(nodeMode, barrier, writerPhase) ==
    nodeMode # "running" \/ barrier \/ writerPhase = "uncertain"

MutationsFenced(nodeMode, barrier, writerPhase, diskPending) ==
    \/ nodeMode # "running"
    \/ barrier
    \/ writerPhase \notin {"idle", "replayed"}
    \/ diskPending # NONE

CommitBaseFresh(baseGen, baseTip, curGen, curTip, fault) ==
    (fault = "stale") \/ (baseGen = curGen /\ baseTip = curTip)

ReferencedNamespaces(pubNs, diskNs, qLease, vLease, diskPending) ==
    {pubNs, diskNs}
      \cup (IF qLease # NONE THEN {qLease.ns} ELSE {})
      \cup (IF vLease # NONE THEN {vLease.ns} ELSE {})
      \cup (IF diskPending # NONE /\ diskPending.staged THEN {diskPending.stageNs} ELSE {})

CanRetireNs(ns, liveNs, pubNs, diskNs, qLease, vLease, diskPending) ==
    ns \in liveNs /\ ns \notin ReferencedNamespaces(pubNs, diskNs, qLease, vLease, diskPending)

PruneBlockedBy(pubGen, pubNs, diskNs, liveNs, qLease, vLease, diskPending) ==
    \/ (qLease # NONE /\ (qLease.gen < pubGen \/ qLease.ns # diskNs))
    \/ (vLease # NONE /\ (vLease.gen < pubGen \/ vLease.ns # diskNs))
    \/ (diskPending # NONE /\ diskPending.path = "Delta")
    \/ (\E ns \in liveNs \ {diskNs} :
          ns \in ReferencedNamespaces(pubNs, diskNs, qLease, vLease, diskPending))

====
