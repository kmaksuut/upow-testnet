-------------------------- MODULE UPOWPowNetwork --------------------------
(***************************************************************************)
(* U-PoW PoW TLA+ Model 4: Partition, Delayed/Reordered Messages, Old PoW  *)
(* Version Rejection, Low-Resource Verification Pause/Resume & Liveness.   *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Nodes, MinActiveVersion, EpochLen

VARIABLES
    tipWork,          \* Node -> Nat (heavier valid chain work)
    tipSeed,          \* Node -> Nat (anchor height of current tip)
    partitioned,      \* BOOLEAN
    lowResourceBusy,  \* Node -> BOOLEAN (TRUE during 128 MiB verify slot)
    seedComputing,    \* Node -> BOOLEAN
    maxKnownWork,     \* Nat (highest valid work produced in network)
    partDone,         \* BOOLEAN (bounds partition cycle to 1)
    pendingUpgradeBad \* BOOLEAN (whether an old-version block was seen & rejected)

vars == <<tipWork, tipSeed, partitioned, lowResourceBusy, seedComputing,
          maxKnownWork, partDone, pendingUpgradeBad>>

Init ==
    /\ tipWork = [n \in Nodes |-> 0]
    /\ tipSeed = [n \in Nodes |-> 0]
    /\ partitioned = FALSE
    /\ lowResourceBusy = [n \in Nodes |-> FALSE]
    /\ seedComputing = [n \in Nodes |-> FALSE]
    /\ maxKnownWork = 0
    /\ partDone = FALSE
    /\ pendingUpgradeBad = FALSE

MineValid(n) ==
    /\ ~lowResourceBusy[n]
    /\ ~seedComputing[n]
    /\ maxKnownWork < 2
    /\ LET nw == tipWork[n] + 1 IN
       /\ tipWork' = [tipWork EXCEPT ![n] = nw]
       /\ tipSeed' = [tipSeed EXCEPT ![n] = (nw \div EpochLen) * EpochLen]
       /\ maxKnownWork' = IF nw > maxKnownWork THEN nw ELSE maxKnownWork
       /\ UNCHANGED <<partitioned, lowResourceBusy, seedComputing, partDone, pendingUpgradeBad>>

RejectOldVersion(n) ==
    /\ ~pendingUpgradeBad
    /\ pendingUpgradeBad' = TRUE
    /\ UNCHANGED <<tipWork, tipSeed, partitioned, lowResourceBusy, seedComputing,
                   maxKnownWork, partDone>>

StartVerifyPause(n) ==
    /\ ~lowResourceBusy[n]
    /\ ~seedComputing[n]
    /\ lowResourceBusy' = [lowResourceBusy EXCEPT ![n] = TRUE]
    /\ UNCHANGED <<tipWork, tipSeed, partitioned, seedComputing, maxKnownWork, partDone, pendingUpgradeBad>>

FinishVerifyResume(n) ==
    /\ lowResourceBusy[n]
    /\ lowResourceBusy' = [lowResourceBusy EXCEPT ![n] = FALSE]
    /\ UNCHANGED <<tipWork, tipSeed, partitioned, seedComputing, maxKnownWork, partDone, pendingUpgradeBad>>

StartSeedCompute(n) ==
    /\ ~seedComputing[n]
    /\ ~lowResourceBusy[n]
    /\ seedComputing' = [seedComputing EXCEPT ![n] = TRUE]
    /\ UNCHANGED <<tipWork, tipSeed, partitioned, lowResourceBusy, maxKnownWork, partDone, pendingUpgradeBad>>

FinishSeedCompute(n) ==
    /\ seedComputing[n]
    /\ seedComputing' = [seedComputing EXCEPT ![n] = FALSE]
    /\ UNCHANGED <<tipWork, tipSeed, partitioned, lowResourceBusy, maxKnownWork, partDone, pendingUpgradeBad>>

Partition ==
    /\ ~partitioned /\ ~partDone
    /\ partitioned' = TRUE
    /\ partDone' = TRUE
    /\ UNCHANGED <<tipWork, tipSeed, lowResourceBusy, seedComputing, maxKnownWork, pendingUpgradeBad>>

Heal ==
    /\ partitioned
    /\ partitioned' = FALSE
    /\ UNCHANGED <<tipWork, tipSeed, lowResourceBusy, seedComputing, maxKnownWork, partDone, pendingUpgradeBad>>

SyncHeavier(n) ==
    /\ ~partitioned
    /\ ~lowResourceBusy[n]
    /\ ~seedComputing[n]
    /\ tipWork[n] < maxKnownWork
    /\ tipWork' = [tipWork EXCEPT ![n] = maxKnownWork]
    /\ tipSeed' = [tipSeed EXCEPT ![n] = (maxKnownWork \div EpochLen) * EpochLen]
    /\ UNCHANGED <<partitioned, lowResourceBusy, seedComputing, maxKnownWork, partDone, pendingUpgradeBad>>

Next ==
    \/ Partition
    \/ Heal
    \/ \E n \in Nodes :
         \/ MineValid(n)
         \/ RejectOldVersion(n)
         \/ StartVerifyPause(n)
         \/ FinishVerifyResume(n)
         \/ StartSeedCompute(n)
         \/ FinishSeedCompute(n)
         \/ SyncHeavier(n)

Spec == Init /\ [][Next]_vars

Fairness ==
    /\ WF_vars(Heal)
    /\ \A n \in Nodes :
         /\ WF_vars(FinishVerifyResume(n))
         /\ WF_vars(FinishSeedCompute(n))
         /\ SF_vars(SyncHeavier(n))

LiveSpec == Init /\ [][Next]_vars /\ Fairness

\* Safety Invariants
ConsistentChainWork ==
    \A n \in Nodes : tipWork[n] <= maxKnownWork

DeterministicSeedOnSameTip ==
    \A n1, n2 \in Nodes : tipWork[n1] = tipWork[n2] => tipSeed[n1] = tipSeed[n2]

ValidSeedRange ==
    \A n \in Nodes : tipSeed[n] <= tipWork[n]

\* Liveness Properties (under Fairness)
EventualHeavierChainAdoption ==
    <>[](\A n \in Nodes : tipWork[n] = maxKnownWork)

EventualEpochSeedComplete ==
    \A n \in Nodes : seedComputing[n] ~> ~seedComputing[n]

VerificationDoesNotStarveNetwork ==
    \A n \in Nodes : lowResourceBusy[n] ~> ~lowResourceBusy[n]

=============================================================================
