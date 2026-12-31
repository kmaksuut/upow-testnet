//! Opaque server-side draft store for Desktop wallet transfers (K01, O05, O14, O15).
//!
//! Security guarantees:
//! - Plans are stored strictly in Rust memory keyed by opaque `draft_id` handles.
//! - The WebView NEVER supplies raw `plan_json` back as signing authority.
//! - ALL atomic amounts are serialized as decimal strings (never JS IEEE-754 floats).
//! - Drafts are strictly bound to `account_id` and `intent` and invalidated on edit/switch/lock/cancel.

use std::collections::{HashMap, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use upow_wallet::{PlanIntent, SimulationReport, UnsignedTransferPlan};

pub const MAX_DRAFTS: usize = 64;

#[derive(Clone, Debug)]
pub struct StoredDraft {
    pub draft_id: String,
    pub account_id: String,
    pub plan: UnsignedTransferPlan,
    pub tip_id_hex: String,
    pub tip_height: u64,
    pub state_version: u64,
    pub created_at_unix: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SimulationReportDto {
    pub eligible: bool,
    pub intent: PlanIntent,
    pub spend_height: String,
    pub estimated_frame_bytes: usize,
    pub min_fee_atomic: String,
    pub fee_atomic: String,
    pub burn_atomic: String,
    pub total_recipients_atomic: String,
    pub change_atomic: String,
    pub total_debit_atomic: String,
    pub gross_outputs_atomic: String,
    pub external_payments_atomic: String,
    pub self_return_atomic: String,
    pub immediate_available_after_atomic: String,
    pub balance_before_atomic: String,
    pub balance_after_atomic: String,
    pub network: String,
    pub chain_id_hex: String,
    pub tip_id_hex: Option<String>,
    pub tip_height: Option<String>,
    pub state_version: Option<String>,
    pub live_evidence: bool,
    pub outputs_count: usize,
    pub inputs_count: usize,
    pub warnings: Vec<String>,
    pub blockers: Vec<String>,
}

impl From<SimulationReport> for SimulationReportDto {
    fn from(r: SimulationReport) -> Self {
        Self {
            eligible: r.eligible,
            intent: r.intent,
            spend_height: r.spend_height.to_string(),
            estimated_frame_bytes: r.estimated_frame_bytes,
            min_fee_atomic: r.min_fee_atomic.to_string(),
            fee_atomic: r.fee_atomic.to_string(),
            burn_atomic: r.burn_atomic.to_string(),
            total_recipients_atomic: r.total_recipients_atomic.to_string(),
            change_atomic: r.change_atomic.to_string(),
            total_debit_atomic: r.total_debit_atomic.to_string(),
            gross_outputs_atomic: r.gross_outputs_atomic.to_string(),
            external_payments_atomic: r.external_payments_atomic.to_string(),
            self_return_atomic: r.self_return_atomic.to_string(),
            immediate_available_after_atomic: r.immediate_available_after_atomic.to_string(),
            balance_before_atomic: r.balance_before_atomic.to_string(),
            balance_after_atomic: r.balance_after_atomic.to_string(),
            network: r.network,
            chain_id_hex: r.chain_id_hex,
            tip_id_hex: r.tip_id_hex,
            tip_height: r.tip_height.map(|h| h.to_string()),
            state_version: r.state_version.map(|v| v.to_string()),
            live_evidence: r.live_evidence,
            outputs_count: r.outputs_count,
            inputs_count: r.inputs_count,
            warnings: r.warnings,
            blockers: r.blockers,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftSummaryDto {
    pub draft_id: String,
    pub account_id: String,
    pub intent: PlanIntent,
    pub recipient_summary: String,
    pub send_amount_atomic: String,
    pub fee_atomic: String,
    pub burn_atomic: String,
    pub change_amount_atomic: String,
    pub input_count: usize,
    pub output_count: usize,
    pub estimated_frame_bytes: usize,
    pub fee_source: String,
    pub tip_id_hex: String,
    pub tip_height: String,
    pub state_version: String,
    pub simulation: SimulationReportDto,
}

#[derive(Clone, Debug)]
pub struct StoredRbfDraft {
    pub rbf_draft_id: String,
    pub account_id: String,
    pub original_txid: String,
    pub new_plan: UnsignedTransferPlan,
    pub old_fee_atomic: u64,
    pub new_fee_atomic: u64,
    pub old_bytes: usize,
    pub new_bytes: usize,
    pub old_change_atomic: u64,
    pub new_change_atomic: u64,
    pub bump_pct: u64,
    pub created_at_unix: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RbfPreviewDto {
    pub rbf_draft_id: String,
    pub account_id: String,
    pub original_txid: String,
    pub old_fee_atomic: String,
    pub new_fee_atomic: String,
    pub fee_delta_atomic: String,
    pub old_change_atomic: String,
    pub new_change_atomic: String,
    pub old_bytes: usize,
    pub new_bytes: usize,
    pub input_count: usize,
    pub bump_pct: u64,
    pub added_spare_utxo: bool,
}

#[derive(Default)]
pub struct DraftStore {
    order: VecDeque<String>,
    drafts: HashMap<String, StoredDraft>,
    rbf_order: VecDeque<String>,
    rbf_drafts: HashMap<String, StoredRbfDraft>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl DraftStore {
    pub fn insert_draft(
        &mut self,
        account_id: String,
        plan: UnsignedTransferPlan,
        tip_id_hex: String,
        tip_height: u64,
        state_version: u64,
    ) -> StoredDraft {
        let draft_id = format!("draft_{}", upow_ipc::generate_ipc_token());
        let stored = StoredDraft {
            draft_id: draft_id.clone(),
            account_id,
            plan,
            tip_id_hex,
            tip_height,
            state_version,
            created_at_unix: now_unix(),
        };
        while self.order.len() >= MAX_DRAFTS {
            if let Some(evicted) = self.order.pop_front() {
                self.drafts.remove(&evicted);
            }
        }
        self.order.push_back(draft_id.clone());
        self.drafts.insert(draft_id, stored.clone());
        stored
    }

    pub fn get_draft(&self, draft_id: &str, account_id: &str) -> Result<StoredDraft, String> {
        let stored = self
            .drafts
            .get(draft_id.trim())
            .ok_or_else(|| "draft expired or invalidated; prepare a new transfer plan".to_string())?;
        if stored.account_id != account_id {
            return Err("draft belongs to a different wallet account".into());
        }
        Ok(stored.clone())
    }

    pub fn remove_draft(&mut self, draft_id: &str) {
        let clean = draft_id.trim();
        self.drafts.remove(clean);
        self.order.retain(|id| id != clean);
    }

    pub fn clear_all(&mut self) {
        self.drafts.clear();
        self.order.clear();
        self.rbf_drafts.clear();
        self.rbf_order.clear();
    }

    pub fn insert_rbf_draft(&mut self, mut draft: StoredRbfDraft) -> StoredRbfDraft {
        draft.rbf_draft_id = format!("rbf_{}", upow_ipc::generate_ipc_token());
        draft.created_at_unix = now_unix();
        while self.rbf_order.len() >= MAX_DRAFTS {
            if let Some(evicted) = self.rbf_order.pop_front() {
                self.rbf_drafts.remove(&evicted);
            }
        }
        self.rbf_order.push_back(draft.rbf_draft_id.clone());
        self.rbf_drafts.insert(draft.rbf_draft_id.clone(), draft.clone());
        draft
    }

    pub fn get_rbf_draft(&self, rbf_draft_id: &str, account_id: &str) -> Result<StoredRbfDraft, String> {
        let d = self
            .rbf_drafts
            .get(rbf_draft_id.trim())
            .ok_or_else(|| "RBF preview expired or invalidated; prepare again".to_string())?;
        if d.account_id != account_id {
            return Err("RBF preview belongs to a different wallet account".into());
        }
        Ok(d.clone())
    }

    pub fn remove_rbf_draft(&mut self, rbf_draft_id: &str) {
        let clean = rbf_draft_id.trim();
        self.rbf_drafts.remove(clean);
        self.rbf_order.retain(|id| id != clean);
    }
}

/// Validates MultiSend rows strictly: rejects partial rows (addr without amount or amount without addr)
/// with 1-based row-specific messages, and rejects empty batches (O05).
pub fn validate_multisend_rows(rows: &[(String, String)]) -> Result<Vec<(String, String)>, String> {
    if rows.is_empty() {
        return Err("Add at least one recipient row with both an address and an amount.".into());
    }
    let mut out = Vec::new();
    for (idx, (addr_raw, amt_raw)) in rows.iter().enumerate() {
        let row_num = idx + 1;
        let addr = addr_raw.trim();
        let amt = amt_raw.trim();
        if addr.is_empty() && amt.is_empty() {
            continue;
        }
        if addr.is_empty() {
            return Err(format!("Row {row_num} is missing a recipient address."));
        }
        if amt.is_empty() {
            return Err(format!("Row {row_num} is missing an amount."));
        }
        out.push((addr.to_string(), amt.to_string()));
    }
    if out.is_empty() {
        return Err("Add at least one recipient row with both an address and an amount.".into());
    }
    Ok(out)
}

pub fn build_draft_summary(stored: &StoredDraft, sim: SimulationReport) -> DraftSummaryDto {
    let recs = stored.plan.effective_recipients().unwrap_or_default();
    let recipient_summary = match stored.plan.intent {
        PlanIntent::Burn => "Protocol Burn (permanent)".to_string(),
        PlanIntent::Send => recs
            .first()
            .map(|r| r.address.clone())
            .unwrap_or_else(|| stored.plan.recipient_address.clone()),
        PlanIntent::MultiSend => format!("{} recipients", recs.len()),
    };
    let send_total: u128 = recs.iter().fold(0u128, |acc, r| acc.saturating_add(u128::from(r.amount)));
    let output_count = recs.len() + usize::from(stored.plan.change_amount > 0);
    DraftSummaryDto {
        draft_id: stored.draft_id.clone(),
        account_id: stored.account_id.clone(),
        intent: stored.plan.intent,
        recipient_summary,
        send_amount_atomic: send_total.min(u128::from(u64::MAX)).to_string(),
        fee_atomic: stored.plan.fee.to_string(),
        burn_atomic: stored.plan.burn.to_string(),
        change_amount_atomic: stored.plan.change_amount.to_string(),
        input_count: stored.plan.inputs.len(),
        output_count,
        estimated_frame_bytes: sim.estimated_frame_bytes,
        fee_source: stored.plan.fee_source.clone(),
        tip_id_hex: stored.tip_id_hex.clone(),
        tip_height: stored.tip_height.to_string(),
        state_version: stored.state_version.to_string(),
        simulation: SimulationReportDto::from(sim),
    }
}

/// Real session lock state (O06), separate from WebView privacy mask.
#[derive(Default)]
pub struct SessionLockState {
    pub locked: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn k01_o05_multisend_partial_row_rejection_and_decimal_strings() {
        let rows = vec![
            ("ut21abc".to_string(), "1.5".to_string()),
            ("ut21def".to_string(), "".to_string()),
        ];
        assert_eq!(
            validate_multisend_rows(&rows).unwrap_err(),
            "Row 2 is missing an amount."
        );

        let rows2 = vec![
            ("".to_string(), "2.0".to_string()),
            ("ut21def".to_string(), "1.0".to_string()),
        ];
        assert_eq!(
            validate_multisend_rows(&rows2).unwrap_err(),
            "Row 1 is missing a recipient address."
        );

        let valid = vec![
            ("ut21abc".to_string(), "1.0".to_string()),
            ("".to_string(), "".to_string()),
        ];
        assert_eq!(validate_multisend_rows(&valid).unwrap().len(), 1);
    }

    #[test]
    fn k01_draft_store_binds_account_and_invalidates() {
        let mut store = DraftStore::default();
        let plan = UnsignedTransferPlan {
            schema_version: 2,
            intent: PlanIntent::Send,
            network: "ut2".into(),
            chain_id_hex: "00".repeat(32),
            spend_height: 10,
            inputs: vec![],
            outputs: vec![],
            recipient_address: "ut21abc".into(),
            recipient_owner_hex: "11".repeat(48),
            send_amount: (1u64 << 54) + 123, // > JS MAX_SAFE_INTEGER!
            fee: 2,
            burn: 0,
            change_amount: 0,
            change_owner_hex: "22".repeat(48),
            estimated_frame_bytes: 3911,
            fee_source: "node_mempool_policy".into(),
        };
        let s = store.insert_draft("acct-1".into(), plan, "aa".repeat(48), 9, 55);
        assert!(store.get_draft(&s.draft_id, "acct-1").is_ok());
        assert!(store.get_draft(&s.draft_id, "acct-2").is_err());

        // Verify decimal string preserves full u64 precision > 2^53 - 1
        let sim = SimulationReport {
            eligible: true,
            intent: PlanIntent::Send,
            spend_height: 10,
            estimated_frame_bytes: 3911,
            min_fee_atomic: 2,
            fee_atomic: 2,
            burn_atomic: 0,
            total_recipients_atomic: (1u64 << 54) + 123,
            change_atomic: 0,
            total_debit_atomic: (1u64 << 54) + 125,
            gross_outputs_atomic: (1u64 << 54) + 123,
            external_payments_atomic: (1u64 << 54) + 123,
            self_return_atomic: 0,
            immediate_available_after_atomic: 0,
            balance_before_atomic: (1u64 << 54) + 125,
            balance_after_atomic: 0,
            network: "ut2".into(),
            chain_id_hex: "00".repeat(32),
            tip_id_hex: Some("aa".repeat(48)),
            tip_height: Some(9),
            state_version: Some(55),
            live_evidence: true,
            outputs_count: 1,
            inputs_count: 1,
            warnings: vec![],
            blockers: vec![],
        };
        let dto = build_draft_summary(&s, sim);
        assert_eq!(dto.simulation.total_recipients_atomic, ((1u64 << 54) + 123).to_string());

        store.remove_draft(&s.draft_id);
        assert!(store.get_draft(&s.draft_id, "acct-1").is_err());
    }
}
