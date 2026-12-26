---- MODULE Invariants ----
EXTENDS Naturals, Sequences, FiniteSets, Ledger, Storage

(* Keep the observations independent of Fault. Check tagged replies
   against durable generations and the expected coins for each tip. *)

VARIABLES
    diskTip, diskUtxo, diskGen, diskNs, liveNs, undoRetained,
    nextOpId, diskPending, diskOutcome, applyCount, requests, commitMeta,
    barrier, pubTip, pubUtxo, pubGen, pubNs,
    qLease, vLease, overlapDir, qStarved, vStarved, lastQueryReply,
    nodeMode, boot, writer, prop, pruneState, cancelsDone, lostAcksDone

TypeOK ==
    /\ diskTip \in AllTips
    /\ diskUtxo \subseteq Coins
    /\ diskGen \in 0..MaxGen
    /\ diskNs \in NsIds
    /\ liveNs \subseteq NsIds
    /\ undoRetained \in BOOLEAN
    /\ nextOpId \in 1..(MaxOps + 1)
    /\ (diskPending = NONE \/
         ( /\ diskPending.opId \in OpIds
           /\ diskPending.prop \in PropIds
           /\ diskPending.baseGen \in 0..MaxGen
           /\ diskPending.baseTip \in AllTips
           /\ diskPending.target \in AllTips
           /\ diskPending.newUtxo \subseteq Coins
           /\ diskPending.path \in Paths
           /\ diskPending.staged \in BOOLEAN
           /\ diskPending.stageNs \in NsIds ))
    /\ DOMAIN diskOutcome = OpIds
    /\ \A id \in OpIds :
         /\ diskOutcome[id].status \in {"none", "committed", "cancelled"}
         /\ diskOutcome[id].gen \in 0..MaxGen
    /\ DOMAIN requests = OpIds
    /\ \A id \in OpIds : (requests[id] # NONE) = (id < nextOpId)
    /\ DOMAIN applyCount = OpIds
    /\ \A id \in OpIds : applyCount[id] \in 0..2
    /\ commitMeta.committed \in BOOLEAN
    /\ commitMeta.baseGen \in 0..MaxGen
    /\ commitMeta.prevGen \in 0..MaxGen
    /\ barrier \in BOOLEAN
    /\ pubTip \in AllTips
    /\ pubUtxo \subseteq Coins
    /\ pubGen \in 0..MaxGen
    /\ pubNs \in NsIds
    /\ (qLease = NONE \/
         ( /\ qLease.boot \in 0..1
           /\ qLease.gen \in 0..MaxGen
           /\ qLease.tip \in AllTips
           /\ qLease.utxo \subseteq Coins
           /\ qLease.ns \in NsIds ))
    /\ (vLease = NONE \/
         ( /\ vLease.boot \in 0..1
           /\ vLease.gen \in 0..MaxGen
           /\ vLease.tip \in AllTips
           /\ vLease.utxo \subseteq Coins
           /\ vLease.ns \in NsIds
           /\ vLease.prop \in PropIds ))
    /\ overlapDir \in {"none", "q_first", "v_first"}
    /\ qStarved \in BOOLEAN
    /\ vStarved \in BOOLEAN
    /\ (lastQueryReply = NONE \/
         ( /\ lastQueryReply.boot \in 0..1
           /\ lastQueryReply.gen \in 0..MaxGen
           /\ lastQueryReply.tip \in AllTips
           /\ lastQueryReply.utxo \subseteq Coins
           /\ lastQueryReply.pubTipAtReply \in AllTips
           /\ lastQueryReply.pubGenAtReply \in 0..MaxGen ))
    /\ nodeMode \in {"running", "crashed", "recovering", "drain"}
    /\ boot \in 0..1
    /\ writer.phase \in {"idle", "reserved", "staged", "committing", "uncertain", "replayed"}
    /\ writer.opId \in 0..MaxOps
    /\ writer.prop \in (PropIds \cup {0})
    /\ writer.attempts \in 0..2
    /\ DOMAIN prop = PropIds
    /\ \A p \in PropIds :
         prop[p].status \in {"idle", "reading", "ready", "in_flight", "rejected", "stale", "late", "compared"}
    /\ pruneState \in {"idle", "blocked"}
    /\ cancelsDone \in 0..1
    /\ lostAcksDone \in 0..1

Expected(tip) ==
    CASE tip = "P" -> {"X"} [] tip = "A" -> {"Y"} [] OTHER -> {"Z"}

Tagged(tip, gen) ==
    IF gen = 0 THEN tip = "P"
    ELSE \E id \in OpIds :
        /\ diskOutcome[id].status = "committed"
        /\ diskOutcome[id].gen = gen
        /\ diskOutcome[id].tip = tip

ValidLedgerState ==
    /\ (prop[2].status = "compared" => prop[2].target = "Short")
    /\ (nodeMode = "drain" => (~barrier /\ diskPending = NONE /\ pubTip = "C"))
    /\ Tagged(diskTip, diskGen)
    /\ Tagged(pubTip, pubGen)
    /\ diskUtxo = Expected(diskTip)
    /\ pubUtxo = Expected(pubTip)
    /\ diskTip \in ValidTips
    /\ pubTip \in ValidTips
    /\ diskUtxo = ReplayAt(diskTip)
    /\ \A p \in PropIds :
         prop[p].status \in {"ready", "in_flight"} => prop[p].target \in ValidTips

AtomicPublication ==
    /\ (pubTip \in ValidTips => pubUtxo = ReplayAt(pubTip))
    /\ ((~barrier /\ nodeMode # "crashed") =>
          /\ pubTip = diskTip
          /\ pubUtxo = diskUtxo
          /\ pubGen = diskGen
          /\ pubNs = diskNs)

NoStaleCommit ==
    /\ (commitMeta.committed =>
          /\ commitMeta.baseGen = commitMeta.prevGen
          /\ commitMeta.baseTip = commitMeta.prevTip
          /\ Work(commitMeta.target) > Work(commitMeta.prevTip))
    /\ (diskPending # NONE =>
          /\ diskPending.baseGen = diskGen
          /\ diskPending.baseTip = diskTip)

CommittedOpCount ==
    Cardinality({id \in OpIds : diskOutcome[id].status = "committed"})

AtMostOnceApply ==
    /\ \A id \in OpIds : applyCount[id] <= 1
    /\ \A id \in OpIds : diskOutcome[id].status = "cancelled" => applyCount[id] = 0
    /\ \A id \in OpIds : diskOutcome[id].status = "committed" => applyCount[id] = 1
    /\ diskGen = CommittedOpCount
    /\ \A id \in 1..(nextOpId-1) :
         LET req == requests[id]
             answer == req.answer
             receipt == diskOutcome[id]
         IN  /\ req.deliveries \in 1..2
             /\ (receipt.status = "committed" =>
                 /\ receipt.tip = req.target
                 /\ receipt.path = req.path
                 /\ receipt.gen = req.base + 1)
             /\ (answer # NONE =>
                 /\ req.deliveries = 2
                 /\ receipt.status = "committed"
                 /\ answer.tip = req.target
                 /\ answer.gen = req.base + 1
                 /\ Tagged(answer.seen, answer.atGen)
                 /\ answer.gen <= answer.atGen
                 /\ answer.atGen <= diskGen
                 /\ req.issued <= answer.atBoot
                 /\ answer.atBoot <= boot)

PendingJournalConsistency ==
    diskPending # NONE =>
        /\ diskPending.opId < nextOpId
        /\ diskOutcome[diskPending.opId].status = "none"
        /\ applyCount[diskPending.opId] = 0

\* Pinned readers and late replies remain consistent with their tagged generation
\* and never reference a retired namespace or uncommitted staged data.
ReaderSnapshotConsistency ==
    /\ (qLease # NONE =>
          /\ qLease.tip \in ValidTips
          /\ qLease.utxo = Expected(qLease.tip)
          /\ Tagged(qLease.tip, qLease.gen)
          /\ qLease.boot = boot
          /\ qLease.gen <= pubGen
          /\ qLease.ns \in liveNs)
    /\ (vLease # NONE =>
          /\ vLease.tip \in ValidTips
          /\ vLease.utxo = Expected(vLease.tip)
          /\ Tagged(vLease.tip, vLease.gen)
          /\ vLease.boot = boot
          /\ vLease.gen <= pubGen
          /\ vLease.ns \in liveNs
          /\ prop[vLease.prop].status = "reading")
    /\ (lastQueryReply # NONE =>
          /\ lastQueryReply.tip \in ValidTips
          /\ lastQueryReply.utxo = Expected(lastQueryReply.tip)
          /\ Tagged(lastQueryReply.tip, lastQueryReply.gen)
          /\ lastQueryReply.boot = boot
          /\ lastQueryReply.gen <= lastQueryReply.pubGenAtReply
          /\ lastQueryReply.pubGenAtReply <= pubGen)

PoolIsolation ==
    /\ ~qStarved
    /\ ~vStarved
    /\ ((qLease = NONE \/ vLease = NONE) => overlapDir = "none")
    /\ ((qLease # NONE /\ vLease # NONE) => overlapDir \in {"q_first", "v_first"})

NamespaceAndFenceDiscipline ==
    /\ diskNs \in liveNs
    /\ pubNs \in liveNs
    /\ (barrier => (writer.phase = "committing" /\ nodeMode = "running"))
    /\ ((diskPending # NONE /\ nodeMode = "running") =>
          /\ writer.phase \in {"reserved", "staged"}
          /\ writer.opId = diskPending.opId)
    /\ (writer.phase = "uncertain" =>
          /\ writer.opId \in OpIds
          /\ diskOutcome[writer.opId].status = "committed")

ReplayEquivalence ==
    /\ \A t \in ValidTips :
         /\ DeltaReconstruct("P", ReplayAt("P"), t, "clean").ok
         /\ DeltaReconstruct("P", ReplayAt("P"), t, "clean").utxo = ReplayAt(t)
         /\ RebuildReconstruct(t, "clean").ok
         /\ RebuildReconstruct(t, "clean").utxo = ReplayAt(t)
    /\ \A t \in {"B", "C"} :
         /\ DeltaReconstruct("A", ReplayAt("A"), t, "clean").ok
         /\ DeltaReconstruct("A", ReplayAt("A"), t, "clean").utxo = ReplayAt(t)

Safety ==
    /\ TypeOK
    /\ ValidLedgerState
    /\ AtomicPublication
    /\ NoStaleCommit
    /\ AtMostOnceApply
    /\ PendingJournalConsistency
    /\ ReaderSnapshotConsistency
    /\ PoolIsolation
    /\ NamespaceAndFenceDiscipline
    /\ ReplayEquivalence

Progress ==
    /\ <> (pubTip = "C" /\ diskTip = "C" /\ pubUtxo = {"Z"} /\ diskPending = NONE /\ ~barrier)
    /\ <> (nodeMode = "drain" /\ qLease = NONE /\ vLease = NONE)
    /\ (nodeMode = "crashed" ~> nodeMode = "running")
    /\ (writer.phase = "uncertain" ~> writer.phase # "uncertain")
    /\ (qLease # NONE ~> qLease = NONE)
    /\ (vLease # NONE ~> vLease = NONE)

NoC ==
    ~(pubTip = "C" /\ diskTip = "C" /\ pubUtxo = {"Z"})

NoRecoveryRead ==
    ~(lastQueryReply # NONE /\ lastQueryReply.boot > 0 /\ lastQueryReply.tip = "C")

NoLateRead ==
    ~( /\ lastQueryReply # NONE
       /\ lastQueryReply.tip = "A"
       /\ lastQueryReply.utxo = {"Y"}
       /\ lastQueryReply.pubTipAtReply = "C"
       /\ lastQueryReply.gen < lastQueryReply.pubGenAtReply
       /\ pubTip = "C" )

NoQueryFirst ==
    ~(qLease # NONE /\ vLease # NONE /\ overlapDir = "q_first")

NoValidationFirst ==
    ~(qLease # NONE /\ vLease # NONE /\ overlapDir = "v_first")

NoLostAck ==
    ~(writer.phase = "replayed")

NoCancel ==
    ~(\E id \in OpIds : diskOutcome[id].status = "cancelled")

NoPressure ==
    ~( /\ pruneState = "blocked" /\ qLease # NONE /\ qLease.ns # diskNs
       /\ vLease = NONE /\ diskPending = NONE /\ ~barrier /\ diskNs = pubNs
       /\ CanRetireNs(qLease.ns, liveNs, pubNs, diskNs, NONE, NONE, NONE) )

NoStale ==
    ~(prop[2].status = "stale" /\ pubTip = "A")

NoDelta ==
    ~(\E id \in OpIds :
        diskOutcome[id].status = "committed"
        /\ diskOutcome[id].tip = "C"
        /\ commitMeta.prevTip = "A"
        /\ diskOutcome[id].path = "Delta")

NoRebuild ==
    ~(\E id \in OpIds :
        diskOutcome[id].status = "committed"
        /\ diskOutcome[id].tip = "C"
        /\ commitMeta.prevTip = "A"
        /\ diskOutcome[id].path = "Rebuild")

====
