//! Strict `AdmitReceipt` verification & HTTP submit outcome classification (K03, O16).
//!
//! Shared across Desktop, CLI (`wallet submit`), and Android JNI.
//! Rules:
//! - A generic HTTP 200 status alone NEVER proves transaction acceptance.
//! - HTTP 200 must parse as `AdmitReceipt` (or explicit gateway wrapper) matching BOTH
//!   exact `txid` and `witness_id` derived from canonical signed bytes, with `raw_bytes > 0`.
//! - HTTP 429 is `RateLimited` (honoring `Retry-After`) — NEVER `Rejected` or `Dropped`.
//! - HTTP 502/503/504, empty/malformed/mismatched 200, timeout, or EOF are `Uncertain`.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedAdmitReceipt {
    pub txid: String,
    pub witness_id: String,
    pub raw_bytes: usize,
    pub fee: u64,
    pub burn: u64,
    pub tip_id: String,
    pub tip_height: u64,
    #[serde(default)]
    pub evicted_txids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SubmitOutcome {
    Accepted(VerifiedAdmitReceipt),
    AlreadyKnown {
        txid: String,
        witness_id: String,
        message: String,
    },
    RateLimited {
        retry_after_secs: Option<u64>,
        message: String,
    },
    ExplicitRejected {
        http_status: u16,
        code: String,
        message: String,
    },
    Uncertain {
        reason: String,
        txid: String,
        witness_id: String,
        http_status: Option<u16>,
    },
}

impl SubmitOutcome {
    /// Whether the wallet MUST keep input reservations locked pending reconciliation.
    pub fn keeps_reservation(&self) -> bool {
        matches!(
            self,
            Self::Accepted(_) | Self::AlreadyKnown { .. } | Self::RateLimited { .. } | Self::Uncertain { .. }
        )
    }

    pub fn cli_exit_code(&self) -> i32 {
        match self {
            Self::Accepted(_) | Self::AlreadyKnown { .. } => 0,
            Self::ExplicitRejected { .. } => 2,
            Self::RateLimited { .. } => 3,
            Self::Uncertain { .. } => 4,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawAdmitReceipt {
    txid: String,
    witness_id: String,
    raw_bytes: usize,
    fee: u64,
    burn: u64,
    tip_id: String,
    tip_height: u64,
    #[serde(default)]
    evicted_txids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct GatewaySubmitWrapper {
    #[serde(default)]
    receipt: Option<RawAdmitReceipt>,
    #[serde(default)]
    result: Option<RawAdmitReceipt>,
    #[serde(default)]
    txid: Option<String>,
    #[serde(default)]
    witness_id: Option<String>,
    #[serde(default)]
    raw_bytes: Option<usize>,
    #[serde(default)]
    fee: Option<u64>,
    #[serde(default)]
    burn: Option<u64>,
    #[serde(default)]
    tip_id: Option<String>,
    #[serde(default)]
    tip_height: Option<u64>,
    #[serde(default)]
    evicted_txids: Vec<String>,
}

fn verify_raw_receipt(
    raw: RawAdmitReceipt,
    expected_txid: &str,
    expected_witness_id: &str,
    http_status: u16,
) -> SubmitOutcome {
    let exp_tid = expected_txid.to_ascii_lowercase();
    let exp_wid = expected_witness_id.to_ascii_lowercase();
    if raw.txid.to_ascii_lowercase() != exp_tid {
        return SubmitOutcome::Uncertain {
            reason: format!(
                "receipt txid mismatch: server returned '{}', expected '{}'",
                raw.txid, expected_txid
            ),
            txid: expected_txid.to_string(),
            witness_id: expected_witness_id.to_string(),
            http_status: Some(http_status),
        };
    }
    if raw.witness_id.to_ascii_lowercase() != exp_wid {
        return SubmitOutcome::Uncertain {
            reason: format!(
                "receipt witness_id mismatch: server returned '{}', expected '{}'",
                raw.witness_id, expected_witness_id
            ),
            txid: expected_txid.to_string(),
            witness_id: expected_witness_id.to_string(),
            http_status: Some(http_status),
        };
    }
    if raw.raw_bytes == 0 {
        return SubmitOutcome::Uncertain {
            reason: "receipt raw_bytes is zero".to_string(),
            txid: expected_txid.to_string(),
            witness_id: expected_witness_id.to_string(),
            http_status: Some(http_status),
        };
    }
    SubmitOutcome::Accepted(VerifiedAdmitReceipt {
        txid: raw.txid,
        witness_id: raw.witness_id,
        raw_bytes: raw.raw_bytes,
        fee: raw.fee,
        burn: raw.burn,
        tip_id: raw.tip_id,
        tip_height: raw.tip_height,
        evicted_txids: raw.evicted_txids,
    })
}

/// Parses an HTTP `POST /v1/tx/submit` or gateway `/api/tx/submit-signed` response strictly.
pub fn classify_submit_response(
    http_status: u16,
    retry_after_header: Option<&str>,
    body: &str,
    expected_txid: &str,
    expected_witness_id: &str,
    is_gateway_wrapper: bool,
) -> SubmitOutcome {
    let trimmed = body.trim();
    match http_status {
        200 => {
            if trimmed.is_empty() {
                return SubmitOutcome::Uncertain {
                    reason: "HTTP 200 with empty body (missing AdmitReceipt)".into(),
                    txid: expected_txid.to_string(),
                    witness_id: expected_witness_id.to_string(),
                    http_status: Some(200),
                };
            }
            if is_gateway_wrapper {
                if let Ok(w) = serde_json::from_str::<GatewaySubmitWrapper>(trimmed) {
                    if let Some(r) = w.receipt.or(w.result) {
                        return verify_raw_receipt(r, expected_txid, expected_witness_id, 200);
                    }
                    if let (Some(txid), Some(witness_id), Some(raw_bytes)) =
                        (w.txid, w.witness_id, w.raw_bytes)
                    {
                        return verify_raw_receipt(
                            RawAdmitReceipt {
                                txid,
                                witness_id,
                                raw_bytes,
                                fee: w.fee.unwrap_or(0),
                                burn: w.burn.unwrap_or(0),
                                tip_id: w.tip_id.unwrap_or_default(),
                                tip_height: w.tip_height.unwrap_or(0),
                                evicted_txids: w.evicted_txids,
                            },
                            expected_txid,
                            expected_witness_id,
                            200,
                        );
                    }
                }
                return SubmitOutcome::Uncertain {
                    reason: "HTTP 200 gateway reply missing verifiable AdmitReceipt fields".into(),
                    txid: expected_txid.to_string(),
                    witness_id: expected_witness_id.to_string(),
                    http_status: Some(200),
                };
            }
            match serde_json::from_str::<RawAdmitReceipt>(trimmed) {
                Ok(raw) => verify_raw_receipt(raw, expected_txid, expected_witness_id, 200),
                Err(e) => SubmitOutcome::Uncertain {
                    reason: format!("HTTP 200 body failed strict AdmitReceipt parse: {e}"),
                    txid: expected_txid.to_string(),
                    witness_id: expected_witness_id.to_string(),
                    http_status: Some(200),
                },
            }
        }
        429 => {
            let retry_after_secs = retry_after_header.and_then(|v| v.trim().parse::<u64>().ok());
            SubmitOutcome::RateLimited {
                retry_after_secs,
                message: if trimmed.is_empty() {
                    "rate limited (HTTP 429)".into()
                } else {
                    trimmed.chars().take(240).collect()
                },
            }
        }
        502 | 503 | 504 => SubmitOutcome::Uncertain {
            reason: format!("upstream/timeout HTTP {http_status}; outcome pending reconciliation"),
            txid: expected_txid.to_string(),
            witness_id: expected_witness_id.to_string(),
            http_status: Some(http_status),
        },
        400 | 409 | 422 => {
            let lower = trimmed.to_ascii_lowercase();
            if lower.contains("already_known")
                || lower.contains("already known")
                || lower.contains("already_in_mempool")
                || lower.contains("duplicate")
            {
                return SubmitOutcome::AlreadyKnown {
                    txid: expected_txid.to_string(),
                    witness_id: expected_witness_id.to_string(),
                    message: trimmed.chars().take(240).collect(),
                };
            }
            let (code, message) = parse_error_fields(trimmed, http_status);
            SubmitOutcome::ExplicitRejected {
                http_status,
                code,
                message,
            }
        }
        code if code >= 500 => SubmitOutcome::Uncertain {
            reason: format!("server error HTTP {code}; outcome pending reconciliation"),
            txid: expected_txid.to_string(),
            witness_id: expected_witness_id.to_string(),
            http_status: Some(code),
        },
        code => {
            let (err_code, message) = parse_error_fields(trimmed, code);
            SubmitOutcome::ExplicitRejected {
                http_status: code,
                code: err_code,
                message,
            }
        }
    }
}

fn parse_error_fields(body: &str, status: u16) -> (String, String) {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        let code = v
            .get("error")
            .or_else(|| v.get("code"))
            .and_then(|x| x.as_str())
            .unwrap_or("rejected")
            .to_string();
        let msg = v
            .get("message")
            .and_then(|x| x.as_str())
            .unwrap_or(body)
            .chars()
            .take(300)
            .collect();
        return (code, msg);
    }
    (format!("http_{status}"), body.chars().take(300).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TID: &str = "111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111";
    const WID: &str = "222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222";

    #[test]
    fn k03_o16_receipt_parser_strict_matrix() {
        let ok_json = format!(
            r#"{{"txid":"{TID}","witness_id":"{WID}","raw_bytes":4129,"fee":2,"burn":0,"tip_id":"aa","tip_height":42,"evicted_txids":[]}}"#
        );
        assert!(matches!(
            classify_submit_response(200, None, &ok_json, TID, WID, false),
            SubmitOutcome::Accepted(r) if r.raw_bytes == 4129 && r.fee == 2 && r.tip_height == 42
        ));
        // Empty 200 -> Uncertain (NOT Accepted!)
        assert!(matches!(
            classify_submit_response(200, None, "", TID, WID, false),
            SubmitOutcome::Uncertain { .. }
        ));
        // Malformed 200 -> Uncertain
        assert!(matches!(
            classify_submit_response(200, None, r#"{"ok":true}"#, TID, WID, false),
            SubmitOutcome::Uncertain { .. }
        ));
        // Mismatched txid -> Uncertain
        let bad_tid = ok_json.replace(TID, "333333333333333333333333333333333333333333333333333333333333333333333333333333333333333333333333");
        assert!(matches!(
            classify_submit_response(200, None, &bad_tid, TID, WID, false),
            SubmitOutcome::Uncertain { .. }
        ));
        // Mismatched witness_id -> Uncertain
        let bad_wid = ok_json.replace(WID, "444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444");
        assert!(matches!(
            classify_submit_response(200, None, &bad_wid, TID, WID, false),
            SubmitOutcome::Uncertain { .. }
        ));
        // HTTP 429 -> RateLimited honoring Retry-After and keeping reservation
        let r429 = classify_submit_response(429, Some("7"), r#"{"error":"rate_limited"}"#, TID, WID, false);
        assert!(matches!(r429, SubmitOutcome::RateLimited { retry_after_secs: Some(7), .. }));
        assert!(r429.keeps_reservation());
        assert_eq!(r429.cli_exit_code(), 3);
        // HTTP 504 -> Uncertain (NOT ExplicitRejected!)
        let r504 = classify_submit_response(504, None, r#"{"error":"timeout"}"#, TID, WID, false);
        assert!(matches!(r504, SubmitOutcome::Uncertain { http_status: Some(504), .. }));
        assert!(r504.keeps_reservation());
        assert_eq!(r504.cli_exit_code(), 4);
        // Gateway wrapper accepted
        let gw_ok = format!(r#"{{"ok":true,"receipt":{ok_json}}}"#);
        assert!(matches!(
            classify_submit_response(200, None, &gw_ok, TID, WID, true),
            SubmitOutcome::Accepted(_)
        ));
    }
}
