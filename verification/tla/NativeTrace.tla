---- MODULE NativeTrace ----
EXTENDS Node

(* Constrained trace-checking instance over Node for the forward RegtestV31Plain
   fork trace (P = c100 at nativeGen 101, A = a101, B = b101 valid equal-work
   catalog tie, pinned query Y at nativeGen 103, invalid sibling BadCtx =
   inv_dblspend_102 on slot 2, C = c102, pinned Y finish, fresh C query).

   Mapping and assumptions:
   - Node, Storage, Ledger, and Invariants are untouched. Every TraceNext step
     either executes an exact Node action or takes a justified UNCHANGED vars
     stutter:
       1. "a_reset": Node!PublishAck already resets prop[1] to IdleProp
          atomically; this step enforces the slot-1 reset boundary before C
          (taking ResetProp1 if non-idle, else verifying prop[1] = IdleProp).
       2. "b_eval" and "b_catalog": B is valid with equal work to A, evaluated
          with pure Ledger operators (ChoosePath, DeltaReconstruct,
          RebuildReconstruct, Choose, Work). No Node writer runs for B, prop[2]
          stays idle for BadCtx, B is never labeled rejected, and nativeGen
          increments by 1 (102 -> 103) for the catalog tie.
       3. TraceDone: terminal stutter enabled only when every step in Steps is
          consumed and TraceEndReached holds.
   - Scope is forward fork evidence only; crash/cancel/lost-ack/recovery and
     order-case checks are separate.
   - The Rust trace checker independently binds observed bytes, hashes, fixture
     IDs, and detail tokens to the Steps tuple supplied via a generated module
     overriding CONSTANT Steps. *)

CONSTANT Steps

VARIABLES
    pc,
    nativeGen,
    slot1Reset,
    bState,
    yQuery,
    cQuery

StepLabels ==
    { "a_val_start", "a_val_finish", "a_reserve", "a_stage", "a_durable",
      "a_publish", "a_reset",
      "b_eval", "b_catalog",
      "y_query_start",
      "bad_val_start", "bad_val_finish",
      "c_val_start", "c_val_finish", "c_reserve", "c_stage", "c_durable",
      "c_publish",
      "y_query_finish",
      "c_query_start", "c_query_finish" }

SampleSteps ==
    << "a_val_start", "a_val_finish", "a_reserve", "a_stage", "a_durable",
       "a_publish", "a_reset",
       "b_eval", "b_catalog",
       "y_query_start",
       "bad_val_start", "bad_val_finish",
       "c_val_start", "c_val_finish", "c_reserve", "c_stage", "c_durable",
       "c_publish",
       "y_query_finish",
       "c_query_start", "c_query_finish" >>

IdleQueryRec ==
    [status |-> "none", pinnedTip |-> NONE, pinnedUtxo |-> {},
     pinnedPubGen |-> 0, pinnedNativeGen |-> 0,
     replyPubGen |-> 0, replyNativeGen |-> 0]

QueryRecType ==
    [status : {"none", "open", "done"},
     pinnedTip : ValidTips \cup {NONE},
     pinnedUtxo : SUBSET Coins,
     pinnedPubGen : 0..MaxGen,
     pinnedNativeGen : {0, 101, 102, 103, 104},
     replyPubGen : 0..MaxGen,
     replyNativeGen : {0, 101, 102, 103, 104}]

auxVars == <<nativeGen, slot1Reset, bState, yQuery, cQuery>>
traceVars == <<vars, pc, nativeGen, slot1Reset, bState, yQuery, cQuery>>

CatalogTieCount ==
    IF bState = "cataloged" THEN 1 ELSE 0

TraceInit ==
    /\ Init
    /\ pc = 1
    /\ nativeGen = 101
    /\ slot1Reset = FALSE
    /\ bState = "none"
    /\ yQuery = IdleQueryRec
    /\ cQuery = IdleQueryRec

StepValStartA ==
    /\ pubTip = "P"
    /\ StartValRead(1, "A")
    /\ vLease' # NONE
    /\ UNCHANGED auxVars

StepValFinishA ==
    /\ prop[1].target = "A"
    /\ FinishValRead(1)
    /\ prop'[1].status = "ready"
    /\ prop'[1].newUtxo = {"Y"}
    /\ UNCHANGED auxVars

StepReserveA ==
    /\ prop[1].target = "A"
    /\ Reserve(1)
    /\ diskPending' # NONE
    /\ diskPending'.target = "A"
    /\ writer'.phase = "reserved"
    /\ UNCHANGED auxVars

StepStageA ==
    /\ diskPending # NONE
    /\ diskPending.target = "A"
    /\ StageBatch
    /\ UNCHANGED auxVars

StepDurableA ==
    /\ diskPending # NONE
    /\ diskPending.target = "A"
    /\ CommitWriteDurable
    /\ diskTip' = "A"
    /\ diskUtxo' = {"Y"}
    /\ diskGen' = 1
    /\ barrier' = TRUE
    /\ UNCHANGED auxVars

StepPublishA ==
    /\ diskTip = "A"
    /\ PublishAck
    /\ pubTip' = "A"
    /\ pubUtxo' = {"Y"}
    /\ pubGen' = 1
    /\ nativeGen' = nativeGen + 1
    /\ UNCHANGED <<slot1Reset, bState, yQuery, cQuery>>

StepResetSlot1 ==
    /\ nodeMode = "running"
    /\ pubTip = "A"
    /\ ~barrier
    /\ writer = IdleWriter
    /\ ~slot1Reset
    /\ IF prop[1].status \in {"stale", "late", "rejected"}
       THEN ResetProp1
       ELSE /\ prop[1] = IdleProp
            /\ UNCHANGED vars
    /\ slot1Reset' = TRUE
    /\ UNCHANGED <<nativeGen, bState, yQuery, cQuery>>

StepEvalB ==
    /\ nodeMode = "running"
    /\ ~barrier
    /\ writer.phase \in {"idle", "replayed"}
    /\ diskPending = NONE
    /\ pubTip = "A"
    /\ slot1Reset
    /\ bState = "none"
    /\ prop[2] = IdleProp
    /\ LET path == ChoosePath(pubTip, "B", undoRetained)
           res == IF path = "Delta"
                  THEN DeltaReconstruct(pubTip, pubUtxo, "B", Fault)
                  ELSE RebuildReconstruct("B", Fault)
           winner == Choose(pubTip, "B", res.ok)
       IN  /\ res.ok
           /\ res.utxo = {"Z"}
           /\ Work("B") = Work(pubTip)
           /\ winner = pubTip
    /\ bState' = "evaluated"
    /\ UNCHANGED <<vars, nativeGen, slot1Reset, yQuery, cQuery>>

StepCatalogB ==
    /\ nodeMode = "running"
    /\ ~barrier
    /\ writer.phase \in {"idle", "replayed"}
    /\ diskPending = NONE
    /\ pubTip = "A"
    /\ bState = "evaluated"
    /\ prop[2] = IdleProp
    /\ bState' = "cataloged"
    /\ nativeGen' = nativeGen + 1
    /\ UNCHANGED <<vars, slot1Reset, yQuery, cQuery>>

StepStartQueryY ==
    /\ bState = "cataloged"
    /\ pubTip = "A"
    /\ pubUtxo = {"Y"}
    /\ pubGen = 1
    /\ nativeGen = 103
    /\ yQuery.status = "none"
    /\ StartQuery
    /\ qLease' # NONE
    /\ yQuery' = [status |-> "open", pinnedTip |-> pubTip,
                  pinnedUtxo |-> pubUtxo, pinnedPubGen |-> pubGen,
                  pinnedNativeGen |-> nativeGen,
                  replyPubGen |-> 0, replyNativeGen |-> 0]
    /\ UNCHANGED <<nativeGen, slot1Reset, bState, cQuery>>

StepValStartBad ==
    /\ bState = "cataloged"
    /\ yQuery.status = "open"
    /\ pubTip = "A"
    /\ StartValRead(2, "BadCtx")
    /\ vLease' # NONE
    /\ UNCHANGED auxVars

StepValFinishBad ==
    /\ prop[2].target = "BadCtx"
    /\ FinishValRead(2)
    /\ prop'[2].status = "rejected"
    /\ UNCHANGED auxVars

StepValStartC ==
    /\ slot1Reset
    /\ bState = "cataloged"
    /\ yQuery.status = "open"
    /\ prop[2].status = "rejected"
    /\ prop[2].target = "BadCtx"
    /\ pubTip = "A"
    /\ StartValRead(1, "C")
    /\ vLease' # NONE
    /\ UNCHANGED auxVars

StepValFinishC ==
    /\ prop[1].target = "C"
    /\ FinishValRead(1)
    /\ prop'[1].status = "ready"
    /\ prop'[1].newUtxo = {"Z"}
    /\ UNCHANGED auxVars

StepReserveC ==
    /\ prop[1].target = "C"
    /\ Reserve(1)
    /\ diskPending' # NONE
    /\ diskPending'.target = "C"
    /\ writer'.phase = "reserved"
    /\ UNCHANGED auxVars

StepStageC ==
    /\ diskPending # NONE
    /\ diskPending.target = "C"
    /\ StageBatch
    /\ UNCHANGED auxVars

StepDurableC ==
    /\ diskPending # NONE
    /\ diskPending.target = "C"
    /\ CommitWriteDurable
    /\ diskTip' = "C"
    /\ diskUtxo' = {"Z"}
    /\ diskGen' = 2
    /\ barrier' = TRUE
    /\ UNCHANGED auxVars

StepPublishC ==
    /\ diskTip = "C"
    /\ PublishAck
    /\ pubTip' = "C"
    /\ pubUtxo' = {"Z"}
    /\ pubGen' = 2
    /\ nativeGen' = nativeGen + 1
    /\ UNCHANGED <<slot1Reset, bState, yQuery, cQuery>>

StepFinishQueryY ==
    /\ yQuery.status = "open"
    /\ cQuery.status = "none"
    /\ pubTip = "C"
    /\ pubGen = 2
    /\ nativeGen = 104
    /\ qLease # NONE
    /\ qLease.tip = "A"
    /\ qLease.utxo = {"Y"}
    /\ qLease.gen = 1
    /\ FinishQuery
    /\ lastQueryReply'.tip = "A"
    /\ lastQueryReply'.utxo = {"Y"}
    /\ lastQueryReply'.gen = 1
    /\ lastQueryReply'.pubTipAtReply = "C"
    /\ lastQueryReply'.pubGenAtReply = 2
    /\ yQuery' = [yQuery EXCEPT !.status = "done",
                                !.replyPubGen = pubGen,
                                !.replyNativeGen = nativeGen]
    /\ UNCHANGED <<nativeGen, slot1Reset, bState, cQuery>>

StepStartQueryC ==
    /\ yQuery.status = "done"
    /\ cQuery.status = "none"
    /\ pubTip = "C"
    /\ pubUtxo = {"Z"}
    /\ pubGen = 2
    /\ nativeGen = 104
    /\ StartQuery
    /\ qLease' # NONE
    /\ cQuery' = [status |-> "open", pinnedTip |-> pubTip,
                  pinnedUtxo |-> pubUtxo, pinnedPubGen |-> pubGen,
                  pinnedNativeGen |-> nativeGen,
                  replyPubGen |-> 0, replyNativeGen |-> 0]
    /\ UNCHANGED <<nativeGen, slot1Reset, bState, yQuery>>

StepFinishQueryC ==
    /\ cQuery.status = "open"
    /\ qLease # NONE
    /\ qLease.tip = "C"
    /\ qLease.utxo = {"Z"}
    /\ qLease.gen = 2
    /\ FinishQuery
    /\ lastQueryReply'.tip = "C"
    /\ lastQueryReply'.utxo = {"Z"}
    /\ lastQueryReply'.gen = 2
    /\ lastQueryReply'.pubTipAtReply = "C"
    /\ lastQueryReply'.pubGenAtReply = 2
    /\ cQuery' = [cQuery EXCEPT !.status = "done",
                                !.replyPubGen = pubGen,
                                !.replyNativeGen = nativeGen]
    /\ UNCHANGED <<nativeGen, slot1Reset, bState, yQuery>>

Dispatch(lbl) ==
    \/ (lbl = "a_val_start"    /\ StepValStartA)
    \/ (lbl = "a_val_finish"   /\ StepValFinishA)
    \/ (lbl = "a_reserve"      /\ StepReserveA)
    \/ (lbl = "a_stage"        /\ StepStageA)
    \/ (lbl = "a_durable"      /\ StepDurableA)
    \/ (lbl = "a_publish"      /\ StepPublishA)
    \/ (lbl = "a_reset"        /\ StepResetSlot1)
    \/ (lbl = "b_eval"         /\ StepEvalB)
    \/ (lbl = "b_catalog"      /\ StepCatalogB)
    \/ (lbl = "y_query_start"  /\ StepStartQueryY)
    \/ (lbl = "bad_val_start"  /\ StepValStartBad)
    \/ (lbl = "bad_val_finish" /\ StepValFinishBad)
    \/ (lbl = "c_val_start"    /\ StepValStartC)
    \/ (lbl = "c_val_finish"   /\ StepValFinishC)
    \/ (lbl = "c_reserve"      /\ StepReserveC)
    \/ (lbl = "c_stage"        /\ StepStageC)
    \/ (lbl = "c_durable"      /\ StepDurableC)
    \/ (lbl = "c_publish"      /\ StepPublishC)
    \/ (lbl = "y_query_finish" /\ StepFinishQueryY)
    \/ (lbl = "c_query_start"  /\ StepStartQueryC)
    \/ (lbl = "c_query_finish" /\ StepFinishQueryC)

TraceEndReached ==
    /\ pc = Len(Steps) + 1
    /\ pubTip = "C"
    /\ pubGen = 2
    /\ pubUtxo = {"Z"}
    /\ diskTip = "C"
    /\ diskGen = 2
    /\ diskUtxo = {"Z"}
    /\ nativeGen = 104
    /\ ~barrier
    /\ diskPending = NONE
    /\ writer = IdleWriter
    /\ qLease = NONE
    /\ vLease = NONE
    /\ slot1Reset
    /\ bState = "cataloged"
    /\ prop[2].status = "rejected"
    /\ prop[2].target = "BadCtx"
    /\ yQuery.status = "done"
    /\ yQuery.pinnedTip = "A"
    /\ yQuery.pinnedUtxo = {"Y"}
    /\ yQuery.pinnedPubGen = 1
    /\ yQuery.pinnedNativeGen = 103
    /\ yQuery.replyPubGen = 2
    /\ yQuery.replyNativeGen = 104
    /\ cQuery.status = "done"
    /\ cQuery.pinnedTip = "C"
    /\ cQuery.pinnedUtxo = {"Z"}
    /\ cQuery.pinnedPubGen = 2
    /\ cQuery.pinnedNativeGen = 104
    /\ lastQueryReply # NONE
    /\ lastQueryReply.tip = "C"
    /\ lastQueryReply.utxo = {"Z"}
    /\ lastQueryReply.gen = 2

TraceStep ==
    /\ pc <= Len(Steps)
    /\ Dispatch(Steps[pc])
    /\ pc' = pc + 1

TraceDone ==
    /\ TraceEndReached
    /\ UNCHANGED traceVars

TraceNext ==
    \/ TraceStep
    \/ TraceDone

TraceSpec ==
    TraceInit /\ [][TraceNext]_traceVars

StepsValid ==
    \A i \in 1..Len(Steps) : Steps[i] \in StepLabels

NativeGenLink ==
    nativeGen = 101 + pubGen + CatalogTieCount

BNeverRejected ==
    \A p \in PropIds : ~(prop[p].status = "rejected" /\ prop[p].target = "B")

Slot1ResetBeforeC ==
    (prop[1].target = "C" \/ diskTip = "C" \/ pubTip = "C") => slot1Reset

YQueryConsistent ==
    /\ (yQuery.status # "none" =>
          /\ yQuery.pinnedTip = "A"
          /\ yQuery.pinnedUtxo = {"Y"}
          /\ yQuery.pinnedPubGen = 1
          /\ yQuery.pinnedNativeGen = 103)
    /\ (yQuery.status = "open" =>
          /\ qLease # NONE
          /\ qLease.tip = "A"
          /\ qLease.utxo = {"Y"}
          /\ qLease.gen = 1)
    /\ (yQuery.status = "done" =>
          /\ yQuery.replyPubGen = 2
          /\ yQuery.replyNativeGen = 104)

CQueryConsistent ==
    /\ (cQuery.status # "none" =>
          /\ yQuery.status = "done"
          /\ cQuery.pinnedTip = "C"
          /\ cQuery.pinnedUtxo = {"Z"}
          /\ cQuery.pinnedPubGen = 2
          /\ cQuery.pinnedNativeGen = 104)
    /\ (cQuery.status = "open" =>
          /\ qLease # NONE
          /\ qLease.tip = "C"
          /\ qLease.utxo = {"Z"}
          /\ qLease.gen = 2)
    /\ (cQuery.status = "done" =>
          /\ cQuery.replyPubGen = 2
          /\ cQuery.replyNativeGen = 104)

EndWhenConsumed ==
    (pc = Len(Steps) + 1) => TraceEndReached

TraceTypeOK ==
    /\ pc \in 1..(Len(Steps) + 1)
    /\ nativeGen \in 101..104
    /\ slot1Reset \in BOOLEAN
    /\ bState \in {"none", "evaluated", "cataloged"}
    /\ yQuery \in QueryRecType
    /\ cQuery \in QueryRecType

TraceSafety ==
    /\ StepsValid
    /\ NativeGenLink
    /\ BNeverRejected
    /\ Slot1ResetBeforeC
    /\ YQueryConsistent
    /\ CQueryConsistent
    /\ EndWhenConsumed

\* Separate cover invariant: run TLC with INVARIANT NoEndReached and require
\* an invariant violation to confirm the trace reached TraceEndReached.
NoEndReached ==
    ~TraceEndReached

====
