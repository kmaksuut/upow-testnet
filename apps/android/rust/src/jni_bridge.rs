//! Minimal zero-dependency C-ABI JNI bridge for `local.upow.testnet1.UpowNative` (U-PoW 1.0.2).

use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr;

pub type JniEnvPtr = *mut *const *const c_void;
pub type JObject = *mut c_void;
pub type JString = *mut c_void;
pub type JInt = i32;
pub type JLong = i64;

type NewStringUtfFn = unsafe extern "C" fn(JniEnvPtr, *const c_char) -> JString;
type GetStringUtfCharsFn = unsafe extern "C" fn(JniEnvPtr, JString, *mut u8) -> *const c_char;
type ReleaseStringUtfCharsFn = unsafe extern "C" fn(JniEnvPtr, JString, *const c_char);

unsafe fn jstring_to_rust(env: JniEnvPtr, js: JString) -> String {
    if env.is_null() || js.is_null() {
        return String::new();
    }
    let vtbl = *env;
    let get_fn: GetStringUtfCharsFn = std::mem::transmute(*vtbl.add(169));
    let rel_fn: ReleaseStringUtfCharsFn = std::mem::transmute(*vtbl.add(170));
    let cptr = get_fn(env, js, ptr::null_mut());
    if cptr.is_null() {
        return String::new();
    }
    let out = CStr::from_ptr(cptr).to_string_lossy().into_owned();
    rel_fn(env, js, cptr);
    out
}

unsafe fn rust_to_jstring(env: JniEnvPtr, s: &str) -> JString {
    if env.is_null() {
        return ptr::null_mut();
    }
    let vtbl = *env;
    let new_fn: NewStringUtfFn = std::mem::transmute(*vtbl.add(167));
    let clean = s.replace('\0', "");
    match CString::new(clean) {
        Ok(c) => new_fn(env, c.as_ptr()),
        Err(_) => ptr::null_mut(),
    }
}

fn json_err(msg: &str) -> String {
    serde_json::json!({ "ok": false, "error": msg }).to_string()
}

fn run_jni_safe<F: FnOnce() -> String>(f: F) -> String {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(out) => out,
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                *s
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.as_str()
            } else {
                "unknown panic"
            };
            json_err(&format!("native panic: {msg}"))
        }
    }
}

/// # Safety
/// Called by JNI with valid environment pointer.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeGetNetworkManifest(
    env: JniEnvPtr,
    _cls: JObject,
) -> JString {
    let out = run_jni_safe(crate::network_manifest_json);
    rust_to_jstring(env, &out)
}

/// # Safety
/// Must be called from the JVM via JNI with valid references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeValidatePilotProfile(
    env: JniEnvPtr,
    _cls: JObject,
    raw_json: JString,
) -> JString {
    let raw = jstring_to_rust(env, raw_json);
    let out = run_jni_safe(|| match crate::validate_pilot_profile_json(&raw) {
        Ok((prof, sha)) => serde_json::json!({
            "ok": true,
            "profile": prof,
            "profile_sha3_384": sha,
        })
        .to_string(),
        Err(e) => json_err(&e),
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Must be called from the JVM via JNI with valid references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeListWalletAccounts(
    env: JniEnvPtr,
    _cls: JObject,
    wallets_dir: JString,
) -> JString {
    let dir = jstring_to_rust(env, wallets_dir);
    let out = run_jni_safe(|| crate::list_wallet_accounts(&dir).unwrap_or_else(|e| json_err(&e)));
    rust_to_jstring(env, &out)
}

/// # Safety
/// Must be called from the JVM via JNI with valid references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeCreateWalletAccount(
    env: JniEnvPtr,
    _cls: JObject,
    wallets_dir: JString,
    label: JString,
    passphrase: JString,
) -> JString {
    let dir = jstring_to_rust(env, wallets_dir);
    let lbl = jstring_to_rust(env, label);
    let pass = jstring_to_rust(env, passphrase);
    let out = run_jni_safe(|| {
        crate::create_wallet_account(&dir, &lbl, &pass).unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Must be called from the JVM via JNI with valid references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeSetActiveWalletAccount(
    env: JniEnvPtr,
    _cls: JObject,
    wallets_dir: JString,
    account_id: JString,
) -> JString {
    let dir = jstring_to_rust(env, wallets_dir);
    let aid = jstring_to_rust(env, account_id);
    let out = run_jni_safe(|| {
        crate::set_active_wallet_account(&dir, &aid).unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeExportWalletRecovery(
    env: JniEnvPtr,
    _cls: JObject,
    dir: JString,
    id: JString,
    current_pass: JString,
    backup_pass: JString,
) -> JString {
    let dir = jstring_to_rust(env, dir);
    let id = jstring_to_rust(env, id);
    let cp = jstring_to_rust(env, current_pass);
    let bp = jstring_to_rust(env, backup_pass);
    let out = run_jni_safe(|| {
        crate::export_wallet_recovery(&dir, &id, &cp, &bp).unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeImportWalletRecovery(
    env: JniEnvPtr,
    _cls: JObject,
    dir: JString,
    code: JString,
    rec_pass: JString,
    label: JString,
    local_pass: JString,
) -> JString {
    let dir = jstring_to_rust(env, dir);
    let code = jstring_to_rust(env, code);
    let rp = jstring_to_rust(env, rec_pass);
    let lbl = jstring_to_rust(env, label);
    let lp = jstring_to_rust(env, local_pass);
    let out = run_jni_safe(|| {
        crate::import_wallet_recovery(&dir, &code, &rp, &lbl, &lp).unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativePrepareRemoteTransfer(
    env: JniEnvPtr,
    _cls: JObject,
    dir: JString,
    id: JString,
    remote_utxos: JString,
    recipient: JString,
    amount: JString,
) -> JString {
    let dir = jstring_to_rust(env, dir);
    let id = jstring_to_rust(env, id);
    let ru = jstring_to_rust(env, remote_utxos);
    let rec = jstring_to_rust(env, recipient);
    let amt = jstring_to_rust(env, amount);
    let out = run_jni_safe(|| {
        crate::wallet_chain::prepare_remote(&dir, &id, &ru, &rec, &amt)
            .unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativePrepareRemoteTransferWithReserved(
    env: JniEnvPtr,
    _cls: JObject,
    dir: JString,
    id: JString,
    remote_utxos: JString,
    recipient: JString,
    amount: JString,
    reserved_json: JString,
) -> JString {
    let dir = jstring_to_rust(env, dir);
    let id = jstring_to_rust(env, id);
    let ru = jstring_to_rust(env, remote_utxos);
    let rec = jstring_to_rust(env, recipient);
    let amt = jstring_to_rust(env, amount);
    let rj = jstring_to_rust(env, reserved_json);
    let out = run_jni_safe(|| {
        crate::wallet_chain::prepare_remote_with_reserved(&dir, &id, &ru, &rec, &amt, &rj)
            .unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeSignPreparedTransfer(
    env: JniEnvPtr,
    _cls: JObject,
    dir: JString,
    id: JString,
    preview: JString,
    pass: JString,
) -> JString {
    let dir = jstring_to_rust(env, dir);
    let id = jstring_to_rust(env, id);
    let prev = jstring_to_rust(env, preview);
    let p = jstring_to_rust(env, pass);
    let out = run_jni_safe(|| {
        crate::wallet_chain::sign_prepared(&dir, &id, &prev, &p).unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeCurrentRemoteSessionGen(
    _env: JniEnvPtr,
    _cls: JObject,
) -> JLong {
    crate::remote_miner::current_remote_session_gen() as JLong
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeEvalRemoteWorkSlice(
    env: JniEnvPtr,
    _cls: JObject,
    job_json: JString,
    max_nonces: JInt,
    cpu_duty_pct: JInt,
) -> JString {
    let jj = jstring_to_rust(env, job_json);
    let mn = max_nonces.clamp(1, 32) as u64;
    let duty = cpu_duty_pct.clamp(10, 100) as u8;
    let out = run_jni_safe(|| {
        crate::remote_miner::eval_remote_job_slice(&jj, mn, duty).unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeEvalRemoteWorkSliceWithGen(
    env: JniEnvPtr,
    _cls: JObject,
    job_json: JString,
    max_nonces: JInt,
    cpu_duty_pct: JInt,
    session_gen: JLong,
) -> JString {
    let jj = jstring_to_rust(env, job_json);
    let mn = max_nonces.clamp(1, 32) as u64;
    let duty = cpu_duty_pct.clamp(10, 100) as u8;
    let out = run_jni_safe(|| {
        crate::remote_miner::eval_remote_job_slice_with_gen(&jj, mn, duty, session_gen as u64)
            .unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeEvalRemoteWorkSliceWithGenSlot(
    env: JniEnvPtr,
    _cls: JObject,
    job_json: JString,
    max_nonces: JInt,
    cpu_duty_pct: JInt,
    session_gen: JLong,
    worker_slot: JInt,
) -> JString {
    let jj = jstring_to_rust(env, job_json);
    let mn = max_nonces.clamp(1, 32) as u64;
    let duty = cpu_duty_pct.clamp(10, 100) as u8;
    let slot = worker_slot.max(0) as usize;
    let out = run_jni_safe(|| {
        crate::remote_miner::eval_remote_job_slice_with_gen_slot(
            &jj,
            mn,
            duty,
            session_gen as u64,
            slot,
        )
        .unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeStopRemoteMiner(
    env: JniEnvPtr,
    _cls: JObject,
) -> JString {
    let out = run_jni_safe(crate::remote_miner::stop_remote_miner);
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativePrepareRemotePlanV2(
    env: JniEnvPtr,
    _cls: JObject,
    dir: JString,
    id: JString,
    remote_utxos: JString,
    intent: JString,
    recipients_json: JString,
    burn_amount: JString,
    reserved_json: JString,
) -> JString {
    let dir = jstring_to_rust(env, dir);
    let id = jstring_to_rust(env, id);
    let ru = jstring_to_rust(env, remote_utxos);
    let intent = jstring_to_rust(env, intent);
    let rlist = jstring_to_rust(env, recipients_json);
    let burn = jstring_to_rust(env, burn_amount);
    let rj = jstring_to_rust(env, reserved_json);
    let out = run_jni_safe(|| {
        crate::wallet_chain::prepare_remote_plan_v2(&dir, &id, &ru, &intent, &rlist, &burn, &rj)
            .unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeComputeRemoteMax(
    env: JniEnvPtr,
    _cls: JObject,
    dir: JString,
    id: JString,
    remote_utxos: JString,
    intent: JString,
    recipient_count: JInt,
    reserved_json: JString,
) -> JString {
    let dir = jstring_to_rust(env, dir);
    let id = jstring_to_rust(env, id);
    let ru = jstring_to_rust(env, remote_utxos);
    let intent = jstring_to_rust(env, intent);
    let rc = recipient_count.max(0) as usize;
    let rj = jstring_to_rust(env, reserved_json);
    let out = run_jni_safe(|| {
        crate::wallet_chain::compute_remote_max(&dir, &id, &ru, &intent, rc, &rj)
            .unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeValidateAddress(
    env: JniEnvPtr,
    _cls: JObject,
    address: JString,
) -> JString {
    let addr = jstring_to_rust(env, address);
    let out = run_jni_safe(|| {
        crate::wallet_chain::validate_address_owner(&addr).unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeCreateWalletAccountWithOp(
    env: JniEnvPtr,
    _cls: JObject,
    wallets_dir: JString,
    label: JString,
    passphrase: JString,
    op_id: JString,
) -> JString {
    let dir = jstring_to_rust(env, wallets_dir);
    let lbl = jstring_to_rust(env, label);
    let pass = jstring_to_rust(env, passphrase);
    let op = jstring_to_rust(env, op_id);
    let out = run_jni_safe(|| {
        crate::create_wallet_account_with_op(&dir, &lbl, &pass, &op)
            .unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeImportWalletRecoveryWithOp(
    env: JniEnvPtr,
    _cls: JObject,
    dir: JString,
    code: JString,
    rec_pass: JString,
    label: JString,
    local_pass: JString,
    op_id: JString,
) -> JString {
    let dir = jstring_to_rust(env, dir);
    let code = jstring_to_rust(env, code);
    let rp = jstring_to_rust(env, rec_pass);
    let lbl = jstring_to_rust(env, label);
    let lp = jstring_to_rust(env, local_pass);
    let op = jstring_to_rust(env, op_id);
    let out = run_jni_safe(|| {
        crate::import_wallet_recovery_with_op(&dir, &code, &rp, &lbl, &lp, &op)
            .unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeVerifyWalletReopen(
    env: JniEnvPtr,
    _cls: JObject,
    wallets_dir: JString,
    account_id: JString,
    passphrase: JString,
) -> JString {
    let dir = jstring_to_rust(env, wallets_dir);
    let aid = jstring_to_rust(env, account_id);
    let pass = jstring_to_rust(env, passphrase);
    let out = run_jni_safe(|| {
        crate::verify_wallet_reopen(&dir, &aid, &pass).unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeFinalizeWalletAccount(
    env: JniEnvPtr,
    _cls: JObject,
    wallets_dir: JString,
    account_id: JString,
    op_id: JString,
) -> JString {
    let dir = jstring_to_rust(env, wallets_dir);
    let aid = jstring_to_rust(env, account_id);
    let op = jstring_to_rust(env, op_id);
    let out = run_jni_safe(|| {
        crate::finalize_wallet_account(&dir, &aid, &op).unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeClassifySubmitReceipt(
    env: JniEnvPtr,
    _cls: JObject,
    http_status: JInt,
    retry_after: JString,
    body: JString,
    expected_txid: JString,
    expected_witness_id: JString,
    is_gateway_wrapper: JInt,
) -> JString {
    let ra = jstring_to_rust(env, retry_after);
    let b = jstring_to_rust(env, body);
    let tid = jstring_to_rust(env, expected_txid);
    let wid = jstring_to_rust(env, expected_witness_id);
    let status = u16::try_from(http_status.clamp(0, 999)).unwrap_or(0);
    let gw = is_gateway_wrapper != 0;
    let out = run_jni_safe(|| {
        crate::wallet_chain::classify_submit_receipt_json(status, &ra, &b, &tid, &wid, gw)
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativeVerifyReleaseManifest(
    env: JniEnvPtr,
    _cls: JObject,
    manifest_raw: JString,
    signature_hex: JString,
    pinned_roots_json: JString,
    policy_floor_json: JString,
    expected_network: JString,
    expected_channel: JString,
    expected_platform: JString,
    expected_source_origin: JString,
    now_unix: JLong,
    current_version: JString,
) -> JString {
    let raw = jstring_to_rust(env, manifest_raw);
    let sig = jstring_to_rust(env, signature_hex);
    let roots = jstring_to_rust(env, pinned_roots_json);
    let floor = jstring_to_rust(env, policy_floor_json);
    let net = jstring_to_rust(env, expected_network);
    let ch = jstring_to_rust(env, expected_channel);
    let plat = jstring_to_rust(env, expected_platform);
    let origin = jstring_to_rust(env, expected_source_origin);
    let cur = jstring_to_rust(env, current_version);
    let now = now_unix.max(0) as u64;
    let out = run_jni_safe(|| {
        crate::wallet_chain::verify_release_manifest_json(
            &raw, &sig, &roots, &floor, &net, &ch, &plat, &origin, now, &cur,
        )
        .unwrap_or_else(|e| json_err(&e))
    });
    rust_to_jstring(env, &out)
}

/// # Safety
/// Called by JNI with valid environment and string references.
#[no_mangle]
pub unsafe extern "C" fn Java_local_upow_testnet1_UpowNative_nativePoolControl(
    env: JniEnvPtr,
    _cls: JObject,
    request: JString,
) -> JString {
    let input = jstring_to_rust(env, request);
    let out = run_jni_safe(|| {
        let Ok(req) = serde_json::from_str::<serde_json::Value>(&input) else {
            return json_err("Invalid pool request");
        };
        let field = |key: &str| req[key].as_str().unwrap_or_default();
        match field("action") {
            "start" => crate::pool_session::start(
                field("server"), field("pin"), field("payout"),
                req["threads"].as_u64().unwrap_or(0).try_into().unwrap_or(0),
                req["duty"].as_u64().unwrap_or(0).try_into().unwrap_or(0),
            ).map(|v| v.to_string()).unwrap_or_else(|e| json_err(&e)),
            "status" => crate::pool_session::status(false).to_string(),
            "stop" => crate::pool_session::status(true).to_string(),
            _ => json_err("Unknown pool action"),
        }
    });
    rust_to_jstring(env, &out)
}
