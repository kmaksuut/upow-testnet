---------------------- MODULE UPOWResourceScheduler ----------------------
(***************************************************************************)
(* U-PoW Phase 7.7 Resource Scheduler & Priority Mutex Model               *)
(* Models bounded queues, shared 128 MiB PoW workspace, mining pause,      *)
(* sync, signature check, local API query, non-zero invalid-input cost,    *)
(* and temporary proof-provider outage.                                    *)
(*                                                                         *)
(* Also includes a Witness invariant (`NotForkEpochReorg`) to confirm      *)
(* reachability of fork + epoch change + reorg in a single execution trace.*)
(***************************************************************************)
EXTENDS Naturals, TLC

CONSTANTS
    MaxQ,           \* e.g. 2 (bounded verification queue)
    UsePrioritySF,  \* TRUE = priority/SF scheduler, FALSE = reproduce starvation
    BoundedOutage   \* TRUE = single temporary outage (<>[]providerUp), FALSE = flapping

VARIABLES
    lock,           \* {"IDLE", "MINE", "VERIFY", "SYNC", "SIG", "API"}
    verifyQ,        \* 0..MaxQ (includes invalid headers: non-zero verify cost!)
    apiQ,           \* 0..1
    sigQ,           \* 0..1
    syncNeeded,     \* BOOLEAN
    miningPaused,   \* BOOLEAN
    providerUp,     \* BOOLEAN (temporary proof-provider availability)
    outageUsed,     \* BOOLEAN (bounds temporary outage when BoundedOutage=TRUE)
    invalidSeen,    \* BOOLEAN (invalid input actually entered queue & consumed VERIFY)
    forkSeen,       \* BOOLEAN (for witness trace reachability)
    epochCrossed,   \* BOOLEAN (for witness trace reachability)
    reorgDone       \* BOOLEAN (for witness trace reachability)

vars == <<lock, verifyQ, apiQ, sigQ, syncNeeded, miningPaused, providerUp,
          outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

Init ==
    /\ lock = "IDLE"
    /\ verifyQ = 0
    /\ apiQ = 0
    /\ sigQ = 0
    /\ syncNeeded = FALSE
    /\ miningPaused = FALSE
    /\ providerUp = TRUE
    /\ outageUsed = FALSE
    /\ invalidSeen = FALSE
    /\ forkSeen = FALSE
    /\ epochCrossed = FALSE
    /\ reorgDone = FALSE

\* Arrivals (bounded, synthetic local model)
ArriveHeader(isInvalid) ==
    /\ verifyQ < MaxQ
    /\ verifyQ' = verifyQ + 1
    /\ invalidSeen' = (invalidSeen \/ isInvalid)
    /\ UNCHANGED <<lock, apiQ, sigQ, syncNeeded, miningPaused, providerUp,
                   outageUsed, forkSeen, epochCrossed, reorgDone>>

ArriveApi ==
    /\ apiQ = 0
    /\ apiQ' = 1
    /\ UNCHANGED <<lock, verifyQ, sigQ, syncNeeded, miningPaused, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

ArriveSig ==
    /\ sigQ = 0
    /\ sigQ' = 1
    /\ UNCHANGED <<lock, verifyQ, apiQ, syncNeeded, miningPaused, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

TriggerSyncFork ==
    /\ ~syncNeeded
    /\ syncNeeded' = TRUE
    /\ forkSeen' = TRUE
    /\ UNCHANGED <<lock, verifyQ, apiQ, sigQ, miningPaused, providerUp,
                   outageUsed, invalidSeen, epochCrossed, reorgDone>>

ProviderDown ==
    /\ providerUp
    /\ (~BoundedOutage \/ ~outageUsed)
    /\ providerUp' = FALSE
    /\ outageUsed' = TRUE
    /\ UNCHANGED <<lock, verifyQ, apiQ, sigQ, syncNeeded, miningPaused,
                   invalidSeen, forkSeen, epochCrossed, reorgDone>>

ProviderRecover ==
    /\ ~providerUp
    /\ providerUp' = TRUE
    /\ UNCHANGED <<lock, verifyQ, apiQ, sigQ, syncNeeded, miningPaused,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

\* Shared 128 MiB workspace & CPU slot actions
StartMine ==
    /\ lock = "IDLE"
    /\ ~miningPaused
    /\ lock' = "MINE"
    /\ UNCHANGED <<verifyQ, apiQ, sigQ, syncNeeded, miningPaused, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

PauseMine ==
    /\ lock = "MINE"
    /\ miningPaused' = TRUE
    /\ lock' = "IDLE"
    /\ UNCHANGED <<verifyQ, apiQ, sigQ, syncNeeded, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

FinishMine ==
    /\ lock = "MINE"
    /\ lock' = "IDLE"
    /\ UNCHANGED <<verifyQ, apiQ, sigQ, syncNeeded, miningPaused, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

StartVerify ==
    /\ lock = "IDLE"
    /\ verifyQ > 0
    /\ lock' = "VERIFY"
    /\ miningPaused' = TRUE
    /\ UNCHANGED <<verifyQ, apiQ, sigQ, syncNeeded, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

FinishVerify ==
    /\ lock = "VERIFY"
    /\ verifyQ > 0
    /\ verifyQ' = verifyQ - 1
    /\ lock' = "IDLE"
    /\ miningPaused' = FALSE
    /\ UNCHANGED <<apiQ, sigQ, syncNeeded, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

StartSync ==
    /\ lock = "IDLE"
    /\ syncNeeded
    /\ providerUp
    /\ lock' = "SYNC"
    /\ miningPaused' = TRUE
    /\ epochCrossed' = TRUE
    /\ UNCHANGED <<verifyQ, apiQ, sigQ, syncNeeded, providerUp,
                   outageUsed, invalidSeen, forkSeen, reorgDone>>

FinishSync ==
    /\ lock = "SYNC"
    /\ syncNeeded' = FALSE
    /\ reorgDone' = TRUE
    /\ lock' = "IDLE"
    /\ miningPaused' = FALSE
    /\ UNCHANGED <<verifyQ, apiQ, sigQ, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed>>

StartSig ==
    /\ lock = "IDLE"
    /\ sigQ > 0
    /\ lock' = "SIG"
    /\ UNCHANGED <<verifyQ, apiQ, sigQ, syncNeeded, miningPaused, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

FinishSig ==
    /\ lock = "SIG"
    /\ sigQ' = 0
    /\ lock' = "IDLE"
    /\ UNCHANGED <<verifyQ, apiQ, syncNeeded, miningPaused, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

StartApi ==
    /\ lock = "IDLE"
    /\ apiQ > 0
    /\ lock' = "API"
    /\ UNCHANGED <<verifyQ, apiQ, sigQ, syncNeeded, miningPaused, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

FinishApi ==
    /\ lock = "API"
    /\ apiQ' = 0
    /\ lock' = "IDLE"
    /\ UNCHANGED <<verifyQ, sigQ, syncNeeded, miningPaused, providerUp,
                   outageUsed, invalidSeen, forkSeen, epochCrossed, reorgDone>>

Next ==
    \/ ArriveHeader(FALSE)
    \/ ArriveHeader(TRUE)
    \/ ArriveApi
    \/ ArriveSig
    \/ TriggerSyncFork
    \/ ProviderDown
    \/ ProviderRecover
    \/ StartMine
    \/ PauseMine
    \/ FinishMine
    \/ StartVerify
    \/ FinishVerify
    \/ StartSync
    \/ FinishSync
    \/ StartSig
    \/ FinishSig
    \/ StartApi
    \/ FinishApi

Spec == Init /\ [][Next]_vars

\* Fairness for Liveness (toggled by UsePrioritySF to reproduce starvation!)
Fairness ==
    /\ WF_vars(FinishMine)
    /\ WF_vars(FinishVerify)
    /\ WF_vars(FinishSync)
    /\ WF_vars(FinishSig)
    /\ WF_vars(FinishApi)
    /\ WF_vars(ProviderRecover)
    /\ IF UsePrioritySF
       THEN /\ SF_vars(StartSync)
            /\ SF_vars(StartVerify)
            /\ SF_vars(StartApi)
       ELSE TRUE

LiveSpec == Init /\ [][Next]_vars /\ Fairness

\* Safety Invariants
QueueBounded ==
    /\ verifyQ <= MaxQ
    /\ apiQ <= 1
    /\ sigQ <= 1

ExclusiveWorkspace ==
    lock \in {"IDLE", "MINE", "VERIFY", "SYNC", "SIG", "API"}

PausedWhenVerifying ==
    lock = "VERIFY" => miningPaused

\* Liveness Properties
NoSyncStarvation == syncNeeded ~> ~syncNeeded
NoApiStarvation == apiQ > 0 ~> apiQ = 0
VerifyQueueProgress == verifyQ > 0 ~> lock = "VERIFY"

\* Witness invariant (MUST FAIL when a single trace hits fork + epoch + reorg!)
NotAllEventsSeen == ~(forkSeen /\ epochCrossed /\ reorgDone)

=============================================================================
