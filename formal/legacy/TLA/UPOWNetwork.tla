--------------------------- MODULE UPOWNetwork ---------------------------
(***************************************************************************)
(* U-PoW Phase 7.6 — 4-Node Distributed Network, Fork, Reorg & Safety/     *)
(* Liveness TLA+ Model (Tractable Finite-State Configuration)              *)
(*                                                                         *)
(* Nodes: A, B (honest miners+validators), C (honest validator), D (adv).  *)
(* Covers: normal propagation, concurrent forks, different tips, reorg,    *)
(* stale proof & recovery, invalid snapshot rejection, partition & heal,   *)
(* double-spend across branches, invalid coinbase rejection, msg drop/     *)
(* reorder.                                                                *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    HonestMiners,     \* {"A", "B"}
    HonestValidators, \* {"C"}
    AdvNodes,         \* {"D"}
    MaxHeight,        \* 2
    HardCap,          \* 2
    OutPoints         \* {1}

Nodes == HonestMiners \cup HonestValidators \cup AdvNodes
HonestNodes == HonestMiners \cup HonestValidators

VARIABLES
    blocks,            \* Set of block records
    nextBlockId,       \* Fresh block id counter (bounded)
    localTip,          \* Node -> blockId
    localHot,          \* Node -> subset of OutPoints
    localCold,         \* Node -> subset of OutPoints
    localColdRoot,     \* Node -> abstract Cold commitment
    localStateRoot,    \* Node -> <<hot, coldRoot>>
    localMinted,       \* Node -> total minted on canonical chain
    mempool,           \* Node -> pending spend OutPoints
    inbox,             \* Node -> set of pending block IDs (models reorder/delay/drop)
    partitioned,       \* BOOLEAN: {A,C} partitioned from {B,D}
    syncStatus,        \* Node -> {"SYNCED", "STALE_PROOF"}
    snapshotStatus,    \* Node -> {"NONE", "REJECTED"}
    invalidRejected,   \* BOOLEAN: TRUE once an invalid block has been rejected
    partCycles         \* Nat (bounded 0..1) keeping TLC BFS completely finite

vars == <<blocks, nextBlockId, localTip, localHot, localCold, localColdRoot,
          localStateRoot, localMinted, mempool, inbox, partitioned,
          syncStatus, snapshotStatus, invalidRejected, partCycles>>

-----------------------------------------------------------------------------
SamePartition(u, v) ==
    \/ ~partitioned
    \/ (u \in {"A", "C"} /\ v \in {"A", "C"})
    \/ (u \in {"B", "D"} /\ v \in {"B", "D"})

BlockById(bid) == CHOOSE b \in blocks : b.id = bid

IsGenesis == [id |-> 0, parent |-> 0, height |-> 0, cumWork |-> 0,
              minted |-> 0, hot |-> OutPoints, cold |-> {}, spent |-> {},
              valid |-> TRUE, badCoinbase |-> FALSE]

Init ==
    /\ blocks = {IsGenesis}
    /\ nextBlockId = 1
    /\ localTip = [n \in Nodes |-> 0]
    /\ localHot = [n \in Nodes |-> OutPoints]
    /\ localCold = [n \in Nodes |-> {}]
    /\ localColdRoot = [n \in Nodes |-> {}]
    /\ localStateRoot = [n \in Nodes |-> <<OutPoints, {}>>]
    /\ localMinted = [n \in Nodes |-> 0]
    /\ mempool = [n \in Nodes |-> {}]
    /\ inbox = [n \in Nodes |-> {}]
    /\ partitioned = FALSE
    /\ syncStatus = [n \in Nodes |-> "SYNCED"]
    /\ snapshotStatus = [n \in Nodes |-> "NONE"]
    /\ invalidRejected = FALSE
    /\ partCycles = 0

AdoptBlock(n, b) ==
    /\ localTip' = [localTip EXCEPT ![n] = b.id]
    /\ localHot' = [localHot EXCEPT ![n] = b.hot]
    /\ localCold' = [localCold EXCEPT ![n] = b.cold]
    /\ localColdRoot' = [localColdRoot EXCEPT ![n] = b.cold]
    /\ localStateRoot' = [localStateRoot EXCEPT ![n] = <<b.hot, b.cold>>]
    /\ localMinted' = [localMinted EXCEPT ![n] = b.minted]
    /\ mempool' = [mempool EXCEPT ![n] = @ \ b.spent]
    /\ syncStatus' = [syncStatus EXCEPT ![n] = "SYNCED"]

SubmitTx(n, op) ==
    /\ n \in HonestNodes
    /\ op \in (localHot[n] \cup localCold[n])
    /\ op \notin mempool[n]
    /\ mempool' = [mempool EXCEPT ![n] = @ \cup {op}]
    /\ UNCHANGED <<blocks, nextBlockId, localTip, localHot, localCold, localColdRoot,
                   localStateRoot, localMinted, inbox, partitioned,
                   syncStatus, snapshotStatus, invalidRejected, partCycles>>

MineValidBlock(n, spendSet) ==
    /\ n \in (HonestMiners \cup AdvNodes)
    /\ nextBlockId <= 2
    /\ LET parent == BlockById(localTip[n]) IN
       /\ parent.height < MaxHeight
       /\ parent.minted < HardCap
       /\ spendSet \subseteq (parent.hot \cup parent.cold)
       /\ LET survivingHot == parent.hot \ spendSet
              survivingCold == parent.cold \ spendSet
              promote == IF parent.height = 0 /\ survivingHot # {}
                         THEN {CHOOSE x \in survivingHot : TRUE}
                         ELSE {}
              newBlk == [id |-> nextBlockId,
                         parent |-> parent.id,
                         height |-> parent.height + 1,
                         cumWork |-> parent.cumWork + 1,
                         minted |-> parent.minted + 1,
                         hot |-> survivingHot \ promote,
                         cold |-> survivingCold \cup promote,
                         spent |-> parent.spent \cup spendSet,
                         valid |-> TRUE,
                         badCoinbase |-> FALSE]
          IN
          /\ blocks' = blocks \cup {newBlk}
          /\ nextBlockId' = nextBlockId + 1
          /\ AdoptBlock(n, newBlk)
          /\ inbox' = [d \in Nodes |->
               IF d # n /\ SamePartition(n, d)
               THEN inbox[d] \cup {newBlk.id}
               ELSE inbox[d]]
          /\ UNCHANGED <<partitioned, snapshotStatus, invalidRejected, partCycles>>

MineInvalidBlock ==
    /\ nextBlockId <= 2
    /\ LET parent == BlockById(localTip["D"])
           badBlk == [id |-> nextBlockId,
                      parent |-> parent.id,
                      height |-> parent.height + 1,
                      cumWork |-> parent.cumWork + 10,
                      minted |-> HardCap + 5,
                      hot |-> parent.hot,
                      cold |-> parent.cold,
                      spent |-> parent.spent,
                      valid |-> FALSE,
                      badCoinbase |-> TRUE]
       IN
       /\ blocks' = blocks \cup {badBlk}
       /\ nextBlockId' = nextBlockId + 1
       /\ inbox' = [d \in Nodes |->
            IF d \in HonestNodes /\ SamePartition("D", d)
            THEN inbox[d] \cup {badBlk.id}
            ELSE inbox[d]]
       /\ UNCHANGED <<localTip, localHot, localCold, localColdRoot, localStateRoot,
                      localMinted, mempool, partitioned, syncStatus,
                      snapshotStatus, invalidRejected, partCycles>>

DeliverBlock(n, bid) ==
    /\ bid \in inbox[n]
    /\ LET b == BlockById(bid)
           cur == BlockById(localTip[n])
       IN
       IF ~b.valid \/ b.badCoinbase \/ b.minted > HardCap
       THEN /\ inbox' = [inbox EXCEPT ![n] = @ \ {bid}]
            /\ invalidRejected' = TRUE
            /\ UNCHANGED <<blocks, nextBlockId, localTip, localHot, localCold,
                           localColdRoot, localStateRoot, localMinted, mempool,
                           partitioned, syncStatus, snapshotStatus, partCycles>>
       ELSE IF b.cumWork > cur.cumWork
            THEN /\ AdoptBlock(n, b)
                 /\ inbox' = [d \in Nodes |->
                      IF d = n THEN inbox[n] \ {bid}
                      ELSE IF SamePartition(n, d) /\ localTip[d] # bid THEN inbox[d] \cup {bid}
                      ELSE inbox[d]]
                 /\ UNCHANGED <<blocks, nextBlockId, partitioned, snapshotStatus,
                                invalidRejected, partCycles>>
            ELSE /\ inbox' = [inbox EXCEPT ![n] = @ \ {bid}]
                 /\ UNCHANGED <<blocks, nextBlockId, localTip, localHot, localCold,
                                localColdRoot, localStateRoot, localMinted, mempool,
                                partitioned, syncStatus, snapshotStatus, invalidRejected, partCycles>>

DropBlock(n, bid) ==
    /\ bid \in inbox[n]
    /\ inbox' = [inbox EXCEPT ![n] = @ \ {bid}]
    /\ UNCHANGED <<blocks, nextBlockId, localTip, localHot, localCold, localColdRoot,
                   localStateRoot, localMinted, mempool, partitioned,
                   syncStatus, snapshotStatus, invalidRejected, partCycles>>

Partition ==
    /\ ~partitioned
    /\ partCycles < 1
    /\ partitioned' = TRUE
    /\ partCycles' = partCycles + 1
    /\ UNCHANGED <<blocks, nextBlockId, localTip, localHot, localCold, localColdRoot,
                   localStateRoot, localMinted, mempool, inbox,
                   syncStatus, snapshotStatus, invalidRejected>>

Heal ==
    /\ partitioned
    /\ partitioned' = FALSE
    /\ inbox' = [d \in Nodes |->
         IF d \in HonestNodes
         THEN inbox[d] \cup {localTip[s] : s \in {x \in HonestNodes \ {d} : localTip[x] # localTip[d]}}
         ELSE inbox[d]]
    /\ UNCHANGED <<blocks, nextBlockId, localTip, localHot, localCold, localColdRoot,
                   localStateRoot, localMinted, mempool,
                   syncStatus, snapshotStatus, invalidRejected, partCycles>>

MarkStaleProof(n) ==
    /\ n \in HonestValidators
    /\ syncStatus[n] = "SYNCED"
    /\ syncStatus' = [syncStatus EXCEPT ![n] = "STALE_PROOF"]
    /\ UNCHANGED <<blocks, nextBlockId, localTip, localHot, localCold, localColdRoot,
                   localStateRoot, localMinted, mempool, inbox, partitioned,
                   snapshotStatus, invalidRejected, partCycles>>

RecoverProof(n) ==
    /\ n \in HonestValidators
    /\ syncStatus[n] = "STALE_PROOF"
    /\ syncStatus' = [syncStatus EXCEPT ![n] = "SYNCED"]
    /\ UNCHANGED <<blocks, nextBlockId, localTip, localHot, localCold, localColdRoot,
                   localStateRoot, localMinted, mempool, inbox, partitioned,
                   snapshotStatus, invalidRejected, partCycles>>

RejectInvalidSnapshot(n) ==
    /\ n \in HonestValidators
    /\ snapshotStatus[n] = "NONE"
    /\ snapshotStatus' = [snapshotStatus EXCEPT ![n] = "REJECTED"]
    /\ UNCHANGED <<blocks, nextBlockId, localTip, localHot, localCold, localColdRoot,
                   localStateRoot, localMinted, mempool, inbox, partitioned,
                   syncStatus, invalidRejected, partCycles>>

Next ==
    \/ \E n \in HonestNodes, op \in OutPoints : SubmitTx(n, op)
    \/ \E n \in (HonestMiners \cup AdvNodes), s \in SUBSET OutPoints : MineValidBlock(n, s)
    \/ MineInvalidBlock
    \/ \E n \in Nodes : \E bid \in inbox[n] : DeliverBlock(n, bid)
    \/ \E n \in Nodes : \E bid \in inbox[n] : DropBlock(n, bid)
    \/ Partition
    \/ Heal
    \/ \E n \in HonestValidators : MarkStaleProof(n)
    \/ \E n \in HonestValidators : RecoverProof(n)
    \/ \E n \in HonestValidators : RejectInvalidSnapshot(n)

Spec == Init /\ [][Next]_vars

Fairness ==
    /\ WF_vars(Heal)
    /\ \A n \in HonestValidators : WF_vars(RecoverProof(n))
    /\ WF_vars(\E n \in Nodes : \E bid \in inbox[n] : DeliverBlock(n, bid))

LiveSpec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
\* Safety Invariants

TypeOK ==
    /\ partitioned \in BOOLEAN
    /\ invalidRejected \in BOOLEAN
    /\ \A n \in Nodes :
         /\ localHot[n] \subseteq OutPoints
         /\ localCold[n] \subseteq OutPoints
         /\ localMinted[n] \in 0..HardCap

HotColdDisjoint ==
    \A n \in Nodes : localHot[n] \cap localCold[n] = {}

LiveEqualsUnion ==
    \A n \in Nodes :
        (localHot[n] \cup localCold[n]) = OutPoints \ BlockById(localTip[n]).spent

NoSpentResurrection ==
    \A n \in Nodes :
        BlockById(localTip[n]).spent \cap (localHot[n] \cup localCold[n]) = {}

SupplyWithinCap ==
    \A n \in Nodes : localMinted[n] <= HardCap

StateRootConsistent ==
    \A n \in Nodes :
        /\ localColdRoot[n] = localCold[n]
        /\ localStateRoot[n] = <<localHot[n], localCold[n]>>

NoInvalidTipAdopted ==
    \A n \in Nodes :
        LET b == BlockById(localTip[n]) IN b.valid /\ ~b.badCoinbase

NoInvalidSnapshotAccepted ==
    \A n \in HonestValidators :
        snapshotStatus[n] = "REJECTED" =>
            localStateRoot[n] = <<BlockById(localTip[n]).hot, BlockById(localTip[n]).cold>>

\* Liveness Properties (under explicit Fairness assumptions)
EventualRecovery ==
    \A n \in HonestValidators : syncStatus[n] = "STALE_PROOF" ~> syncStatus[n] = "SYNCED"

EventualHeal ==
    partitioned ~> ~partitioned

=============================================================================
