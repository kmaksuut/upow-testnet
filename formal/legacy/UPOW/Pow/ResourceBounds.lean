import UPOW.Pow.PowValidity

/-!
# U-PoW PoW Module 8: Node PoW Resource Bounds (P-10)

Models the relationship between per-worker 128 MiB PoW scratchpads, node base RAM,
and headless Linux OS reserve on a 1 GiB (`1024 MiB`) Raspberry Pi 3B+ target.

- **Explicit warning:** Modeled arithmetic bounds ONLY — NOT an empirical Raspberry Pi
  RSS measurement. Real device measurements belong in `09_BENCHMARK_PLAN.md`.

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Pow

def oneMiB : Nat := 1024 * 1024
def oneGiB : Nat := 1024 * oneMiB
def targetPoWScratchpadBytes : Nat := 128 * oneMiB

/-- Modeled total RAM consumption for a node running `workers` per-nonce PoW workers. -/
structure PowNodeMemoryModel where
  workers : Nat
  scratchpadPerWorkerBytes : Nat
  nodeBaseBytes : Nat
  osReserveBytes : Nat
  deriving DecidableEq, Repr

/-- Total modeled node + PoW + OS resident memory. -/
def PowNodeMemoryModel.totalBytes (m : PowNodeMemoryModel) : Nat :=
  m.workers * m.scratchpadPerWorkerBytes + m.nodeBaseBytes + m.osReserveBytes

/--
**P-10a (Single-Worker 128 MiB Modeled Fit):**
A node running `1` shared 128 MiB PoW worker, `256 MiB` node base pools, and `200 MiB`
OS/allocator reserve totals `584 MiB ≤ 1024 MiB` (`440 MiB` modeled headroom).
-/
theorem single_worker_128mib_budget_bound :
    let m : PowNodeMemoryModel :=
      { workers := 1
        scratchpadPerWorkerBytes := targetPoWScratchpadBytes
        nodeBaseBytes := 256 * oneMiB
        osReserveBytes := 200 * oneMiB }
    m.totalBytes ≤ oneGiB := by
  unfold PowNodeMemoryModel.totalBytes targetPoWScratchpadBytes oneGiB oneMiB
  norm_num

/--
**P-10b (Multi-Worker OOM Warning):**
With `128 MiB` per worker and at least `256 MiB` combined node + OS overhead,
`6` concurrent workers already hit `100%` of `1 GiB` (`1024 MiB`, zero headroom),
and running `7` or more concurrent mining workers **strictly exceeds `1 GiB`**!
This justifies restricting low-RAM Raspberry Pi nodes to `1` shared PoW buffer.
-/
theorem multi_worker_exceeds_1gib (workers : Nat) (hWorkers : 7 ≤ workers)
    (nodeBase osReserve : Nat) (hBase : 256 * oneMiB ≤ nodeBase + osReserve) :
    let m : PowNodeMemoryModel :=
      { workers := workers
        scratchpadPerWorkerBytes := targetPoWScratchpadBytes
        nodeBaseBytes := nodeBase
        osReserveBytes := osReserve }
    oneGiB < m.totalBytes := by
  unfold oneMiB at hBase
  unfold PowNodeMemoryModel.totalBytes targetPoWScratchpadBytes oneGiB oneMiB
  dsimp only
  have hW : 7 * (128 * (1024 * 1024)) ≤ workers * (128 * (1024 * 1024)) :=
    Nat.mul_le_mul_right _ hWorkers
  omega

end UPOW.Pow
