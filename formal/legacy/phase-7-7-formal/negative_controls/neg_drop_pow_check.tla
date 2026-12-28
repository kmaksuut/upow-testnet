------------------------ MODULE neg_drop_pow_check ------------------------
(***************************************************************************)
(* Negative Control 2: Isolated copy of UPOWPowFull with `IsValidPow(b)`   *)
(* removed from `SyncHeavier`. TLC MUST violate `NoInvalidPowAccepted`.    *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Miners, LowResNode, EpochLen, AnchorDelay, MinActiveVersion, MaxValidBlocks

Nodes == Miners \cup {LowResNode}
MaxTarget == 5
BadDigestId == 90

VARIABLES blocks, nextValidId, badInjected, tipOf, inbox

vars == <<blocks, nextValidId, badInjected, tipOf, inbox>>

Genesis == [id |-> 0, height |-> 0, work |-> 0, ver |-> MinActiveVersion,
            digest |-> 0, target |-> MaxTarget, valid |-> TRUE]

BlockById(bid) == CHOOSE b \in blocks : b.id = bid

IsValidPow(b) ==
    /\ b.ver >= MinActiveVersion
    /\ b.target >= 1
    /\ b.target <= MaxTarget
    /\ b.digest <= b.target

Init ==
    /\ blocks = {Genesis}
    /\ nextValidId = 1
    /\ badInjected = FALSE
    /\ tipOf = [n \in Nodes |-> 0]
    /\ inbox = [n \in Nodes |-> {}]

InjectBad ==
    /\ ~badInjected
    /\ LET b == [id |-> BadDigestId, height |-> 1, work |-> 99,
                 ver |-> MinActiveVersion, digest |-> MaxTarget + 1,
                 target |-> MaxTarget, valid |-> FALSE]
       IN
       /\ blocks' = blocks \cup {b}
       /\ badInjected' = TRUE
       /\ inbox' = [n \in Nodes |-> inbox[n] \cup {BadDigestId}]
       /\ UNCHANGED <<nextValidId, tipOf>>

\* INTENTIONALLY OMITTED: IsValidPow(b)
SyncHeavierWeak(n) ==
    /\ \E bid \in inbox[n] :
         LET b == BlockById(bid)
             cur == BlockById(tipOf[n])
         IN
         /\ b.work > cur.work
         /\ tipOf' = [tipOf EXCEPT ![n] = bid]
         /\ inbox' = [inbox EXCEPT ![n] = @ \ {bid}]
         /\ UNCHANGED <<blocks, nextValidId, badInjected>>

Next == InjectBad \/ \E n \in Nodes : SyncHeavierWeak(n)

Spec == Init /\ [][Next]_vars

NoInvalidPowAccepted ==
    \A n \in Nodes : IsValidPow(BlockById(tipOf[n]))

=============================================================================
