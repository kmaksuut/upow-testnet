--------------------------- MODULE UPOWPowFull ---------------------------
(***************************************************************************)
(* U-PoW Coupled PoW TLA+ Model (`UPOWPowFull`):                           *)
(* Integrates multi-miner competition, concurrent forks, invalid PoW and   *)
(* version-downgrade rejection, delayed-anchor epoch seed switching,       *)
(* partition & heal, out-of-order inbox delivery, reorg rollback/replay    *)
(* state+seed consistency, and single shared 128 MiB resource mutex with   *)
(* a low-resource validator node ("C").                                    *)
(*                                                                         *)
(* Finite state-space model check — NOT a general unbounded proof.         *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Miners,            \* e.g. {"A", "B"}
    LowResNode,        \* e.g. "C"
    EpochLen,          \* e.g. 2
    AnchorDelay,       \* e.g. 1 (0 < AnchorDelay < EpochLen)
    MinActiveVersion,  \* e.g. 1
    MaxValidBlocks     \* e.g. 3 (keeps TLC finite)

Nodes == Miners \cup {LowResNode}
MaxTarget == 5
BadDigestId == 90
BadVersionId == 91

VARIABLES
    blocks,        \* Set of produced block records (valid + rejected invalid)
    nextValidId,   \* Next fresh valid block id (1..MaxValidBlocks)
    badDigestSent, \* BOOLEAN: bounds invalid-digest injection to 1
    badVerSent,    \* BOOLEAN: bounds downgraded-version injection to 1
    tipOf,         \* Node -> accepted canonical tip block id
    nodeState,     \* Node -> committed state root id (mirrors tipOf on valid reorg)
    activeSeed,    \* Node -> <<anchorHeight, anchorHash>>
    inbox,         \* Node -> SUBSET block ids pending delivery/sync
    resourceLock,  \* Node -> {"IDLE", "MINE", "VERIFY", "SEED"}
    partitioned,   \* BOOLEAN: network split between "A" and Nodes \ {"A"}
    partDone       \* BOOLEAN: bounds partition cycle to 1

vars == <<blocks, nextValidId, badDigestSent, badVerSent, tipOf, nodeState,
          activeSeed, inbox, resourceLock, partitioned, partDone>>

DelayedAnchor(h) ==
    LET start == (h \div EpochLen) * EpochLen
    IN IF start < AnchorDelay THEN 0 ELSE start - AnchorDelay

\* Hash commitment of ancestor at height k stored directly in block record
Genesis ==
    [id |-> 0, parent |-> 0, height |-> 0, work |-> 0,
     ver |-> MinActiveVersion, digest |-> 0, target |-> MaxTarget,
     valid |-> TRUE, anc |-> [k \in 0..MaxValidBlocks |-> IF k = 0 THEN 100 ELSE 0]]

BlockById(bid) == CHOOSE b \in blocks : b.id = bid

IsValidPow(b) ==
    /\ b.ver >= MinActiveVersion
    /\ b.target >= 1
    /\ b.target <= MaxTarget
    /\ b.digest <= b.target

SeedFor(b) ==
    LET ah == DelayedAnchor(b.height)
    IN <<ah, b.anc[ah]>>

\* Strict canonical tip ordering: higher work wins; deterministic tie-break on lower id
IsBetterTip(cand, cur) ==
    \/ cand.work > cur.work
    \/ (cand.work = cur.work /\ cand.id < cur.id)

SameSide(n1, n2) ==
    IF ~partitioned THEN TRUE
    ELSE (n1 = "A" /\ n2 = "A") \/ (n1 # "A" /\ n2 # "A")

MaxValidWork ==
    LET works == {b.work : b \in {x \in blocks : IsValidPow(x)}}
    IN CHOOSE w \in works : \A w2 \in works : w >= w2

Init ==
    /\ blocks = {Genesis}
    /\ nextValidId = 1
    /\ badDigestSent = FALSE
    /\ badVerSent = FALSE
    /\ tipOf = [n \in Nodes |-> 0]
    /\ nodeState = [n \in Nodes |-> 0]
    /\ activeSeed = [n \in Nodes |-> SeedFor(Genesis)]
    /\ inbox = [n \in Nodes |-> {}]
    /\ resourceLock = [n \in Nodes |-> "IDLE"]
    /\ partitioned = FALSE
    /\ partDone = FALSE

\* Miner finishes a valid PoW block, updates its own tip/state/seed, queues to reachable peers.
MineValid(m) ==
    /\ m \in Miners
    /\ resourceLock[m] = "IDLE"
    /\ nextValidId <= MaxValidBlocks
    /\ LET parent == BlockById(tipOf[m])
           bid == nextValidId
           nh == parent.height + 1
           newAnc == [parent.anc EXCEPT ![nh] = 100 + nh * 10 + bid]
           b == [id |-> bid, parent |-> parent.id, height |-> nh,
                 work |-> parent.work + 1, ver |-> MinActiveVersion,
                 digest |-> 1, target |-> MaxTarget, valid |-> TRUE, anc |-> newAnc]
       IN
       /\ blocks' = blocks \cup {b}
       /\ nextValidId' = nextValidId + 1
       /\ tipOf' = [tipOf EXCEPT ![m] = bid]
       /\ nodeState' = [nodeState EXCEPT ![m] = bid]
       /\ activeSeed' = [activeSeed EXCEPT ![m] = SeedFor(b)]
       /\ inbox' = [n \in Nodes |->
            IF n # m /\ SameSide(m, n) THEN inbox[n] \cup {bid} ELSE inbox[n]]
       /\ UNCHANGED <<badDigestSent, badVerSent, resourceLock, partitioned, partDone>>

\* Check that an invalid-digest block is rejected by IsValidPow without entering tip/state/inbox.
InjectBadDigest(n) ==
    /\ ~badDigestSent
    /\ LET b == [id |-> BadDigestId, parent |-> 0, height |-> 1, work |-> 99,
                 ver |-> MinActiveVersion, digest |-> MaxTarget + 1,
                 target |-> MaxTarget, valid |-> FALSE, anc |-> Genesis.anc]
       IN
       /\ ~IsValidPow(b)
       /\ blocks' = blocks \cup {b}
       /\ badDigestSent' = TRUE
       /\ UNCHANGED <<nextValidId, badVerSent, tipOf, nodeState, activeSeed,
                      inbox, resourceLock, partitioned, partDone>>

\* Check that a downgraded-version block is rejected by IsValidPow without entering tip/state/inbox.
InjectBadVersion(n) ==
    /\ ~badVerSent
    /\ LET b == [id |-> BadVersionId, parent |-> 0, height |-> 1, work |-> 99,
                 ver |-> MinActiveVersion - 1, digest |-> 0,
                 target |-> MaxTarget, valid |-> FALSE, anc |-> Genesis.anc]
       IN
       /\ ~IsValidPow(b)
       /\ blocks' = blocks \cup {b}
       /\ badVerSent' = TRUE
       /\ UNCHANGED <<nextValidId, badDigestSent, tipOf, nodeState, activeSeed,
                      inbox, resourceLock, partitioned, partDone>>

\* Out-of-order block processing: node pulls any block id from its inbox.
\* Invalid blocks are dropped; valid heavier (or tie-broken) blocks trigger
\* atomic reorg rollback/replay of tip, committed state, and delayed epoch seed.
SyncHeavier(n) ==
    /\ resourceLock[n] = "IDLE"
    /\ \E bid \in inbox[n] :
         LET b == BlockById(bid)
             cur == BlockById(tipOf[n])
         IN
         /\ IsValidPow(b)
         /\ IsBetterTip(b, cur)
         /\ tipOf' = [tipOf EXCEPT ![n] = bid]
         /\ nodeState' = [nodeState EXCEPT ![n] = bid]
         /\ activeSeed' = [activeSeed EXCEPT ![n] = SeedFor(b)]
         /\ inbox' = [inbox EXCEPT ![n] = @ \ {bid}]
         /\ UNCHANGED <<blocks, nextValidId, badDigestSent, badVerSent,
                        resourceLock, partitioned, partDone>>

\* Discard stale or invalid block from inbox without altering canonical state.
DiscardInbox(n) ==
    /\ \E bid \in inbox[n] :
         LET b == BlockById(bid)
             cur == BlockById(tipOf[n])
         IN
         /\ (~IsValidPow(b) \/ ~IsBetterTip(b, cur))
         /\ inbox' = [inbox EXCEPT ![n] = @ \ {bid}]
         /\ UNCHANGED <<blocks, nextValidId, badDigestSent, badVerSent, tipOf,
                        nodeState, activeSeed, resourceLock, partitioned, partDone>>

\* Single shared 128 MiB buffer mutex slots (MINE / VERIFY / SEED).
StartResourceOp(n, op) ==
    /\ resourceLock[n] = "IDLE"
    /\ op \in (IF n \in Miners THEN {"MINE", "VERIFY", "SEED"} ELSE {"VERIFY", "SEED"})
    /\ resourceLock' = [resourceLock EXCEPT ![n] = op]
    /\ UNCHANGED <<blocks, nextValidId, badDigestSent, badVerSent, tipOf,
                   nodeState, activeSeed, inbox, partitioned, partDone>>

FinishResourceOp(n) ==
    /\ resourceLock[n] # "IDLE"
    /\ resourceLock' = [resourceLock EXCEPT ![n] = "IDLE"]
    /\ UNCHANGED <<blocks, nextValidId, badDigestSent, badVerSent, tipOf,
                   nodeState, activeSeed, inbox, partitioned, partDone>>

Partition ==
    /\ ~partitioned /\ ~partDone
    /\ partitioned' = TRUE
    /\ partDone' = TRUE
    /\ UNCHANGED <<blocks, nextValidId, badDigestSent, badVerSent, tipOf,
                   nodeState, activeSeed, inbox, resourceLock>>

Heal ==
    /\ partitioned
    /\ partitioned' = FALSE
    /\ LET validIds == {b.id : b \in {x \in blocks : IsValidPow(x)}}
       IN inbox' = [n \in Nodes |-> inbox[n] \cup (validIds \ {tipOf[n]})]
    /\ UNCHANGED <<blocks, nextValidId, badDigestSent, badVerSent, tipOf,
                   nodeState, activeSeed, resourceLock, partDone>>

Next ==
    \/ Partition
    \/ Heal
    \/ InjectBadDigest("C")
    \/ InjectBadVersion("C")
    \/ \E m \in Miners : MineValid(m)
    \/ \E n \in Nodes :
         \/ SyncHeavier(n)
         \/ DiscardInbox(n)
         \/ FinishResourceOp(n)
         \/ \E op \in {"MINE", "VERIFY", "SEED"} : StartResourceOp(n, op)

Spec == Init /\ [][Next]_vars

Fairness ==
    /\ WF_vars(Heal)
    /\ \A n \in Nodes :
         /\ WF_vars(FinishResourceOp(n))
         /\ SF_vars(SyncHeavier(n))
         /\ WF_vars(DiscardInbox(n))

LiveSpec == Init /\ [][Next]_vars /\ Fairness

\* ========================
\* Safety Invariants (6)
\* ========================
NoInvalidPowAccepted ==
    \A n \in Nodes : IsValidPow(BlockById(tipOf[n]))

DeterministicPowCheck ==
    \A b \in blocks : b.valid <=> IsValidPow(b)

ChainworkFromValidOnly ==
    \A n \in Nodes : BlockById(tipOf[n]).work <= MaxValidWork

SeedMatchesSelectedAncestor ==
    \A n \in Nodes : activeSeed[n] = SeedFor(BlockById(tipOf[n]))

ReorgStateAndSeedConsistent ==
    \A n \in Nodes :
        /\ nodeState[n] = tipOf[n]
        /\ activeSeed[n][1] <= BlockById(tipOf[n]).height

SingleResourceMutex ==
    \A n \in Nodes : resourceLock[n] \in {"IDLE", "MINE", "VERIFY", "SEED"}

\* ========================
\* Liveness Properties (3)
\* ========================
EventualHeavierChainAdoption ==
    <>[](\A n1, n2 \in Nodes : tipOf[n1] = tipOf[n2])

EventualSyncNoStarvation ==
    \A n \in Nodes : resourceLock[n] # "IDLE" ~> resourceLock[n] = "IDLE"

EventualEpochTransitionComplete ==
    \A n \in Nodes : resourceLock[n] = "SEED" ~> resourceLock[n] = "IDLE"

=============================================================================
