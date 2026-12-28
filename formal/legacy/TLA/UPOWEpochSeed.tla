--------------------------- MODULE UPOWEpochSeed ---------------------------
(***************************************************************************)
(* U-PoW PoW TLA+ Model 2: Deterministic Epoch Seed & Boundary Agreement   *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Nodes, EpochLen, MaxHeight

VARIABLES
    heightOf,   \* Node -> Nat
    hashAt,     \* Canonical chain height -> abstract block hash
    seedOf      \* Node -> derived epoch seed <<anchorHeight, hash>>

vars == <<heightOf, hashAt, seedOf>>

AnchorHeight(h) == (h \div EpochLen) * EpochLen
SeedFor(h) == <<AnchorHeight(h), hashAt[AnchorHeight(h)]>>

Init ==
    /\ heightOf = [n \in Nodes |-> 0]
    /\ hashAt = [k \in 0..MaxHeight |-> 100 + k]
    /\ seedOf = [n \in Nodes |-> SeedFor(0)]

AdvanceNode(n) ==
    /\ heightOf[n] < MaxHeight
    /\ LET nh == heightOf[n] + 1 IN
       /\ heightOf' = [heightOf EXCEPT ![n] = nh]
       /\ seedOf' = [seedOf EXCEPT ![n] = SeedFor(nh)]
       /\ UNCHANGED hashAt

Next == \E n \in Nodes : AdvanceNode(n)

Spec == Init /\ [][Next]_vars

\* Safety Invariants
SameHistorySameSeed ==
    \A n1, n2 \in Nodes : heightOf[n1] = heightOf[n2] => seedOf[n1] = seedOf[n2]

SameEpochSameSeed ==
    \A n1, n2 \in Nodes :
        (heightOf[n1] \div EpochLen) = (heightOf[n2] \div EpochLen) =>
            seedOf[n1] = seedOf[n2]

SeedNeverFromFuture ==
    \A n \in Nodes : seedOf[n][1] <= heightOf[n]

=============================================================================
