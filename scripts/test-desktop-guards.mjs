// Tests Desktop account-switch stale-response guard & payout address preservation invariants.
import assert from "node:assert/strict";

function createWalletState() {
  return {
    activeAccountId: "acct-1",
    accountQueryEpoch: 0,
    connectionEpoch: 0,
    activityRequest: 0,
    payoutAddr: "",
    balance: null,
    activity: null,
  };
}

function selectAccount(state, nextId, nextAddr) {
  if (nextId !== state.activeAccountId) {
    state.accountQueryEpoch += 1;
    state.activityRequest += 1;
    state.balance = null;
    state.activity = null;
  }
  state.activeAccountId = nextId;
  // Requirement A.1: suggest selected account ONLY when payoutAddr is blank.
  if (!state.payoutAddr.trim()) {
    state.payoutAddr = nextAddr;
  }
}

async function run() {
  const s = createWalletState();
  // Initial suggestion fills empty payoutAddr
  selectAccount(s, "acct-1", "udv1first");
  assert.equal(s.payoutAddr, "udv1first");

  // User manually customizes miner payout address
  s.payoutAddr = "udv1manualpayout";

  // Start async balance & activity requests for acct-1
  const balEpoch1 = s.accountQueryEpoch;
  const actReq1 = ++s.activityRequest;
  const conn1 = s.connectionEpoch;

  // User switches to acct-2 BEFORE acct-1 responses arrive
  selectAccount(s, "acct-2", "udv1second");
  assert.equal(s.activeAccountId, "acct-2");
  // Manual payout address MUST remain untouched!
  assert.equal(s.payoutAddr, "udv1manualpayout");

  // Late acct-1 balance response MUST be dropped
  const applyBal = (epoch, conn, val) => {
    if (epoch !== s.accountQueryEpoch || conn !== s.connectionEpoch) return false;
    s.balance = val;
    return true;
  };
  assert.equal(applyBal(balEpoch1, conn1, "999.00000000"), false);
  assert.equal(s.balance, null);

  // Late acct-1 activity response MUST be dropped
  const applyAct = (req, conn, val) => {
    if (req !== s.activityRequest || conn !== s.connectionEpoch) return false;
    s.activity = val;
    return true;
  };
  assert.equal(applyAct(actReq1, conn1, ["old-acct-tx"]), false);
  assert.equal(s.activity, null);

  // Fresh acct-2 response IS applied
  const balEpoch2 = s.accountQueryEpoch;
  assert.equal(applyBal(balEpoch2, s.connectionEpoch, "5.00000000"), true);
  assert.equal(s.balance, "5.00000000");

  console.log("DESKTOP_GUARDS_PASS stale_response_dropped=true manual_payout_preserved=true");
}

run();
