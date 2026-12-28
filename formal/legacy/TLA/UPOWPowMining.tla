--------------------------- MODULE UPOWPowMining ---------------------------
(***************************************************************************)
(* U-PoW PoW TLA+ Model 1: Multi-Miner Competition, Invalid PoW & Version  *)
(* Downgrade Rejection.                                                    *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Miners, MinActiveVersion, MaxTarget

VARIABLES
    blocks,           \* Set of mined block records
    nextId,           \* Bounded fresh id counter
    tipOf,            \* Miner -> block id
    invalidAccepted,  \* BOOLEAN (must always stay FALSE)
    downgradeAccepted \* BOOLEAN (must always stay FALSE)

vars == <<blocks, nextId, tipOf, invalidAccepted, downgradeAccepted>>

Genesis == [id |-> 0, parent |-> 0, version |-> MinActiveVersion,
            digest |-> 0, target |-> MaxTarget, valid |-> TRUE, height |-> 0]

BlockById(bid) == CHOOSE b \in blocks : b.id = bid

IsValidPow(b) ==
    /\ b.version >= MinActiveVersion
    /\ b.target >= 1
    /\ b.target <= MaxTarget
    /\ b.digest <= b.target

Init ==
    /\ blocks = {Genesis}
    /\ nextId = 1
    /\ tipOf = [m \in Miners |-> 0]
    /\ invalidAccepted = FALSE
    /\ downgradeAccepted = FALSE

MineCandidate(m, ver, dig, tgt) ==
    /\ nextId <= 3
    /\ LET parent == BlockById(tipOf[m])
           b == [id |-> nextId, parent |-> parent.id, version |-> ver,
                 digest |-> dig, target |-> tgt,
                 valid |-> (ver >= MinActiveVersion /\ tgt >= 1 /\ tgt <= MaxTarget /\ dig <= tgt),
                 height |-> parent.height + 1]
       IN
       /\ blocks' = blocks \cup {b}
       /\ nextId' = nextId + 1
       /\ IF IsValidPow(b)
          THEN /\ tipOf' = [tipOf EXCEPT ![m] = b.id]
               /\ UNCHANGED <<invalidAccepted, downgradeAccepted>>
          ELSE UNCHANGED <<tipOf, invalidAccepted, downgradeAccepted>>

DeliverTo(m, bid) ==
    /\ bid \in {b.id : b \in blocks}
    /\ LET b == BlockById(bid)
           cur == BlockById(tipOf[m])
       IN
       IF IsValidPow(b) /\ b.height > cur.height
       THEN /\ tipOf' = [tipOf EXCEPT ![m] = bid]
            /\ UNCHANGED <<blocks, nextId, invalidAccepted, downgradeAccepted>>
       ELSE UNCHANGED vars

Next ==
    \/ \E m \in Miners, ver \in {MinActiveVersion - 1, MinActiveVersion},
          dig \in {0, MaxTarget, MaxTarget + 1}, tgt \in {MaxTarget} :
            MineCandidate(m, ver, dig, tgt)
    \/ \E m \in Miners : \E b \in blocks : DeliverTo(m, b.id)

Spec == Init /\ [][Next]_vars

\* Safety Invariants
NoInvalidPowAccepted ==
    /\ ~invalidAccepted
    /\ \A m \in Miners : IsValidPow(BlockById(tipOf[m]))

NoDowngradedVersionAccepted ==
    /\ ~downgradeAccepted
    /\ \A m \in Miners : BlockById(tipOf[m]).version >= MinActiveVersion

DeterministicValidation ==
    \A b \in blocks : b.valid <=> IsValidPow(b)

=============================================================================
