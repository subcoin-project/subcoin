---- MODULE Node ----
EXTENDS Naturals, Sequences, FiniteSets, Ledger, Storage

(* A single driver interleaves one writer and two proposal slots.
   Slot 1 tries A then C. Slot 2 can race with B or either invalid block.
   MaxFaultEvents bounds the total crashes, cancellations and lost replies.
   Successful storage and available evidence are progress assumptions. *)

CONSTANTS
    Fault,
    AllowCrash,
    AllowCancel,
    AllowLostAck,
    AllowPressure,
    AllowInvalid,
    MaxFaultEvents

VARIABLES
    diskTip, diskUtxo, diskGen, diskNs, liveNs, undoRetained,
    nextOpId, diskPending, diskOutcome, applyCount, requests, commitMeta,
    barrier, pubTip, pubUtxo, pubGen, pubNs,
    qLease, vLease, overlapDir, qStarved, vStarved, lastQueryReply,
    nodeMode, boot, writer, prop, pruneState, cancelsDone, lostAcksDone

diskVars ==
    <<diskTip, diskUtxo, diskGen, diskNs, liveNs, undoRetained,
      nextOpId, diskPending, diskOutcome, applyCount, commitMeta>>

\* The external caller retains immutable requests and delivery history across crashes.
preserved == <<diskVars, requests>>

pubVars ==
    <<barrier, pubTip, pubUtxo, pubGen, pubNs>>

leaseVars ==
    <<qLease, vLease, overlapDir, qStarved, vStarved, lastQueryReply>>

ctrlVars ==
    <<nodeMode, boot, writer, prop, pruneState, cancelsDone, lostAcksDone>>

vars ==
    <<diskTip, diskUtxo, diskGen, diskNs, liveNs, undoRetained,
      nextOpId, diskPending, diskOutcome, applyCount, requests, commitMeta,
      barrier, pubTip, pubUtxo, pubGen, pubNs,
      qLease, vLease, overlapDir, qStarved, vStarved, lastQueryReply,
      nodeMode, boot, writer, prop, pruneState, cancelsDone, lostAcksDone>>

FaultCount == boot + cancelsDone + lostAcksDone

AllowedTargets(p) ==
    IF p = 1 THEN
        IF pubTip = "P" THEN {"A"}
        ELSE IF pubTip \in {"A", "B"} THEN {"C"}
        ELSE {}
    ELSE
        IF pubTip = "P" THEN {"B"}
        ELSE IF pubTip = "A" THEN
            IF AllowInvalid THEN {"B", "BadCtx", "BadDup"} ELSE {"B"}
        ELSE {}

Init ==
    /\ diskTip = "P"
    /\ diskUtxo = UtxoAtP
    /\ diskGen = 0
    /\ diskNs = 0
    /\ liveNs = {0}
    /\ undoRetained = TRUE
    /\ nextOpId = 1
    /\ diskPending = NONE
    /\ diskOutcome = [id \in OpIds |-> EmptyOutcome]
    /\ requests = [id \in OpIds |-> NONE]
    /\ applyCount = [id \in OpIds |-> 0]
    /\ commitMeta = NoCommitMeta
    /\ barrier = FALSE
    /\ pubTip = "P"
    /\ pubUtxo = UtxoAtP
    /\ pubGen = 0
    /\ pubNs = 0
    /\ qLease = NONE
    /\ vLease = NONE
    /\ overlapDir = "none"
    /\ qStarved = FALSE
    /\ vStarved = FALSE
    /\ lastQueryReply = NONE
    /\ nodeMode = "running"
    /\ boot = 0
    /\ writer = IdleWriter
    /\ prop = [p \in PropIds |-> IdleProp]
    /\ pruneState = "idle"
    /\ cancelsDone = 0
    /\ lostAcksDone = 0

StartQuery ==
    /\ ~SnapshotsFenced(nodeMode, barrier, writer.phase)
    /\ qLease = NONE
    /\ ~qStarved
    /\ IF PoolAllowsQuery(qLease, vLease, Fault)
       THEN /\ qLease' = [boot |-> boot, gen |-> pubGen, tip |-> pubTip,
                          utxo |-> pubUtxo, ns |-> pubNs]
            /\ overlapDir' = IF vLease # NONE THEN "v_first" ELSE "none"
            /\ lastQueryReply' = NONE
            /\ UNCHANGED qStarved
       ELSE /\ qStarved' = TRUE
            /\ UNCHANGED <<qLease, overlapDir, lastQueryReply>>
    /\ UNCHANGED <<preserved, pubVars, vLease, vStarved, ctrlVars>>

FinishQuery ==
    /\ nodeMode \in {"running", "drain"}
    /\ qLease # NONE
    /\ lastQueryReply' = [boot |-> qLease.boot, gen |-> qLease.gen,
                          tip |-> qLease.tip, utxo |-> qLease.utxo,
                          pubTipAtReply |-> pubTip, pubGenAtReply |-> pubGen]
    /\ qLease' = NONE
    /\ overlapDir' = "none"
    /\ pruneState' = "idle"
    /\ UNCHANGED <<preserved, pubVars, vLease, qStarved, vStarved,
                   nodeMode, boot, writer, prop, cancelsDone, lostAcksDone>>

StartValRead(p, t) ==
    /\ ~SnapshotsFenced(nodeMode, barrier, writer.phase)
    /\ vLease = NONE
    /\ ~vStarved
    /\ prop[p].status = "idle"
    /\ t \in AllowedTargets(p)
    /\ IF PoolAllowsVal(qLease, vLease, Fault)
       THEN /\ vLease' = [boot |-> boot, gen |-> pubGen, tip |-> pubTip,
                          utxo |-> pubUtxo, ns |-> pubNs, prop |-> p]
            /\ overlapDir' = IF qLease # NONE THEN "q_first" ELSE "none"
            /\ prop' = [prop EXCEPT ![p] = [status |-> "reading", target |-> t,
                                            baseGen |-> pubGen, baseTip |-> pubTip,
                                            newUtxo |-> {}, path |-> NONE]]
            /\ UNCHANGED vStarved
       ELSE /\ vStarved' = TRUE
            /\ UNCHANGED <<vLease, overlapDir, prop>>
    /\ UNCHANGED <<preserved, pubVars, qLease, qStarved, lastQueryReply,
                   nodeMode, boot, writer, pruneState, cancelsDone, lostAcksDone>>

FinishValRead(p) ==
    /\ nodeMode \in {"running", "drain"}
    /\ vLease # NONE
    /\ vLease.prop = p
    /\ prop[p].status = "reading"
    /\ LET t == prop[p].target
           path == ChoosePath(vLease.tip, t, undoRetained)
           res == IF path = "Delta"
                  THEN DeltaReconstruct(vLease.tip, vLease.utxo, t, Fault)
                  ELSE RebuildReconstruct(t, Fault)
           admit == Choose(vLease.tip, t, res.ok) = t
       IN  prop' = [prop EXCEPT ![p] =
                     IF vLease.gen # pubGen THEN [prop[p] EXCEPT !.status = "late"]
                     ELSE IF admit
                     THEN [status |-> "ready", target |-> t,
                           baseGen |-> vLease.gen, baseTip |-> vLease.tip,
                           newUtxo |-> res.utxo, path |-> path]
                     ELSE [prop[p] EXCEPT !.status = "rejected"]]
    /\ vLease' = NONE
    /\ overlapDir' = "none"
    /\ pruneState' = "idle"
    /\ UNCHANGED <<preserved, pubVars, qLease, qStarved, vStarved, lastQueryReply,
                   nodeMode, boot, writer, cancelsDone, lostAcksDone>>

ResetProp1 ==
    /\ nodeMode = "running"
    /\ prop[1].status \in {"stale", "late", "rejected"}
    /\ prop' = [prop EXCEPT ![1] = IdleProp]
    /\ UNCHANGED <<preserved, pubVars, leaseVars,
                   nodeMode, boot, writer, pruneState, cancelsDone, lostAcksDone>>

Reserve(p) ==
    /\ ~MutationsFenced(nodeMode, barrier, writer.phase, diskPending)
    /\ prop[p].status = "ready"
    /\ nextOpId <= MaxOps
    /\ LET pr == prop[p]
           fresh == CommitBaseFresh(pr.baseGen, pr.baseTip, pubGen, pubTip, Fault)
           undoOk == DeltaUndoValid(pr.path, pr.baseTip, pr.target, undoRetained)
           stageNs == IF pr.path = "Rebuild" THEN diskNs + 1 ELSE diskNs
       IN  IF fresh /\ undoOk
           THEN /\ diskPending' = [opId |-> nextOpId, prop |-> p,
                                   baseGen |-> pr.baseGen, baseTip |-> pr.baseTip,
                                   target |-> pr.target, newUtxo |-> pr.newUtxo,
                                   path |-> pr.path, staged |-> FALSE, stageNs |-> stageNs]
                /\ requests' = [requests EXCEPT ![nextOpId] =
                     [base |-> pr.baseGen, target |-> pr.target, path |-> pr.path,
                      issued |-> boot, deliveries |-> 1, lost |-> FALSE, answer |-> NONE]]
                /\ nextOpId' = nextOpId + 1
                /\ writer' = [phase |-> "reserved", opId |-> nextOpId,
                              prop |-> p, attempts |-> 1]
                /\ prop' = [prop EXCEPT ![p].status = "in_flight"]
                /\ lastQueryReply' = NONE
           ELSE /\ prop' = [prop EXCEPT ![p] = StaleProp]
                /\ UNCHANGED <<diskPending, nextOpId, writer, lastQueryReply, requests>>
    /\ UNCHANGED <<diskTip, diskUtxo, diskGen, diskNs, liveNs, undoRetained,
                   diskOutcome, applyCount, commitMeta, pubVars,
                   qLease, vLease, overlapDir, qStarved, vStarved,
                   nodeMode, boot, pruneState, cancelsDone, lostAcksDone>>

StageBatch ==
    /\ nodeMode = "running"
    /\ writer.phase = "reserved"
    /\ diskPending # NONE
    /\ ~diskPending.staged
    /\ ~barrier
    /\ diskPending' = [diskPending EXCEPT !.staged = TRUE]
    /\ liveNs' = IF diskPending.path = "Rebuild"
                 THEN liveNs \cup {diskPending.stageNs}
                 ELSE liveNs
    /\ writer' = [writer EXCEPT !.phase = "staged"]
    /\ UNCHANGED <<diskTip, diskUtxo, diskGen, diskNs, undoRetained, nextOpId,
                   diskOutcome, applyCount, requests, commitMeta, pubVars, leaseVars,
                   nodeMode, boot, prop, pruneState, cancelsDone, lostAcksDone>>

CancelPending ==
    /\ AllowCancel
    /\ cancelsDone < 1
    /\ FaultCount < MaxFaultEvents
    /\ nodeMode = "running"
    /\ writer.phase \in {"reserved", "staged"}
    /\ diskPending # NONE
    /\ ~barrier
    /\ diskOutcome' = [diskOutcome EXCEPT ![diskPending.opId] = CancelledOutcome]
    /\ liveNs' = IF diskPending.path = "Rebuild" /\ diskPending.staged
                 THEN liveNs \ {diskPending.stageNs}
                 ELSE liveNs
    /\ diskPending' = NONE
    /\ writer' = IdleWriter
    /\ prop' = [prop EXCEPT ![writer.prop] = IdleProp]
    /\ pruneState' = "idle"
    /\ cancelsDone' = cancelsDone + 1
    /\ UNCHANGED <<diskTip, diskUtxo, diskGen, diskNs, undoRetained, nextOpId,
                   applyCount, requests, commitMeta, pubVars, leaseVars,
                   nodeMode, boot, lostAcksDone>>

CommitWriteDurable ==
    /\ nodeMode = "running"
    /\ writer.phase = "staged"
    /\ diskPending # NONE
    /\ diskPending.staged
    /\ ~barrier
    /\ diskPending.opId = writer.opId
    /\ CommitBaseFresh(diskPending.baseGen, diskPending.baseTip, diskGen, diskTip, Fault)
    /\ LET op == diskPending
           newGen == diskGen + 1
       IN  /\ diskTip' = op.target
           /\ diskUtxo' = op.newUtxo
           /\ diskGen' = newGen
           /\ diskNs' = op.stageNs
           /\ diskPending' = NONE
           /\ diskOutcome' = [diskOutcome EXCEPT ![op.opId] =
                                CommittedOutcome(newGen, op.target, op.path)]
           /\ applyCount' = [applyCount EXCEPT ![op.opId] = @ + 1]
           /\ commitMeta' = [committed |-> TRUE, baseGen |-> op.baseGen,
                             prevGen |-> diskGen, baseTip |-> op.baseTip,
                             prevTip |-> diskTip, target |-> op.target]
           /\ writer' = [writer EXCEPT !.phase = "committing"]
           /\ IF Fault = "partial"
              THEN /\ pubTip' = op.target
                   /\ barrier' = FALSE
                   /\ UNCHANGED <<pubUtxo, pubGen, pubNs>>
              ELSE /\ barrier' = TRUE
                   /\ UNCHANGED <<pubTip, pubUtxo, pubGen, pubNs>>
    /\ UNCHANGED <<requests, liveNs, undoRetained, nextOpId, leaseVars,
                   nodeMode, boot, prop, pruneState, cancelsDone, lostAcksDone>>

PublishAck ==
    /\ nodeMode = "running"
    /\ writer.phase = "committing"
    /\ pubTip' = diskTip
    /\ pubUtxo' = diskUtxo
    /\ pubGen' = diskGen
    /\ pubNs' = diskNs
    /\ barrier' = FALSE
    /\ writer' = IdleWriter
    /\ prop' = [prop EXCEPT ![writer.prop] = IdleProp]
    /\ pruneState' = "idle"
    /\ UNCHANGED <<preserved, leaseVars, nodeMode, boot, cancelsDone, lostAcksDone>>

PublishLostAck ==
    /\ AllowLostAck
    /\ writer.attempts < 2
    /\ lostAcksDone < 1
    /\ FaultCount < MaxFaultEvents
    /\ nodeMode = "running"
    /\ writer.phase = "committing"
    /\ pubTip' = diskTip
    /\ pubUtxo' = diskUtxo
    /\ pubGen' = diskGen
    /\ pubNs' = diskNs
    /\ barrier' = FALSE
    /\ writer' = [writer EXCEPT !.phase = "uncertain"]
    /\ pruneState' = "idle"
    /\ lostAcksDone' = lostAcksDone + 1
    /\ requests' = [requests EXCEPT ![writer.opId].lost = TRUE]
    /\ UNCHANGED <<diskVars, leaseVars, nodeMode, boot, prop, cancelsDone>>

\* The fixed rules and deterministic bodies bind each (base, target, path).
ReplyAgain(id, reapply) ==
    /\ diskOutcome[id].status = "committed"
    /\ requests[id].deliveries = 1
    /\ LET receipt == diskOutcome[id]
           req == requests[id]
       IN  /\ receipt.gen = req.base + 1
           /\ receipt.tip = req.target
           /\ receipt.path = req.path
           /\ requests' = [requests EXCEPT ![id].deliveries = 2,
                ![id].answer = [tip |-> receipt.tip, gen |-> receipt.gen,
                                 seen |-> pubTip, atGen |-> pubGen, atBoot |-> boot]]
    /\ IF reapply
       THEN /\ diskGen' = diskGen + 1
            /\ pubGen' = diskGen + 1
            /\ applyCount' = [applyCount EXCEPT ![id] = @ + 1]
       ELSE UNCHANGED <<diskGen, pubGen, applyCount>>
    /\ UNCHANGED <<diskTip, diskUtxo, diskNs, liveNs, undoRetained, nextOpId,
                   diskPending, diskOutcome, commitMeta,
                   barrier, pubTip, pubUtxo, pubNs, leaseVars,
                   nodeMode, boot, pruneState, cancelsDone, lostAcksDone>>

RetryUncertain ==
    /\ nodeMode = "running"
    /\ writer.phase = "uncertain"
    /\ writer.attempts < 2
    /\ ~barrier
    /\ ReplyAgain(writer.opId, Fault = "twice")
    /\ writer' = [writer EXCEPT !.phase = "replayed", !.prop = 0, !.attempts = @ + 1]
    /\ prop' = [prop EXCEPT ![writer.prop] = IdleProp]

Redeliver(id) ==
    /\ ~MutationsFenced(nodeMode, barrier, writer.phase, diskPending)
    /\ diskOutcome[id].status = "committed"
    /\ LET older == diskOutcome[id].gen < diskGen
           restarted == requests[id].issued < boot
       IN  /\ (older \/ restarted)
           /\ ReplyAgain(id, (Fault = "historical" /\ older)
                          \/ (Fault = "restarted" /\ restarted /\ requests[id].lost))
    /\ UNCHANGED <<writer, prop>>

Crash ==
    /\ AllowCrash
    /\ boot < 1
    /\ FaultCount < MaxFaultEvents
    /\ nodeMode = "running"
    /\ (diskTip # "P" \/ writer.phase # "idle")
    /\ nodeMode' = "crashed"
    /\ barrier' = FALSE
    /\ qLease' = NONE
    /\ vLease' = NONE
    /\ overlapDir' = "none"
    /\ lastQueryReply' = NONE
    /\ writer' = IdleWriter
    /\ prop' = [p \in PropIds |-> IdleProp]
    /\ pruneState' = "idle"
    /\ UNCHANGED <<preserved, pubTip, pubUtxo, pubGen, pubNs,
                   qStarved, vStarved, boot, cancelsDone, lostAcksDone>>

Restart ==
    /\ nodeMode = "crashed"
    /\ boot' = boot + 1
    /\ nodeMode' = "recovering"
    /\ pubTip' = diskTip
    /\ pubUtxo' = diskUtxo
    /\ pubGen' = diskGen
    /\ pubNs' = diskNs
    /\ barrier' = FALSE
    /\ UNCHANGED <<preserved, leaseVars, writer, prop, pruneState, cancelsDone, lostAcksDone>>

ReconcileResume ==
    /\ nodeMode = "recovering"
    /\ IF diskPending = NONE THEN TRUE ELSE
          diskPending.baseGen = diskGen /\ diskPending.baseTip = diskTip
    /\ nodeMode' = "running"
    /\ IF diskPending # NONE
       THEN /\ requests' = [requests EXCEPT ![diskPending.opId].deliveries = @ + 1]
            /\ writer' = [phase |-> IF diskPending.staged THEN "staged" ELSE "reserved",
                          opId |-> diskPending.opId, prop |-> diskPending.prop, attempts |-> 2]
            /\ prop' = [prop EXCEPT ![diskPending.prop] =
                          [status |-> "in_flight", target |-> diskPending.target,
                           baseGen |-> diskPending.baseGen, baseTip |-> diskPending.baseTip,
                           newUtxo |-> diskPending.newUtxo, path |-> diskPending.path]]
       ELSE UNCHANGED <<requests, writer, prop>>
    /\ UNCHANGED <<diskVars, pubVars, leaseVars, boot, pruneState, cancelsDone, lostAcksDone>>

ReconcileCancel ==
    /\ nodeMode = "recovering"
    /\ diskPending # NONE
    /\ AllowCancel
    /\ cancelsDone < 1
    /\ FaultCount < MaxFaultEvents
    /\ diskOutcome' = [diskOutcome EXCEPT ![diskPending.opId] = CancelledOutcome]
    /\ liveNs' = IF diskPending.path = "Rebuild" /\ diskPending.staged
                 THEN liveNs \ {diskPending.stageNs}
                 ELSE liveNs
    /\ diskPending' = NONE
    /\ nodeMode' = "running"
    /\ cancelsDone' = cancelsDone + 1
    /\ UNCHANGED <<diskTip, diskUtxo, diskGen, diskNs, undoRetained, nextOpId,
                   applyCount, requests, commitMeta, pubVars, leaseVars,
                   boot, writer, prop, pruneState, lostAcksDone>>

PruneBlocked ==
    /\ AllowPressure
    /\ nodeMode = "running"
    /\ pruneState = "idle"
    /\ PruneBlockedBy(pubGen, pubNs, diskNs, liveNs, qLease, vLease, diskPending)
    /\ pruneState' = "blocked"
    /\ UNCHANGED <<preserved, pubVars, leaseVars,
                   nodeMode, boot, writer, prop, cancelsDone, lostAcksDone>>

\* Abstract an unavailable disconnect record. Real prune eligibility requires the retention floor.
PruneUndo ==
    /\ AllowPressure
    /\ nodeMode = "running"
    /\ ~barrier
    /\ diskTip = "A"
    /\ undoRetained
    /\ diskPending = NONE
    /\ vLease = NONE
    /\ writer.phase \in {"idle", "replayed"}
    /\ undoRetained' = FALSE
    /\ UNCHANGED <<diskTip, diskUtxo, diskGen, diskNs, liveNs, nextOpId,
                   diskPending, diskOutcome, applyCount, requests, commitMeta,
                   pubVars, leaseVars, ctrlVars>>

PruneRetireNs(ns) ==
    /\ AllowPressure
    /\ ~MutationsFenced(nodeMode, barrier, writer.phase, diskPending)
    /\ CanRetireNs(ns, liveNs, pubNs, diskNs, qLease, vLease, diskPending)
    /\ liveNs' = liveNs \ {ns}
    /\ pruneState' = "idle"
    /\ UNCHANGED <<diskTip, diskUtxo, diskGen, diskNs, undoRetained, nextOpId,
                   diskPending, diskOutcome, applyCount, requests, commitMeta,
                   pubVars, leaseVars, nodeMode, boot, writer, prop,
                   cancelsDone, lostAcksDone>>

\* A decision-only probe. The shorter candidate has more work than C.
CheckShorter ==
    /\ nodeMode = "running"
    /\ pubTip = "C"
    /\ ~barrier
    /\ writer.phase \in {"idle", "replayed"}
    /\ prop[2].status = "idle"
    /\ LET result == RebuildReconstruct("Short", Fault)
           winner == Choose(pubTip, "Short", result.ok)
       IN prop' = [prop EXCEPT ![2].status = "compared", ![2].target = winner]
    /\ UNCHANGED <<preserved, pubVars, leaseVars, nodeMode, boot, writer,
                   pruneState, cancelsDone, lostAcksDone>>

\* Fence new acquisitions and finish outstanding callbacks before exit.
Drain ==
    /\ nodeMode = "running"
    /\ pubTip = "C"
    /\ diskPending = NONE
    /\ ~barrier
    /\ writer.phase \in {"idle", "replayed"}
    /\ nodeMode' = "drain"
    /\ UNCHANGED <<preserved, pubVars, leaseVars, boot, writer, prop, pruneState,
                   cancelsDone, lostAcksDone>>

TerminalDone ==
    /\ nodeMode = "drain"
    /\ qLease = NONE
    /\ vLease = NONE
    /\ UNCHANGED vars

Next ==
    \/ StartQuery
    \/ FinishQuery
    \/ \E p \in PropIds, t \in AllTips : StartValRead(p, t)
    \/ \E p \in PropIds : FinishValRead(p)
    \/ ResetProp1
    \/ \E p \in PropIds : Reserve(p)
    \/ StageBatch
    \/ CancelPending
    \/ CommitWriteDurable
    \/ PublishAck
    \/ PublishLostAck
    \/ RetryUncertain
    \/ \E id \in OpIds : Redeliver(id)
    \/ Crash
    \/ Restart
    \/ ReconcileResume
    \/ ReconcileCancel
    \/ PruneBlocked
    \/ PruneUndo
    \/ \E ns \in NsIds : PruneRetireNs(ns)
    \/ CheckShorter
    \/ Drain
    \/ TerminalDone

StartMainVal == \E t \in {"A", "C"} : StartValRead(1, t)

Fairness ==
    /\ WF_vars(Drain)
    /\ WF_vars(StartMainVal)
    /\ WF_vars(FinishValRead(1))
    /\ WF_vars(FinishValRead(2))
    /\ WF_vars(FinishQuery)
    /\ WF_vars(ResetProp1)
    /\ WF_vars(Reserve(1))
    /\ WF_vars(StageBatch)
    /\ WF_vars(CommitWriteDurable)
    /\ WF_vars(PublishAck)
    /\ WF_vars(RetryUncertain)
    /\ WF_vars(Restart)
    /\ WF_vars(ReconcileResume)

Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ Fairness

Inv == INSTANCE Invariants

TypeOK == Inv!TypeOK
Safety == Inv!Safety
Progress == Inv!Progress

NoC == Inv!NoC
NoHistorical ==
    ~(\E id \in OpIds :
        /\ diskOutcome[id].status = "committed"
        /\ requests[id].answer # NONE
        /\ requests[id].answer.tip = "A"
        /\ requests[id].answer.seen = "C"
        /\ requests[id].answer.gen < requests[id].answer.atGen)
NoRestarted ==
    ~(\E id \in OpIds :
        /\ diskOutcome[id].status = "committed"
        /\ requests[id].lost
        /\ requests[id].answer # NONE
        /\ requests[id].issued < requests[id].answer.atBoot)
NoOldRecovery == ~(boot = 1 /\ diskPending # NONE /\ writer.attempts = 2
                   /\ diskPending.target = "C" /\ pubTip = "A")
NoNewRecovery == ~(nodeMode = "crashed" /\ diskTip = "C" /\ pubTip = "A")
NoShorter == ~(prop[2].status = "compared" /\ prop[2].target = "Short")
NoTie == ~(pubTip = "A" /\ prop[2].status = "rejected" /\ prop[2].target = "B")
NoContextReject == ~(prop[2].status = "rejected" /\ prop[2].target = "BadCtx")
NoDuplicateReject == ~(prop[2].status = "rejected" /\ prop[2].target = "BadDup")
NoDrain == ~(nodeMode = "drain" /\ qLease # NONE /\ vLease # NONE)
NoDelayed == ~(prop[2].status = "late" /\ prop[2].baseGen < pubGen)
NoRecoveryRead == Inv!NoRecoveryRead
NoLateRead == Inv!NoLateRead
NoQueryFirst == Inv!NoQueryFirst
NoValidationFirst == Inv!NoValidationFirst
NoLostAck == Inv!NoLostAck
NoCancel == Inv!NoCancel
NoPressure == Inv!NoPressure
NoStale == Inv!NoStale
NoDelta == Inv!NoDelta
NoRebuild == Inv!NoRebuild

====
