---- MODULE Ledger ----
EXTENDS Naturals, Sequences, FiniteSets

(* X is mature at P. The only input checks here are membership and
   uniqueness. Work is synthetic. Short is a separate selection probe. *)

Coins == {"X", "Y", "Z", "D", "E"}
ValidTips == {"P", "A", "B", "C"}
InvalidTips == {"BadCtx", "BadDup"}
AllTips == ValidTips \cup InvalidTips
UtxoAtP == {"X"}

BlockInfo(b) ==
    CASE b = "P"      -> [parent |-> "GEN", height |-> 100, work |-> 100,
                          inputs |-> <<>>,         outputs |-> {"X"}, ctxOk |-> TRUE]
      [] b = "A"      -> [parent |-> "P",   height |-> 101, work |-> 101,
                          inputs |-> <<"X">>,      outputs |-> {"Y"}, ctxOk |-> TRUE]
      [] b = "B"      -> [parent |-> "P",   height |-> 101, work |-> 101,
                          inputs |-> <<"X">>,      outputs |-> {"Z"}, ctxOk |-> TRUE]
      [] b = "C"      -> [parent |-> "B",   height |-> 102, work |-> 102,
                          inputs |-> <<>>,         outputs |-> {},    ctxOk |-> TRUE]
      [] b = "Short"  -> [parent |-> "P",   height |-> 101, work |-> 103,
                          inputs |-> <<"X">>,      outputs |-> {"Z"}, ctxOk |-> TRUE]
      [] b = "BadCtx" -> [parent |-> "B",   height |-> 102, work |-> 102,
                          inputs |-> <<"X">>,      outputs |-> {"E"}, ctxOk |-> FALSE]
      [] b = "BadDup" -> [parent |-> "P",   height |-> 101, work |-> 102,
                          inputs |-> <<"X", "X">>, outputs |-> {"D"}, ctxOk |-> TRUE]
      [] OTHER        -> [parent |-> "GEN", height |-> 0,   work |-> 0,
                          inputs |-> <<>>,         outputs |-> {},    ctxOk |-> FALSE]

Work(b) == BlockInfo(b).work

Choose(active, cand, ok) ==
    IF ok /\ Work(cand) > Work(active) THEN cand ELSE active

SeqRange(s) == {s[i] : i \in 1..Len(s)}

NoDupInputs(s) ==
    \A i, j \in 1..Len(s) : i # j => s[i] # s[j]

InputsPresent(s, u) ==
    \A i \in 1..Len(s) : s[i] \in u

ApplyBlock(u, b) ==
    (u \ SeqRange(BlockInfo(b).inputs)) \cup BlockInfo(b).outputs

CanUndoBlock(u, b) ==
    LET info == BlockInfo(b)
    IN  /\ info.outputs \subseteq u
        /\ (SeqRange(info.inputs) \cap (u \ info.outputs)) = {}

UndoBlock(u, b) ==
    LET info == BlockInfo(b)
    IN  (u \ info.outputs) \cup SeqRange(info.inputs)

BlockValidOn(b, parentUtxo, fault) ==
    LET info == BlockInfo(b)
        dupOk == (fault = "duplicate") \/ NoDupInputs(info.inputs)
        ctxOk == (fault = "context") \/ (info.ctxOk /\ InputsPresent(info.inputs, parentUtxo))
    IN  dupOk /\ ctxOk

ChainFromP(tip) ==
    CASE tip = "P"      -> <<>>
      [] tip = "A"      -> <<"A">>
      [] tip = "B"      -> <<"B">>
      [] tip = "C"      -> <<"B", "C">>
      [] tip = "BadCtx" -> <<"B", "BadCtx">>
      [] tip = "Short"  -> <<"Short">>
      [] tip = "BadDup" -> <<"BadDup">>
      [] OTHER          -> <<>>

ForkPoint(active, target) ==
    IF active = target THEN active
    ELSE IF active = "B" /\ target \in {"C", "BadCtx"} THEN "B"
    ELSE "P"

DisconnectList(active, fork) ==
    IF active = "A" /\ fork = "P" THEN <<"A">>
    ELSE IF active = "B" /\ fork = "P" THEN <<"B">>
    ELSE <<>>

ConnectList(fork, target) ==
    IF fork = "P" THEN ChainFromP(target)
    ELSE IF fork = "B" /\ target = "C" THEN <<"C">>
    ELSE IF fork = "B" /\ target = "BadCtx" THEN <<"BadCtx">>
    ELSE <<>>

RECURSIVE ReplaySeq(_, _)
ReplaySeq(u, seq) ==
    IF Len(seq) = 0 THEN u
    ELSE ReplaySeq(ApplyBlock(u, Head(seq)), Tail(seq))

RECURSIVE ValidSeq(_, _, _)
ValidSeq(u, seq, fault) ==
    IF Len(seq) = 0 THEN TRUE
    ELSE /\ BlockValidOn(Head(seq), u, fault)
         /\ ValidSeq(ApplyBlock(u, Head(seq)), Tail(seq), fault)

RECURSIVE UndoSeq(_, _)
UndoSeq(u, seq) ==
    IF Len(seq) = 0 THEN u
    ELSE UndoSeq(UndoBlock(u, Head(seq)), Tail(seq))

RECURSIVE UndoValidSeq(_, _)
UndoValidSeq(u, seq) ==
    IF Len(seq) = 0 THEN TRUE
    ELSE /\ CanUndoBlock(u, Head(seq))
         /\ UndoValidSeq(UndoBlock(u, Head(seq)), Tail(seq))

ReplayAt(tip) == ReplaySeq(UtxoAtP, ChainFromP(tip))

DeltaReconstruct(baseTip, baseUtxo, target, fault) ==
    LET fork == ForkPoint(baseTip, target)
        disc == DisconnectList(baseTip, fork)
        conn == ConnectList(fork, target)
        undoOk == UndoValidSeq(baseUtxo, disc)
        forkUtxo == UndoSeq(baseUtxo, disc)
        connOk == ValidSeq(forkUtxo, conn, fault)
    IN  [ok |-> undoOk /\ connOk, utxo |-> ReplaySeq(forkUtxo, conn)]

RebuildReconstruct(target, fault) ==
    LET conn == ChainFromP(target)
    IN  [ok |-> ValidSeq(UtxoAtP, conn, fault), utxo |-> ReplaySeq(UtxoAtP, conn)]

====
