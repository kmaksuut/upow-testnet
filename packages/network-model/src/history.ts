// Exact atomic BigInt balance-history reconciliation matching Section 4.8.

export interface BalanceHistoryEventInput {
  txid: string;
  height: number;
  timestampUnix: number;
  kind: "reward" | "incoming" | "outgoing" | "internal" | "burn";
  receivedAtomic: bigint;
  sentAtomic: bigint;
  miningRewardAtomic: bigint;
  feeAtomic: bigint;
  burnAtomic: bigint;
  confirmed: boolean;
  isChangeOnly?: boolean;
  isInternalTransfer?: boolean;
}

export interface ReconciledBalanceSummary {
  totalInAtomic: bigint;
  totalOutAtomic: bigint;
  miningRewardsAtomic: bigint;
  feesPaidAtomic: bigint;
  burnedAtomic: bigint;
  netChangeAtomic: bigint;
  availableAtomic: bigint;
  eventCount: number;
}

export function reconcileBalanceEvents(
  events: BalanceHistoryEventInput[]
): ReconciledBalanceSummary {
  let totalInAtomic = 0n;
  let totalOutAtomic = 0n;
  let miningRewardsAtomic = 0n;
  let feesPaidAtomic = 0n;
  let burnedAtomic = 0n;
  let eventCount = 0;

  const seen = new Set<string>();
  for (const ev of events) {
    if (!ev.confirmed || ev.isChangeOnly) continue;
    const dedupKey = `${ev.txid}:${ev.height}:${ev.kind}`;
    if (seen.has(dedupKey)) continue;
    seen.add(dedupKey);
    eventCount += 1;

    if (ev.isInternalTransfer || ev.kind === "internal") {
      // Internal moves between owned addresses preserve principal; only fees/burns reduce balance.
      feesPaidAtomic += ev.feeAtomic;
      burnedAtomic += ev.burnAtomic;
      totalOutAtomic += ev.feeAtomic + ev.burnAtomic;
      continue;
    }

    totalInAtomic += ev.receivedAtomic + ev.miningRewardAtomic;
    miningRewardsAtomic += ev.miningRewardAtomic;
    feesPaidAtomic += ev.feeAtomic;
    burnedAtomic += ev.burnAtomic;
    totalOutAtomic += ev.sentAtomic + ev.feeAtomic + ev.burnAtomic;
  }

  const netChangeAtomic = totalInAtomic - totalOutAtomic;
  return {
    totalInAtomic,
    totalOutAtomic,
    miningRewardsAtomic,
    feesPaidAtomic,
    burnedAtomic,
    netChangeAtomic,
    availableAtomic: netChangeAtomic,
    eventCount,
  };
}
