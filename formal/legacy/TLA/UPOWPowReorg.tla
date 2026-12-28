--------------------------- MODULE UPOWPowReorg ---------------------------
(***************************************************************************)
(* U-PoW PoW TLA+ Model 3: Reorg Across Epoch Boundary & Seed Switching    *)
(***************************************************************************)
EXTENDS Naturals, TLC

VARIABLES
    branch,       \* "GENESIS", "A", "B"
    height,       \* 0..3
    activeSeed,   \* Abstract seed currently loaded in node
    datasetEpoch, \* Epoch id of active PoW dataset/buffer
    step

vars == <<branch, height, activeSeed, datasetEpoch, step>>

\* EpochLen = 2; Branch A anchor at h=2 is "SEED_A2"; Branch B anchor at h=2 is "SEED_B2".
SeedOf(br, h) ==
    IF h < 2 THEN "SEED_G0"
    ELSE IF br = "A" THEN "SEED_A2"
    ELSE "SEED_B2"

Init ==
    /\ branch = "GENESIS"
    /\ height = 0
    /\ activeSeed = "SEED_G0"
    /\ datasetEpoch = 0
    /\ step = "START"

ExtendA_Epoch0 ==
    /\ step = "START"
    /\ branch' = "A"
    /\ height' = 1
    /\ activeSeed' = SeedOf("A", 1)
    /\ datasetEpoch' = 0
    /\ step' = "A1"

ExtendA_Epoch1 ==
    /\ step = "A1"
    /\ height' = 2
    /\ activeSeed' = SeedOf("A", 2)
    /\ datasetEpoch' = 1
    /\ step' = "A2"
    /\ UNCHANGED branch

ReorgToB_Epoch1 ==
    /\ step = "A2"
    /\ branch' = "B"
    /\ height' = 3
    /\ activeSeed' = SeedOf("B", 3)
    /\ datasetEpoch' = 1
    /\ step' = "DONE_B"

Next == ExtendA_Epoch0 \/ ExtendA_Epoch1 \/ ReorgToB_Epoch1

Spec == Init /\ [][Next]_vars

\* Safety Invariants
ReorgSeedExact ==
    activeSeed = SeedOf(branch, height)

NoStaleDatasetAfterReorg ==
    step = "DONE_B" => (activeSeed = "SEED_B2" /\ datasetEpoch = 1)

=============================================================================
