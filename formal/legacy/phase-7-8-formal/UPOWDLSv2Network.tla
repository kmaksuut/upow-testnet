-------------------------- MODULE UPOWDLSv2Network --------------------------
(***************************************************************************)
(* U-PoW Phase 7.8 — Coupled DLS v2 + Fork + Epoch + Eviction + Partition  *)
(* + Proof Provider Availability Model.                                    *)
(*                                                                         *)
(* Finite state-space model check — NOT an unbounded network proof.        *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Nodes,          \* e.g. {"A", "B"}
    HotCapL,        \* e.g. 1
    EpochLen,       \* e.g. 2
    AnchorDelay,    \* e.g. 1
    MaxBlocks,      \* e.g. 2
    AllowEvict,     \* TRUE normal, FALSE negative control (violates HotCardBoundedByL)
    BoundedOutage,  \* TRUE (<>[]providerUp), FALSE (flapping / permanent outage)
    UseFairSync     \* TRUE (WF/SF), FALSE (no fairness negative control)

VARIABLES
    blocks,         \* Set of valid block records
    nextId,         \* 1..MaxBlocks
    tipOf,          \* Node -> block id
    inbox,          \* Node -> SUBSET block ids
    partitioned,    \* BOOLEAN
    partDone,       \* BOOLEAN
    providerUp,     \* BOOLEAN
    outageUsed,     \* BOOLEAN
    evictSeen,      \* BOOLEAN (witness)
    forkSeen,       \* BOOLEAN (witness)
    epochSeen,      \* BOOLEAN (witness)
    reorgSeen       \* BOOLEAN (witness)

vars == <<blocks, nextId, tipOf, inbox, partitioned, partDone, providerUp,
          outageUsed, evictSeen, forkSeen, epochSeen, reorgSeen>>

DelayedAnchor(h) ==
    LET st == (h \div EpochLen) * EpochLen
    IN IF st < AnchorDelay THEN 0 ELSE st - AnchorDelay

Genesis ==
    [id |-> 0, parent |-> 0, height |-> 0, work |-> 0,
     hot |-> {}, cold |-> {}, spent |-> {}, supply |-> 0,
     seed |-> 0]

BlockById(bid) == CHOOSE b \in blocks : b.id = bid

IsBetter(cand, cur) ==
    \/ cand.work > cur.work
    \/ (cand.work = cur.work /\ cand.id < cur.id)

\* Deterministic DLS v2 eviction: keep newest HotCapL ids, move smaller (older) ids to cold
SmallestOf(S) == CHOOSE x \in S : \A y \in S : x <= y

Init ==
    /\ blocks = {Genesis}
    /\ nextId = 1
    /\ tipOf = [n \in Nodes |-> 0]
    /\ inbox = [n \in Nodes |-> {}]
    /\ partitioned = FALSE
    /\ partDone = FALSE
    /\ providerUp = TRUE
    /\ outageUsed = FALSE
    /\ evictSeen = FALSE
    /\ forkSeen = FALSE
    /\ epochSeen = FALSE
    /\ reorgSeen = FALSE

MineBlock(n) ==
    /\ nextId <= MaxBlocks
    /\ LET par == BlockById(tipOf[n])
           bid == nextId
           nh == par.height + 1
           op == bid
           hStar == par.hot \cup {op}
           needEvict == AllowEvict /\ Cardinality(hStar) > HotCapL
           moved == IF needEvict THEN {SmallestOf(hStar)} ELSE {}
           newHot == hStar \ moved
           newCold == par.cold \cup moved
           anc == DelayedAnchor(nh)
           newSeed == anc * 100 + (IF anc = 0 THEN 0 ELSE par.id)
           b == [id |-> bid, parent |-> par.id, height |-> nh, work |-> par.work + 1,
                 hot |-> newHot, cold |-> newCold, spent |-> par.spent,
                 supply |-> par.supply + 10, seed |-> newSeed]
       IN
       /\ blocks' = blocks \cup {b}
       /\ nextId' = nextId + 1
       /\ tipOf' = [tipOf EXCEPT ![n] = bid]
       /\ inbox' = [m \in Nodes |->
            IF m # n /\ ~partitioned THEN inbox[m] \cup {bid} ELSE inbox[m]]
       /\ evictSeen' = (evictSeen \/ needEvict)
       /\ epochSeen' = (epochSeen \/ (nh >= EpochLen))
       /\ forkSeen' = (forkSeen \/ (\E m \in Nodes : m # n /\ BlockById(tipOf[m]).height = nh /\ tipOf[m] # bid))
       /\ UNCHANGED <<partitioned, partDone, providerUp, outageUsed, reorgSeen>>

SyncBlock(n) ==
    /\ providerUp
    /\ \E bid \in inbox[n] :
         LET b == BlockById(bid)
             cur == BlockById(tipOf[n])
         IN
         /\ IsBetter(b, cur)
         /\ tipOf' = [tipOf EXCEPT ![n] = bid]
         /\ inbox' = [inbox EXCEPT ![n] = @ \ {bid}]
         /\ reorgSeen' = (reorgSeen \/ (cur.id # 0 /\ b.parent # cur.id))
         /\ UNCHANGED <<blocks, nextId, partitioned, partDone, providerUp,
                        outageUsed, evictSeen, forkSeen, epochSeen>>

DropStale(n) ==
    /\ \E bid \in inbox[n] :
         /\ ~IsBetter(BlockById(bid), BlockById(tipOf[n]))
         /\ inbox' = [inbox EXCEPT ![n] = @ \ {bid}]
         /\ UNCHANGED <<blocks, nextId, tipOf, partitioned, partDone, providerUp,
                        outageUsed, evictSeen, forkSeen, epochSeen, reorgSeen>>

Partition ==
    /\ ~partitioned /\ ~partDone
    /\ partitioned' = TRUE
    /\ partDone' = TRUE
    /\ UNCHANGED <<blocks, nextId, tipOf, inbox, providerUp, outageUsed,
                   evictSeen, forkSeen, epochSeen, reorgSeen>>

Heal ==
    /\ partitioned
    /\ partitioned' = FALSE
    /\ LET allIds == {b.id : b \in blocks}
       IN inbox' = [n \in Nodes |-> inbox[n] \cup (allIds \ {tipOf[n]})]
    /\ UNCHANGED <<blocks, nextId, tipOf, partDone, providerUp, outageUsed,
                   evictSeen, forkSeen, epochSeen, reorgSeen>>

ProviderDown ==
    /\ providerUp
    /\ (~BoundedOutage \/ ~outageUsed)
    /\ providerUp' = FALSE
    /\ outageUsed' = TRUE
    /\ UNCHANGED <<blocks, nextId, tipOf, inbox, partitioned, partDone,
                   evictSeen, forkSeen, epochSeen, reorgSeen>>

ProviderUp ==
    /\ ~providerUp
    /\ providerUp' = TRUE
    /\ UNCHANGED <<blocks, nextId, tipOf, inbox, partitioned, partDone,
                   outageUsed, evictSeen, forkSeen, epochSeen, reorgSeen>>

Next ==
    \/ Partition
    \/ Heal
    \/ ProviderDown
    \/ ProviderUp
    \/ \E n \in Nodes :
         \/ MineBlock(n)
         \/ SyncBlock(n)
         \/ DropStale(n)

Spec == Init /\ [][Next]_vars

Fairness ==
    IF UseFairSync
    THEN /\ WF_vars(Heal)
         /\ WF_vars(ProviderUp)
         /\ \A n \in Nodes :
              /\ SF_vars(SyncBlock(n))
              /\ WF_vars(DropStale(n))
    ELSE TRUE

LiveSpec == Init /\ [][Next]_vars /\ Fairness

\* ========================
\* Safety Invariants
\* ========================
HotCardBoundedByL ==
    \A b \in blocks : Cardinality(b.hot) <= HotCapL

LanesDisjoint ==
    \A b \in blocks : b.hot \cap b.cold = {}

ValueConserved ==
    \A b \in blocks : b.supply = b.height * 10

SpentAbsent ==
    \A b \in blocks : (b.hot \cup b.cold) \cap b.spent = {}

SameBranchSameRoot ==
    \A n1, n2 \in Nodes :
        tipOf[n1] = tipOf[n2] =>
            LET b1 == BlockById(tipOf[n1])
                b2 == BlockById(tipOf[n2])
            IN b1.hot = b2.hot /\ b1.cold = b2.cold /\ b1.seed = b2.seed

\* ========================
\* Liveness Properties
\* ========================
EventualCanonicalTip ==
    <>[](\A n1, n2 \in Nodes : tipOf[n1] = tipOf[n2])

\* ========================
\* Witness Invariant (MUST FAIL to confirm reachability!)
\* ========================
NotAllWitnesses ==
    ~(evictSeen /\ epochSeen /\ (forkSeen \/ reorgSeen))

=============================================================================
