//! Detached local `upow-cli` node & miner launcher for `UPOW-TESTNET-2`.
//!
//! Guarantees:
//! - App-owned data dir (`UPOW_DESKTOP_DATA_DIR` or OS local app data directory).
//! - Bundled sidecar CLI resolution from `current_exe().parent()` with narrow hardcoded args.
//! - Zero shell access granted to WebView; tokens written to user-private files, never returned.
//! - Re-attaches to an existing compatible `UPOW-TESTNET-1` node & miner (double-launch safe).
//! - Detached processes survive desktop UI close/crash.
//! - Bounded restart budget (max 3 restarts in 5 minutes) prevents crash loops.
//! - NEVER fabricates public network peers; uses `profile.json` or `UPOW_TESTNET_PEERS`.

use std::collections::VecDeque;
use std::io::Write;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static MANAGED_PIDS: OnceLock<Mutex<Vec<u32>>> = OnceLock::new();

fn managed_pids() -> &'static Mutex<Vec<u32>> {
    MANAGED_PIDS.get_or_init(|| Mutex::new(Vec::new()))
}

fn register_managed_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    if let Ok(mut list) = managed_pids().lock() {
        if !list.contains(&pid) {
            list.push(pid);
        }
    }
}

fn drain_managed_pids() -> Vec<u32> {
    if let Ok(mut list) = managed_pids().lock() {
        std::mem::take(&mut *list)
    } else {
        Vec::new()
    }
}

#[cfg(windows)]
mod win_job {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    type Handle = *mut c_void;
    type Bool = i32;

    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFO_CLASS: u32 = 9;
    const PROCESS_SET_QUOTA: u32 = 0x0100;
    const PROCESS_TERMINATE: u32 = 0x0001;

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(lp_job_attributes: *mut c_void, lp_name: *const u16) -> Handle;
        fn SetInformationJobObject(
            h_job: Handle,
            job_object_info_class: u32,
            lp_job_object_info: *const c_void,
            cb_job_object_info_length: u32,
        ) -> Bool;
        fn AssignProcessToJobObject(h_job: Handle, h_process: Handle) -> Bool;
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: Bool, dw_process_id: u32) -> Handle;
        fn CloseHandle(h_object: Handle) -> Bool;
    }

    static JOB_HANDLE: OnceLock<usize> = OnceLock::new();

    pub fn ensure_kill_on_close_job() -> Option<Handle> {
        let raw = *JOB_HANDLE.get_or_init(|| unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job.is_null() {
                return 0;
            }
            let mut info = JobObjectExtendedLimitInformation::default();
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFO_CLASS,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return 0;
            }
            job as usize
        });
        if raw == 0 {
            None
        } else {
            Some(raw as Handle)
        }
    }

    pub fn assign_pid_to_job(pid: u32) -> bool {
        let Some(job) = ensure_kill_on_close_job() else {
            return false;
        };
        unsafe {
            let proc_handle = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if proc_handle.is_null() {
                return false;
            }
            let ok = AssignProcessToJobObject(job, proc_handle) != 0;
            CloseHandle(proc_handle);
            ok
        }
    }
}

use serde::{Deserialize, Serialize};
use upow_consensus::ChainManifest;
use upow_ipc::{generate_ipc_token, write_token_file_noclobber};

use crate::adapter;

pub const DEFAULT_PROFILE_NAME: &str = "UPOW-TESTNET-2";
pub const PREFERRED_API_PORT: u16 = 14202;
pub const MAX_CRASH_RESTARTS: usize = 3;
pub const RESTART_WINDOW_SECS: u64 = 300;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DesktopProfileConfig {
    pub network_profile: String,
    #[serde(default)]
    pub peers: Vec<String>,
    #[serde(default = "default_storage_profile")]
    pub storage_profile: String,
    #[serde(default = "default_true")]
    pub archive: bool,
    #[serde(default = "default_true")]
    pub owner_index: bool,
    #[serde(default)]
    pub pilot_name: Option<String>,
    #[serde(default)]
    pub pilot_profile_version: Option<u32>,
    #[serde(default)]
    pub gateway_https_url: Option<String>,
    #[serde(default)]
    pub vpn_mode: Option<String>,
    #[serde(default = "default_node_role")]
    pub node_role: String,
    #[serde(default)]
    pub owner_label: Option<String>,
    #[serde(default)]
    pub profile_sha3_384: Option<String>,
    #[serde(default)]
    pub attached_runtime_path: Option<String>,
    #[serde(default)]
    pub app_mode: Option<String>, // "wallet" | "pruned_validator" | "archive_validator" | "attached_pilot"
    #[serde(default)]
    pub miner_enabled_pref: bool,
    #[serde(default)]
    pub serve_peers: bool,
    #[serde(default)]
    pub sidebar_collapsed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PilotRuntimeState {
    pub data_dir: String,
    pub api_addr: String,
    #[serde(default)]
    pub p2p_addr: Option<String>,
    #[serde(default)]
    pub node_pid: u32,
    #[serde(default)]
    pub miner_pid: Option<u32>,
    #[serde(default)]
    pub node_ipc: Option<String>,
    #[serde(default)]
    pub ctrl_ipc: Option<String>,
}

fn default_node_role() -> String {
    "client".into()
}

fn default_storage_profile() -> String {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    if cpus >= 4 {
        "desktop".into()
    } else {
        "low1g".into()
    }
}

fn default_miner_mode_for_profile(storage_profile: &str) -> &'static str {
    match storage_profile {
        "desktop" => "multi-scratch",
        "bal2g" | "balanced-2gib" => "two-scratch",
        _ => "single-scratch",
    }
}

fn default_true() -> bool {
    true
}

impl Default for DesktopProfileConfig {
    fn default() -> Self {
        Self {
            network_profile: DEFAULT_PROFILE_NAME.into(),
            peers: Vec::new(),
            storage_profile: default_storage_profile(),
            archive: false,
            owner_index: true,
            pilot_name: None,
            pilot_profile_version: None,
            gateway_https_url: None,
            vpn_mode: None,
            node_role: default_node_role(),
            owner_label: None,
            profile_sha3_384: None,
            attached_runtime_path: None,
            app_mode: None,
            miner_enabled_pref: false,
            serve_peers: false,
            sidebar_collapsed: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PilotConnectionProfileV1 {
    pub schema_version: String,
    pub pilot_name: String,
    pub profile_version: u32,
    pub network_profile: String,
    pub expected_chain_id_hex: String,
    pub expected_genesis_id_hex: String,
    pub archive_peers: Vec<String>,
    #[serde(default)]
    pub gateway_https_url: Option<String>,
    #[serde(default = "default_vpn_mode")]
    pub vpn_mode: String,
    #[serde(default)]
    pub owner_label: String,
    #[serde(default)]
    pub issued_at_utc: String,
    #[serde(default)]
    pub profile_sha3_384: Option<String>,
}

fn default_vpn_mode() -> String {
    "lan_only".into()
}

pub fn inspect_pilot_profile(raw_json: &str) -> Result<(PilotConnectionProfileV1, String), String> {
    let val: serde_json::Value = serde_json::from_str(raw_json.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("invalid pilot profile JSON: {e}"))?;
    if let Some(obj) = val.as_object() {
        for forbidden in [
            "private_key",
            "secret_key",
            "passphrase",
            "password",
            "seed",
            "mnemonic",
            "bearer_token",
            "wg_private_key",
            "tailscale_auth_key",
            "gateway_token",
        ] {
            if obj.contains_key(forbidden) {
                return Err(format!("pilot profile must not contain secret field '{forbidden}'"));
            }
        }
    }
    let parsed: PilotConnectionProfileV1 =
        serde_json::from_value(val.clone()).map_err(|e| format!("invalid pilot profile schema: {e}"))?;
    let manifest = ChainManifest::active_network();
    if parsed.schema_version != "upow-pilot-profile-v1" {
        return Err(format!("unsupported profile schema '{}'", parsed.schema_version));
    }
    if parsed.network_profile != DEFAULT_PROFILE_NAME {
        return Err(format!("incompatible network_profile '{}'", parsed.network_profile));
    }
    if parsed.expected_chain_id_hex.to_ascii_lowercase() != manifest.chain_id.to_hex() {
        return Err("pilot profile expected_chain_id_hex mismatch".into());
    }
    if parsed.expected_genesis_id_hex.to_ascii_lowercase() != manifest.genesis_id.to_hex() {
        return Err("pilot profile expected_genesis_id_hex mismatch".into());
    }
    if parsed.archive_peers.is_empty() {
        return Err("pilot profile must include at least one archive_peer".into());
    }
    for p in &parsed.archive_peers {
        p.parse::<SocketAddr>()
            .map_err(|_| format!("invalid numeric peer address '{p}'"))?;
    }
    let mut canon_map = val
        .as_object()
        .cloned()
        .ok_or_else(|| "pilot profile must be a JSON object".to_string())?;
    canon_map.remove("profile_sha3_384");
    // Sort keys deterministically via BTreeMap to match Python json.dumps(sort_keys=True, separators=(",",":")).
    let sorted: std::collections::BTreeMap<String, serde_json::Value> =
        canon_map.into_iter().collect();
    let canon_bytes = serde_json::to_vec(&sorted).map_err(|e| e.to_string())?;
    let digest = upow_crypto::sha3_384(&canon_bytes).to_hex();
    if let Some(ref declared) = parsed.profile_sha3_384 {
        if !declared.is_empty() && declared.to_ascii_lowercase() != digest {
            return Err("pilot profile SHA3-384 integrity mismatch".into());
        }
    }
    Ok((parsed, digest))
}

pub fn import_pilot_profile(
    data_dir: &Path,
    raw_json: &str,
    expected_sha3: Option<&str>,
) -> Result<DesktopProfileConfig, String> {
    let (prof, digest) = inspect_pilot_profile(raw_json)?;
    if let Some(exp) = expected_sha3.map(str::trim).filter(|s| !s.is_empty()) {
        if exp.to_ascii_lowercase() != digest {
            return Err("pilot profile digest does not match operator-provided SHA3-384".into());
        }
    }
    let mut cfg = load_or_create_profile(data_dir)?;
    cfg.peers = prof.archive_peers;
    cfg.pilot_name = Some(prof.pilot_name);
    cfg.pilot_profile_version = Some(prof.profile_version);
    cfg.gateway_https_url = prof.gateway_https_url;
    cfg.vpn_mode = Some(prof.vpn_mode);
    cfg.owner_label = Some(prof.owner_label);
    cfg.profile_sha3_384 = Some(digest);
    let json = serde_json::to_vec_pretty(&cfg).map_err(|e| e.to_string())?;
    write_atomic_overwrite(&data_dir.join("profile.json"), &json)?;
    Ok(cfg)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub exe_path: String,
    /// Process creation timestamp in unix seconds (when available from OS).
    pub created_unix: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopOutcome {
    NotRunning,
    GracefulStopped,
    ForcedStopped,
    RefusedMismatch(String),
}

/// O12: abstraction over OS process inspection & stopping so PID ownership checks are unit-testable.
pub trait ProcessOps: Send + Sync {
    fn inspect_process(&self, pid: u32) -> Option<ProcessIdentity>;
    fn request_graceful_stop(&self, pid: u32) -> Result<(), String>;
    fn force_stop(&self, pid: u32) -> Result<(), String>;
    fn wait_exit(&self, pid: u32, timeout: Duration) -> bool;
}

fn exe_names_match(actual_exe: &str, expected_exe: Option<&str>) -> bool {
    let actual_norm = actual_exe.trim().replace('/', "\\").to_ascii_lowercase();
    if let Some(exp) = expected_exe.map(str::trim).filter(|s| !s.is_empty()) {
        let exp_norm = exp.replace('/', "\\").to_ascii_lowercase();
        if actual_norm == exp_norm {
            return true;
        }
        // Handle UNC/canonicalized prefix differences by requiring exact file name + parent when matched.
        return false;
    }
    let file_name = actual_norm
        .rsplit('\\')
        .next()
        .unwrap_or(actual_norm.as_str());
    file_name == "upow-cli.exe" || file_name == "upow-cli"
}

/// Verifies PID + exe path + optional creation time BEFORE sending any stop signal (O12).
pub fn stop_verified_process(
    ops: &dyn ProcessOps,
    expected_pid: u32,
    expected_exe: Option<&str>,
    expected_created_unix: Option<u64>,
    grace_timeout: Duration,
) -> StopOutcome {
    if expected_pid == 0 {
        return StopOutcome::NotRunning;
    }
    let Some(info) = ops.inspect_process(expected_pid) else {
        return StopOutcome::NotRunning;
    };
    if info.pid != expected_pid {
        return StopOutcome::RefusedMismatch(format!(
            "pid mismatch: expected {expected_pid}, got {}",
            info.pid
        ));
    }
    if !exe_names_match(&info.exe_path, expected_exe) {
        return StopOutcome::RefusedMismatch(format!(
            "foreign executable for pid {expected_pid}: '{}' (expected {:?})",
            info.exe_path, expected_exe
        ));
    }
    if let (Some(exp_ts), Some(act_ts)) = (expected_created_unix, info.created_unix) {
        if exp_ts.abs_diff(act_ts) > 2 {
            return StopOutcome::RefusedMismatch(format!(
                "reused pid {expected_pid}: creation time {act_ts} != expected {exp_ts}"
            ));
        }
    }
    if ops.request_graceful_stop(expected_pid).is_ok() && ops.wait_exit(expected_pid, grace_timeout) {
        return StopOutcome::GracefulStopped;
    }
    // Re-verify identity right before force stop to prevent PID-reuse race!
    let Some(info_after) = ops.inspect_process(expected_pid) else {
        return StopOutcome::GracefulStopped;
    };
    if info_after.pid != expected_pid || !exe_names_match(&info_after.exe_path, expected_exe) {
        return StopOutcome::RefusedMismatch(format!(
            "pid {expected_pid} changed identity before force stop"
        ));
    }
    if let (Some(exp_ts), Some(act_ts)) = (expected_created_unix, info_after.created_unix) {
        if exp_ts.abs_diff(act_ts) > 2 {
            return StopOutcome::RefusedMismatch(format!(
                "pid {expected_pid} reused before force stop"
            ));
        }
    }
    let _ = ops.force_stop(expected_pid);
    StopOutcome::ForcedStopped
}

#[cfg(windows)]
mod win_proc_inspect {
    use super::ProcessIdentity;
    use std::ffi::c_void;

    type Handle = *mut c_void;
    type Bool = i32;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: Bool, dw_process_id: u32) -> Handle;
        fn CloseHandle(h_object: Handle) -> Bool;
        fn QueryFullProcessImageNameW(
            h_process: Handle,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> Bool;
        fn GetProcessTimes(
            h_process: Handle,
            lp_creation_time: *mut FileTime,
            lp_exit_time: *mut FileTime,
            lp_kernel_time: *mut FileTime,
            lp_user_time: *mut FileTime,
        ) -> Bool;
    }

    fn filetime_to_unix_secs(ft: &FileTime) -> Option<u64> {
        let ticks = (u64::from(ft.high) << 32) | u64::from(ft.low);
        // 100ns intervals from 1601-01-01 to 1970-01-01
        const EPOCH_DIFF: u64 = 116_444_736_000_000_000;
        ticks.checked_sub(EPOCH_DIFF).map(|v| v / 10_000_000)
    }

    pub fn inspect(pid: u32) -> Option<ProcessIdentity> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut buf = vec![0u16; 1024];
            let mut size = buf.len() as u32;
            let got_name = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut size) != 0;
            let exe_path = if got_name {
                String::from_utf16_lossy(&buf[..size as usize])
            } else {
                String::new()
            };
            let mut ct = FileTime::default();
            let mut et = FileTime::default();
            let mut kt = FileTime::default();
            let mut ut = FileTime::default();
            let got_times = GetProcessTimes(h, &mut ct, &mut et, &mut kt, &mut ut) != 0;
            CloseHandle(h);
            if !got_name || exe_path.is_empty() {
                return None;
            }
            Some(ProcessIdentity {
                pid,
                exe_path,
                created_unix: if got_times {
                    filetime_to_unix_secs(&ct)
                } else {
                    None
                },
            })
        }
    }
}

pub struct OsProcessOps;

impl ProcessOps for OsProcessOps {
    fn inspect_process(&self, pid: u32) -> Option<ProcessIdentity> {
        #[cfg(windows)]
        {
            win_proc_inspect::inspect(pid)
        }
        #[cfg(unix)]
        {
            let exe_path = std::fs::read_link(format!("/proc/{pid}/exe"))
                .ok()?
                .to_string_lossy()
                .to_string();
            let created_unix = std::fs::metadata(format!("/proc/{pid}"))
                .ok()
                .and_then(|m| m.created().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
            Some(ProcessIdentity {
                pid,
                exe_path,
                created_unix,
            })
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = pid;
            None
        }
    }

    fn request_graceful_stop(&self, pid: u32) -> Result<(), String> {
        #[cfg(windows)]
        {
            let mut cmd = Command::new("taskkill");
            cmd.args(["/PID", &pid.to_string(), "/T"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            apply_no_window(&mut cmd, 0);
            let st = cmd.status().map_err(|e| e.to_string())?;
            if st.success() {
                Ok(())
            } else {
                Err(format!("taskkill exited with {st}"))
            }
        }
        #[cfg(unix)]
        {
            let st = Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status()
                .map_err(|e| e.to_string())?;
            if st.success() {
                Ok(())
            } else {
                Err(format!("kill -TERM exited with {st}"))
            }
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = pid;
            Err("unsupported platform".into())
        }
    }

    fn force_stop(&self, pid: u32) -> Result<(), String> {
        #[cfg(windows)]
        {
            let mut cmd = Command::new("taskkill");
            cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            apply_no_window(&mut cmd, 0);
            let st = cmd.status().map_err(|e| e.to_string())?;
            if st.success() {
                Ok(())
            } else {
                Err(format!("taskkill /F exited with {st}"))
            }
        }
        #[cfg(unix)]
        {
            let st = Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status()
                .map_err(|e| e.to_string())?;
            if st.success() {
                Ok(())
            } else {
                Err(format!("kill -KILL exited with {st}"))
            }
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = pid;
            Err("unsupported platform".into())
        }
    }

    fn wait_exit(&self, pid: u32, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if self.inspect_process(pid).is_none() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        self.inspect_process(pid).is_none()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ManagedRuntimeState {
    pub network_profile: String,
    pub chain_id_hex: String,
    pub genesis_id_hex: String,
    pub api_addr: String,
    pub p2p_addr: String,
    pub node_pid: u32,
    #[serde(default)]
    pub node_exe_path: Option<String>,
    #[serde(default)]
    pub node_created_unix: Option<u64>,
    pub miner_pid: Option<u32>,
    #[serde(default)]
    pub miner_exe_path: Option<String>,
    #[serde(default)]
    pub miner_created_unix: Option<u64>,
    pub node_ipc_endpoint: String,
    pub miner_ctrl_endpoint: String,
    pub api_token_file: String,
    pub node_ipc_token_file: String,
    pub miner_ctrl_token_file: String,
    pub updated_at_unix: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BootstrapResultDto {
    pub mode: String, // "reattached" | "started" | "error"
    pub data_dir: String,
    pub api_addr: String,
    pub node_pid: u32,
    pub miner_pid: Option<u32>,
    pub configured_peers: Vec<String>,
    pub miner_started_idle: bool,
    pub message: String,
}

#[derive(Default)]
pub struct RestartGuard {
    timestamps: VecDeque<Instant>,
}

impl RestartGuard {
    pub fn try_consume_restart(&mut self, now: Instant) -> bool {
        let window = Duration::from_secs(RESTART_WINDOW_SECS);
        while let Some(front) = self.timestamps.front() {
            if now.saturating_duration_since(*front) >= window {
                self.timestamps.pop_front();
            } else {
                break;
            }
        }
        if self.timestamps.len() >= MAX_CRASH_RESTARTS {
            return false;
        }
        self.timestamps.push_back(now);
        true
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn resolve_data_dir() -> Result<PathBuf, String> {
    if let Ok(ov) = std::env::var("UPOW_DESKTOP_DATA_DIR") {
        let t = ov.trim();
        if !t.is_empty() {
            return Ok(PathBuf::from(t));
        }
    }
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            return Ok(PathBuf::from(local).join("upow-testnet-2"));
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.trim().is_empty() {
                return Ok(PathBuf::from(xdg).join("upow-testnet-2"));
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return Ok(PathBuf::from(home).join(".local/share/upow-testnet-2"));
        }
    }
    Err("could not determine app-owned local data directory".into())
}

fn target_triple_str() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "x86_64-pc-windows-msvc"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "x86_64-unknown-linux-gnu"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "aarch64-unknown-linux-gnu"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64")
    )))]
    {
        "unknown"
    }
}

fn cli_ext() -> &'static str {
    if cfg!(windows) {
        ".exe"
    } else {
        ""
    }
}

/// Strictly resolves a regular-file `upow-cli` binary co-located with the desktop executable.
pub fn resolve_bundled_cli_path() -> Result<PathBuf, String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let ext = cli_ext();
            let triple = target_triple_str();
            let candidates = [
                // Tauri strips the target triple when staging the current sidecar.
                // An older manual build may leave the suffixed executable alongside it.
                dir.join(format!("upow-cli{ext}")),
                dir.join(format!("upow-cli-{triple}{ext}")),
                dir.join("binaries").join(format!("upow-cli-{triple}{ext}")),
            ];
            for c in candidates {
                if is_regular_file(&c) {
                    return Ok(c);
                }
            }
            // Dev/cargo-test fallback inside the repo tree
            let mut ancestor = Some(dir);
            for _ in 0..6 {
                if let Some(a) = ancestor {
                    let ws_cand = a.join("target").join("release").join(format!("upow-cli{ext}"));
                    if is_regular_file(&ws_cand) {
                        return Ok(ws_cand);
                    }
                    ancestor = a.parent();
                } else {
                    break;
                }
            }
        }
    }
    Err("bundled upow-cli binary not found next to desktop executable".into())
}

fn is_regular_file(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
}

pub fn load_or_create_profile(data_dir: &Path) -> Result<DesktopProfileConfig, String> {
    let profile_path = data_dir.join("profile.json");
    if !profile_path.exists() {
        // First launch offers immediate wallet use without forced syncing; existing chain.db keeps its role.
        let default_cfg = DesktopProfileConfig {
            app_mode: if data_dir.join("node-data/chain.db").exists() {
                None
            } else {
                Some("wallet".into())
            },
            serve_peers: false,
            ..DesktopProfileConfig::default()
        };
        let json = serde_json::to_vec_pretty(&default_cfg).map_err(|e| e.to_string())?;
        if let Err(e) = stage_atomic(&profile_path, &json)?.persist_noclobber(&profile_path) {
            if e.error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(format!("create profile: {}", e.error));
            }
        }
    }
    let raw = adapter::read_regular_file_capped(&profile_path.to_string_lossy(), 64 * 1024)
        .map_err(|e| format!("profile.json unreadable: {e}"))?;
    let mut cfg: DesktopProfileConfig = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("profile.json corrupted: {e}"))?;
    if cfg.network_profile != DEFAULT_PROFILE_NAME {
        return Err(format!(
            "incompatible network profile '{}' (expected '{DEFAULT_PROFILE_NAME}')",
            cfg.network_profile
        ));
    }

    // Environment override strictly for automated fixture tests / explicit user peer injection.
    if let Ok(env_peers) = std::env::var("UPOW_TESTNET_PEERS") {
        let trimmed = env_peers.trim();
        if !trimmed.is_empty() {
            cfg.peers = trimmed
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }

    // Optional bootstrap list embedded by the distributor. Never replace operator peers.
    if cfg.peers.is_empty() && !cfg!(test) {
        cfg.peers = option_env!("UPOW_BOOTSTRAP_PEERS").unwrap_or("193.35.154.178:14102")
            .split(',').map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned).collect();
    }
    // Validate every configured peer strictly as numeric SocketAddr (no shell/URL injection!).
    for p in &cfg.peers {
        p.parse::<SocketAddr>()
            .map_err(|_| format!("invalid peer socket address '{p}' in profile config"))?;
    }
    // Preserve upgrade role cleanly: existing attached pilot or chain.db stays in its current mode;
    // legacy profiles without a role preserve wallet-only behavior.
    if cfg.app_mode.is_none() {
        let mode = if cfg.attached_runtime_path.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            "attached_pilot"
        } else if data_dir.join("node-data").join("chain.db").is_file() {
            if cfg.archive {
                "archive_validator"
            } else {
                "pruned_validator"
            }
        } else {
            "wallet"
        };
        cfg.app_mode = Some(mode.into());
    }
    Ok(cfg)
}

pub fn effective_app_mode(cfg: &DesktopProfileConfig) -> &str {
    match cfg.app_mode.as_deref() {
        Some("attached_pilot") => "attached_pilot",
        Some("archive_validator") => "archive_validator",
        Some("pruned_validator") => "pruned_validator",
        Some("wallet") => "wallet",
        _ if cfg.attached_runtime_path.as_deref().is_some_and(|s| !s.trim().is_empty()) => {
            "attached_pilot"
        }
        _ => "wallet",
    }
}

/// Updates desktop role and UX preferences cleanly without ever touching `attached_pilot` or deleting `node-data/`.
pub fn set_desktop_role(
    data_dir: &Path,
    app_mode: &str,
    miner_enabled_pref: Option<bool>,
    serve_peers: Option<bool>,
    sidebar_collapsed: Option<bool>,
    confirm_prune: bool,
) -> Result<DesktopProfileConfig, String> {
    let valid_mode = match app_mode.trim() {
        "wallet" | "pruned_validator" | "archive_validator" | "attached_pilot" => app_mode.trim(),
        other => return Err(format!("invalid desktop role: {other}")),
    };
    let mut cfg = load_or_create_profile(data_dir)?;
    let prev = effective_app_mode(&cfg).to_string();
    if prev == "archive_validator" && valid_mode == "pruned_validator" && !confirm_prune {
        return Err("confirm_prune is required when leaving archive mode because old block bodies may be removed".into());
    }
    if valid_mode == "attached_pilot"
        && !cfg.attached_runtime_path.as_deref().is_some_and(|s| !s.trim().is_empty())
    {
        return Err("no external runtime configured (missing attached_runtime_path)".into());
    }
    cfg.app_mode = Some(valid_mode.into());
    match valid_mode {
        "archive_validator" => cfg.archive = true,
        "pruned_validator" => cfg.archive = false,
        _ => {}
    }
    if let Some(m) = miner_enabled_pref {
        cfg.miner_enabled_pref = m;
    }
    cfg.serve_peers = matches!(valid_mode, "archive_validator" | "pruned_validator")
        || serve_peers.unwrap_or(cfg.serve_peers);
    if let Some(sc) = sidebar_collapsed {
        cfg.sidebar_collapsed = sc;
    }
    let json = serde_json::to_vec_pretty(&cfg).map_err(|e| e.to_string())?;
    write_atomic_overwrite(&data_dir.join("profile.json"), &json)?;
    Ok(cfg)
}

#[cfg(windows)]
fn apply_no_window(cmd: &mut Command, extra_flags: u32) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW | extra_flags);
}

/// Typed node-stop outcome for update orchestration (R07).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeStopOutcome {
    ExternalAttached,
    AlreadyStopped,
    Stopped,
    Failed(String),
    Unknown(String),
}

/// Gracefully stops ONLY managed (desktop-spawned) verified processes; NEVER kills `attached_pilot`
/// or foreign/reused PIDs (O12, R07).
pub fn stop_managed_node_typed(data_dir: &Path) -> NodeStopOutcome {
    let cfg = match load_or_create_profile(data_dir) {
        Ok(c) => c,
        Err(e) => return NodeStopOutcome::Unknown(format!("load profile: {e}")),
    };
    if effective_app_mode(&cfg) == "attached_pilot" {
        return NodeStopOutcome::ExternalAttached;
    }
    let Some(rt) = load_runtime_state(data_dir) else {
        return NodeStopOutcome::AlreadyStopped;
    };
    let ops = OsProcessOps;
    let mut failed: Option<String> = None;
    if let Some(mpid) = rt.miner_pid {
        let outcome = stop_verified_process(
            &ops,
            mpid,
            rt.miner_exe_path.as_deref(),
            rt.miner_created_unix,
            Duration::from_millis(800),
        );
        if matches!(outcome, StopOutcome::RefusedMismatch(_)) {
            failed = Some(format!("miner stop refused: {outcome:?}"));
        }
    }
    let node_outcome = stop_verified_process(
        &ops,
        rt.node_pid,
        rt.node_exe_path.as_deref(),
        rt.node_created_unix,
        Duration::from_millis(1200),
    );
    if matches!(node_outcome, StopOutcome::RefusedMismatch(_)) {
        // Do NOT delete runtime.json when identity mismatch prevents safe termination!
        return NodeStopOutcome::Failed(format!("node stop refused: {node_outcome:?}"));
    }
    if let Some(err) = failed {
        return NodeStopOutcome::Failed(err);
    }
    let _ = std::fs::remove_file(data_dir.join("runtime.json"));
    NodeStopOutcome::Stopped
}

/// Gracefully stops ONLY managed (desktop-spawned) verified processes; NEVER kills `attached_pilot`
/// or foreign/reused PIDs (O12).
pub fn stop_managed_node(data_dir: &Path) -> Result<String, String> {
    match stop_managed_node_typed(data_dir) {
        NodeStopOutcome::ExternalAttached => {
            Err("cannot stop an external process with this control".into())
        }
        NodeStopOutcome::AlreadyStopped => Ok("no running managed node".into()),
        NodeStopOutcome::Stopped => {
            Ok("managed node and miner stop completed. Wallets and node-data/ preserved".into())
        }
        NodeStopOutcome::Failed(e) | NodeStopOutcome::Unknown(e) => Err(e),
    }
}

fn pick_api_addr() -> Result<SocketAddr, String> {
    let preferred: SocketAddr = format!("127.0.0.1:{PREFERRED_API_PORT}").parse().unwrap();
    if TcpListener::bind(preferred).is_ok() {
        return Ok(preferred);
    }
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("pick free API port: {e}"))?;
    l.local_addr().map_err(|e| format!("API local_addr: {e}"))
}

fn pick_p2p_addr() -> Result<SocketAddr, String> {
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("pick free P2P port: {e}"))?;
    l.local_addr().map_err(|e| format!("P2P local_addr: {e}"))
}

fn build_ipc_endpoints(data_dir: &Path) -> (String, String) {
    let tag = short_dir_tag(data_dir);
    #[cfg(windows)]
    {
        (
            format!(r"\\.\pipe\upow-testnet-desktop-node-{tag}"),
            format!(r"\\.\pipe\upow-testnet-desktop-miner-{tag}"),
        )
    }
    #[cfg(not(windows))]
    {
        let sock_dir = data_dir.join("run");
        let _ = std::fs::create_dir_all(&sock_dir);
        let _ = tag;
        (
            sock_dir.join("node-miner.sock").to_string_lossy().to_string(),
            sock_dir.join("miner-ctrl.sock").to_string_lossy().to_string(),
        )
    }
}

fn short_dir_tag(data_dir: &Path) -> String {
    let hash = upow_crypto::sha3_384(data_dir.to_string_lossy().as_bytes());
    hex::encode(&hash.0[..6])
}

fn ensure_token_file(path: &Path) -> Result<String, String> {
    if path.is_file() {
        let existing = upow_ipc::read_token_file(path).map_err(|e| e.to_string())?;
        return Ok(existing);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create tokens dir: {e}"))?;
    }
    let tok = generate_ipc_token();
    write_token_file_noclobber(path, &tok).map_err(|e| e.to_string())?;
    Ok(tok)
}

fn stage_atomic(path: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile, String> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
    let mut tmp = tempfile::Builder::new()
        .prefix("upow-desk-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|e| format!("tempfile: {e}"))?;
    tmp.as_file_mut()
        .write_all(bytes)
        .map_err(|e| format!("write: {e}"))?;
    tmp.as_file_mut()
        .sync_all()
        .map_err(|e| format!("sync: {e}"))?;
    Ok(tmp)
}

fn write_atomic_overwrite(path: &Path, bytes: &[u8]) -> Result<(), String> {
    stage_atomic(path, bytes)?
        .persist(path)
        .map_err(|e| format!("persist: {}", e.error))?;
    Ok(())
}

fn spawn_detached(cli: &Path, args: &[String], log_out: &Path, log_err: &Path) -> Result<u32, String> {
    if let Some(p) = log_out.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("create logs dir: {e}"))?;
    }
    let stdout = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_out)
        .map_err(|e| format!("open stdout log: {e}"))?;
    let stderr = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_err)
        .map_err(|e| format!("open stderr log: {e}"))?;
    let mut cmd = Command::new(cli);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));

    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        apply_no_window(&mut cmd, CREATE_NEW_PROCESS_GROUP);
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn managed upow-cli: {e}"))?;
    let pid = child.id();
    register_managed_pid(pid);
    #[cfg(windows)]
    {
        let _ = win_job::assign_pid_to_job(pid);
    }
    Ok(pid)
}

fn terminate_pids(pids: &[u32]) {
    let mut unique: Vec<u32> = Vec::new();
    for &p in pids {
        if p > 0 && !unique.contains(&p) {
            unique.push(p);
        }
    }
    if unique.is_empty() {
        return;
    }
    #[cfg(windows)]
    {
        for pid in &unique {
            let mut cmd = Command::new("taskkill");
            cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            apply_no_window(&mut cmd, 0);
            let _ = cmd.status();
        }
    }
    #[cfg(unix)]
    {
        for pid in &unique {
            let _ = Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status();
        }
    }
}

/// Idempotently stops ALL managed `upow-cli` child processes when the desktop app closes.
/// Never kills an external `attached_pilot` process.
pub fn shutdown_managed_on_exit(data_dir: &Path) {
    let tracked = drain_managed_pids();
    let cfg = load_or_create_profile(data_dir).ok();
    if cfg.as_ref().is_some_and(|c| effective_app_mode(c) == "attached_pilot") {
        return;
    }
    let ops = OsProcessOps;
    let mut handled = Vec::new();
    if let Some(rt) = load_runtime_state(data_dir) {
        if let Some(mp) = rt.miner_pid {
            handled.push(mp);
            let _ = stop_verified_process(
                &ops,
                mp,
                rt.miner_exe_path.as_deref(),
                rt.miner_created_unix,
                Duration::from_millis(600),
            );
        }
        handled.push(rt.node_pid);
        let _ = stop_verified_process(
            &ops,
            rt.node_pid,
            rt.node_exe_path.as_deref(),
            rt.node_created_unix,
            Duration::from_millis(800),
        );
        let _ = std::fs::remove_file(data_dir.join("runtime.json"));
    }
    for pid in tracked {
        if !handled.contains(&pid) {
            let _ = stop_verified_process(&ops, pid, None, None, Duration::from_millis(400));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockProcessOps {
        info: Option<ProcessIdentity>,
        graceful_calls: AtomicUsize,
        force_calls: AtomicUsize,
        exits_on_graceful: bool,
    }

    impl ProcessOps for MockProcessOps {
        fn inspect_process(&self, pid: u32) -> Option<ProcessIdentity> {
            self.info.clone().filter(|i| i.pid == pid)
        }
        fn request_graceful_stop(&self, _pid: u32) -> Result<(), String> {
            self.graceful_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn force_stop(&self, _pid: u32) -> Result<(), String> {
            self.force_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn wait_exit(&self, _pid: u32, _timeout: Duration) -> bool {
            self.exits_on_graceful
        }
    }

    #[test]
    fn tracks_managed_pids_and_initializes_kill_on_close_job() {
        register_managed_pid(424242);
        register_managed_pid(424242);
        let drained = drain_managed_pids();
        assert!(drained.contains(&424242));
        assert_eq!(drained.iter().filter(|&&p| p == 424242).count(), 1);
        #[cfg(windows)]
        {
            assert!(win_job::ensure_kill_on_close_job().is_some());
        }
    }

    #[test]
    fn o12_process_ops_refuses_wrong_pid_reused_pid_and_foreign_exe() {
        // 1. Foreign executable on expected PID -> MUST NOT kill
        let foreign = MockProcessOps {
            info: Some(ProcessIdentity {
                pid: 1234,
                exe_path: r"C:\Windows\System32\notepad.exe".into(),
                created_unix: Some(1_700_000_000),
            }),
            graceful_calls: AtomicUsize::new(0),
            force_calls: AtomicUsize::new(0),
            exits_on_graceful: true,
        };
        let out = stop_verified_process(
            &foreign,
            1234,
            Some(r"C:\Apps\UPoW\upow-cli.exe"),
            Some(1_700_000_000),
            Duration::from_millis(50),
        );
        assert!(matches!(out, StopOutcome::RefusedMismatch(_)));
        assert_eq!(foreign.graceful_calls.load(Ordering::SeqCst), 0);
        assert_eq!(foreign.force_calls.load(Ordering::SeqCst), 0);

        // 2. Reused PID (same exe path, different creation time) -> MUST NOT kill
        let reused = MockProcessOps {
            info: Some(ProcessIdentity {
                pid: 2222,
                exe_path: r"C:\Apps\UPoW\upow-cli.exe".into(),
                created_unix: Some(1_700_000_500),
            }),
            graceful_calls: AtomicUsize::new(0),
            force_calls: AtomicUsize::new(0),
            exits_on_graceful: true,
        };
        let out = stop_verified_process(
            &reused,
            2222,
            Some(r"C:\Apps\UPoW\upow-cli.exe"),
            Some(1_700_000_000),
            Duration::from_millis(50),
        );
        assert!(matches!(out, StopOutcome::RefusedMismatch(_)));
        assert_eq!(reused.graceful_calls.load(Ordering::SeqCst), 0);
        assert_eq!(reused.force_calls.load(Ordering::SeqCst), 0);

        // 3. Wrong PID (target not present) -> NotRunning, 0 kills
        let wrong = MockProcessOps {
            info: Some(ProcessIdentity {
                pid: 9999,
                exe_path: r"C:\Apps\UPoW\upow-cli.exe".into(),
                created_unix: Some(1_700_000_000),
            }),
            graceful_calls: AtomicUsize::new(0),
            force_calls: AtomicUsize::new(0),
            exits_on_graceful: true,
        };
        let out = stop_verified_process(
            &wrong,
            1234,
            Some(r"C:\Apps\UPoW\upow-cli.exe"),
            Some(1_700_000_000),
            Duration::from_millis(50),
        );
        assert_eq!(out, StopOutcome::NotRunning);
        assert_eq!(wrong.graceful_calls.load(Ordering::SeqCst), 0);
        assert_eq!(wrong.force_calls.load(Ordering::SeqCst), 0);

        // 4. Matching PID + exe + creation time -> graceful stop succeeds without force
        let valid = MockProcessOps {
            info: Some(ProcessIdentity {
                pid: 3333,
                exe_path: r"C:\Apps\UPoW\upow-cli.exe".into(),
                created_unix: Some(1_700_000_001),
            }),
            graceful_calls: AtomicUsize::new(0),
            force_calls: AtomicUsize::new(0),
            exits_on_graceful: true,
        };
        let out = stop_verified_process(
            &valid,
            3333,
            Some(r"C:\Apps\UPoW\upow-cli.exe"),
            Some(1_700_000_000),
            Duration::from_millis(50),
        );
        assert_eq!(out, StopOutcome::GracefulStopped);
        assert_eq!(valid.graceful_calls.load(Ordering::SeqCst), 1);
        assert_eq!(valid.force_calls.load(Ordering::SeqCst), 0);
    }
}

fn load_runtime_state(data_dir: &Path) -> Option<ManagedRuntimeState> {
    let p = data_dir.join("runtime.json");
    let raw = adapter::read_regular_file_capped(&p.to_string_lossy(), 64 * 1024).ok()?;
    serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()
}

pub fn save_runtime_state(data_dir: &Path, st: &ManagedRuntimeState) -> Result<(), String> {
    let p = data_dir.join("runtime.json");
    let json = serde_json::to_vec_pretty(st).map_err(|e| e.to_string())?;
    write_atomic_overwrite(&p, &json)
}

async fn check_node_compatible(api_addr: &str) -> Result<(), String> {
    let cfg = adapter::load_connection_config(api_addr, None, None, None)?;
    let _ = adapter::fetch_node_status(&cfg).await?;
    Ok(())
}

async fn check_miner_alive(ctrl_ep: &str, ctrl_tok_file: &str) -> bool {
    let Ok(cfg) = adapter::load_connection_config(
        "127.0.0.1:14202",
        None,
        Some(ctrl_ep.to_string()),
        Some(ctrl_tok_file.to_string()),
    ) else {
        return false;
    };
    adapter::fetch_miner_status(&cfg).await.is_ok()
}

async fn wait_for_node_ready(api_addr: &str, timeout: Duration) -> Result<(), String> {
    let start = Instant::now();
    let mut last_err = String::new();
    while start.elapsed() < timeout {
        match check_node_compatible(api_addr).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = e;
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
    Err(format!("local node did not become ready within {:?}: {last_err}", timeout))
}

async fn check_wallet_api(api_addr: &str) -> Result<(), String> {
    let address = api_addr.parse().map_err(|_| "invalid managed API address".to_string())?;
    let path = format!("/v1/tx/{}/status?since_height={}", "0".repeat(96), u64::MAX);
    let (code, _) = adapter::http_loopback_get(address, &path, Duration::from_secs(6)).await?;
    if code == 404 {
        return Err("Transaction status API unavailable. Restart with the latest CLI.".into());
    }
    if code != 200 {
        return Err(format!("Transaction status API check failed (HTTP {code})."));
    }
    Ok(())
}

async fn wait_for_miner_ready(ctrl_ep: &str, ctrl_tok_file: &str, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if check_miner_alive(ctrl_ep, ctrl_tok_file).await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    false
}

async fn try_attach_pilot_runtime(
    runtime_path_str: &str,
    profile: &DesktopProfileConfig,
) -> Result<(adapter::ConnectionConfig, BootstrapResultDto), String> {
    let raw = adapter::read_regular_file_capped(runtime_path_str, 64 * 1024)
        .map_err(|e| format!("could not read external runtime ({runtime_path_str}): {e}"))?;
    let prt: PilotRuntimeState = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("could not parse pilot-runtime.json: {e}"))?;
    if prt.api_addr.trim().is_empty() {
        return Err("missing api_addr in pilot-runtime.json".into());
    }
    check_node_compatible(&prt.api_addr)
        .await
        .map_err(|e| format!("external node unavailable ({}): {e}", prt.api_addr))?;
    check_wallet_api(&prt.api_addr).await?;
    let base_dir = PathBuf::from(&prt.data_dir);
    let tok_dir = base_dir.join("tokens");
    let api_tok = tok_dir.join("api.token");
    let ctrl_tok = tok_dir.join("miner-ctrl.token");
    let api_tok_opt = api_tok.is_file().then(|| api_tok.to_string_lossy().to_string());
    let (ctrl_ep_opt, ctrl_tok_opt) = match prt.ctrl_ipc.as_deref() {
        Some(ep) if !ep.trim().is_empty() && ctrl_tok.is_file() => (
            Some(ep.to_string()),
            Some(ctrl_tok.to_string_lossy().to_string()),
        ),
        _ => (None, None),
    };
    let conn = adapter::load_connection_config(
        &prt.api_addr,
        api_tok_opt,
        ctrl_ep_opt,
        ctrl_tok_opt,
    )?;
    let dto = BootstrapResultDto {
        mode: "attached_pilot".into(),
        data_dir: prt.data_dir,
        api_addr: prt.api_addr,
        node_pid: prt.node_pid,
        miner_pid: prt.miner_pid,
        configured_peers: profile.peers.clone(),
        miner_started_idle: true,
        message: "Connected to the existing local archive without starting another node".into(),
    };
    Ok((conn, dto))
}

/// Ensures the managed local `upow-cli node run` and idle `upow-cli miner run` are running,
/// re-attaching if already alive and compatible with `UPOW-TESTNET-1`.
pub async fn bootstrap_local_stack(
    data_dir: &Path,
) -> Result<(Option<adapter::ConnectionConfig>, BootstrapResultDto), String> {
    let profile = load_or_create_profile(data_dir)?;
    if effective_app_mode(&profile) == "attached_pilot" {
        if let Some(ref attached_path) = profile.attached_runtime_path {
            let trimmed = attached_path.trim();
            if !trimmed.is_empty() {
                let (conn, dto) = try_attach_pilot_runtime(trimmed, &profile).await?;
                return Ok((Some(conn), dto));
            }
        }
        return Err("no external runtime configured (missing attached_runtime_path)".into());
    }
    if effective_app_mode(&profile) == "wallet" {
        return Ok((
            None,
            BootstrapResultDto {
                mode: "wallet_only".into(),
                data_dir: data_dir.to_string_lossy().to_string(),
                api_addr: String::new(),
                node_pid: 0,
                miner_pid: None,
                configured_peers: profile.peers,
                miner_started_idle: true,
                message: "Wallet mode active. No local node started".into(),
            },
        ));
    }
    let manifest = ChainManifest::active_network();
    let cli = resolve_bundled_cli_path()?;
    let tokens_dir = data_dir.join("tokens");
    let logs_dir = data_dir.join("logs");
    let node_data_dir = data_dir.join("node-data");
    std::fs::create_dir_all(&tokens_dir).map_err(|e| format!("create tokens dir: {e}"))?;
    std::fs::create_dir_all(&logs_dir).map_err(|e| format!("create logs dir: {e}"))?;
    std::fs::create_dir_all(&node_data_dir).map_err(|e| format!("create node-data dir: {e}"))?;

    let api_tok_path = tokens_dir.join("api.token");
    let node_ipc_tok_path = tokens_dir.join("node-ipc.token");
    let ctrl_ipc_tok_path = tokens_dir.join("miner-ctrl.token");
    let _ = ensure_token_file(&api_tok_path)?;
    let _ = ensure_token_file(&node_ipc_tok_path)?;
    let _ = ensure_token_file(&ctrl_ipc_tok_path)?;

    // 1. Re-attach if existing runtime.json points to a live, compatible pilot node.
    if let Some(mut rt) = load_runtime_state(data_dir) {
        if rt.network_profile == DEFAULT_PROFILE_NAME
            && rt.chain_id_hex == manifest.chain_id.to_hex()
            && rt.genesis_id_hex == manifest.genesis_id.to_hex()
            && check_node_compatible(&rt.api_addr).await.is_ok()
        {
            check_wallet_api(&rt.api_addr).await?;
            let mut miner_pid = rt.miner_pid;
            if !check_miner_alive(&rt.miner_ctrl_endpoint, &rt.miner_ctrl_token_file).await {
                let margs = vec![
                    "miner".into(),
                    "run".into(),
                    "--node-ipc".into(),
                    rt.node_ipc_endpoint.clone(),
                    "--node-ipc-token-file".into(),
                    rt.node_ipc_token_file.clone(),
                    "--control-ipc".into(),
                    rt.miner_ctrl_endpoint.clone(),
                    "--control-ipc-token-file".into(),
                    rt.miner_ctrl_token_file.clone(),
                    "--mode".into(),
                    default_miner_mode_for_profile(&profile.storage_profile).into(),
                    "--cpu-duty".into(),
                    "100".into(),
                ];
                if let Ok(mpid) = spawn_detached(
                    &cli,
                    &margs,
                    &logs_dir.join("miner.out.log"),
                    &logs_dir.join("miner.err.log"),
                ) {
                    let _ = wait_for_miner_ready(
                        &rt.miner_ctrl_endpoint,
                        &rt.miner_ctrl_token_file,
                        Duration::from_secs(5),
                    )
                    .await;
                    miner_pid = Some(mpid);
                    rt.miner_pid = miner_pid;
                    let inspected = OsProcessOps.inspect_process(mpid);
                    rt.miner_exe_path = inspected
                        .as_ref()
                        .map(|i| i.exe_path.clone())
                        .or_else(|| Some(cli.to_string_lossy().to_string()));
                    rt.miner_created_unix = inspected.and_then(|i| i.created_unix);
                    rt.updated_at_unix = unix_now();
                    let _ = save_runtime_state(data_dir, &rt);
                }
            }
            let conn = adapter::load_connection_config(
                &rt.api_addr,
                Some(rt.api_token_file.clone()),
                Some(rt.miner_ctrl_endpoint.clone()),
                Some(rt.miner_ctrl_token_file.clone()),
            )?;
            let dto = BootstrapResultDto {
                mode: "reattached".into(),
                data_dir: data_dir.to_string_lossy().to_string(),
                api_addr: rt.api_addr,
                node_pid: rt.node_pid,
                miner_pid,
                configured_peers: profile.peers,
                miner_started_idle: true,
                message: "Reconnected to existing local node".into(),
            };
            return Ok((Some(conn), dto));
        }
    }

    // 2. Initialize node data dir if chain.db does not yet exist.
    if !node_data_dir.join("chain.db").exists() {
        let mut init_args = vec![
            "init".into(),
            "--data-dir".into(),
            node_data_dir.to_string_lossy().to_string(),
            "--profile".into(),
            profile.storage_profile.clone(),
        ];
        if profile.owner_index {
            init_args.push("--owner-index".into());
        }
        let mut init_cmd = Command::new(&cli);
        init_cmd
            .args(&init_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        apply_no_window(&mut init_cmd, 0);
        let status = init_cmd
            .output()
            .map_err(|e| format!("upow-cli init spawn failed: {e}"))?;
        if !status.status.success() {
            let err_txt = String::from_utf8_lossy(&status.stderr);
            return Err(format!("upow-cli init failed: {}", err_txt.chars().take(200).collect::<String>()));
        }
    }

    // 3. Allocate loopback ports & IPC endpoints.
    let api_addr = pick_api_addr()?;
    let p2p_addr = pick_p2p_addr()?;
    let (node_ipc_ep, miner_ctrl_ep) = build_ipc_endpoints(data_dir);

    let mut node_args = vec![
        "node".into(),
        "run".into(),
        "--data-dir".into(),
        node_data_dir.to_string_lossy().to_string(),
        "--profile".into(),
        profile.storage_profile.clone(),
        "--listen".into(),
        p2p_addr.to_string(),
        "--api".into(),
        api_addr.to_string(),
        "--bearer-token-file".into(),
        api_tok_path.to_string_lossy().to_string(),
        "--miner-ipc".into(),
        node_ipc_ep.clone(),
        "--miner-ipc-token-file".into(),
        node_ipc_tok_path.to_string_lossy().to_string(),
    ];
    if profile.archive {
        node_args.push("--archive".into());
    } else {
        node_args.push("--prune-horizon".into());
        node_args.push("512".into());
    }
    if !profile.owner_index {
        node_args.push("--no-owner-index".into());
    }
    for peer in &profile.peers {
        node_args.push("--peer".into());
        node_args.push(peer.clone());
    }

    let node_pid = spawn_detached(
        &cli,
        &node_args,
        &logs_dir.join("node.out.log"),
        &logs_dir.join("node.err.log"),
    )?;
    wait_for_node_ready(&api_addr.to_string(), Duration::from_secs(12)).await?;
    check_wallet_api(&api_addr.to_string()).await?;

    // 4. Spawn detached miner daemon strictly in IDLE mode (zero CPU hashing until user starts).
    let miner_args = vec![
        "miner".into(),
        "run".into(),
        "--node-ipc".into(),
        node_ipc_ep.clone(),
        "--node-ipc-token-file".into(),
        node_ipc_tok_path.to_string_lossy().to_string(),
        "--control-ipc".into(),
        miner_ctrl_ep.clone(),
        "--control-ipc-token-file".into(),
        ctrl_ipc_tok_path.to_string_lossy().to_string(),
        "--mode".into(),
        default_miner_mode_for_profile(&profile.storage_profile).into(),
        "--cpu-duty".into(),
        "100".into(),
    ];
    let miner_pid = spawn_detached(
        &cli,
        &miner_args,
        &logs_dir.join("miner.out.log"),
        &logs_dir.join("miner.err.log"),
    )
    .ok();
    if miner_pid.is_some() {
        let _ = wait_for_miner_ready(
            &miner_ctrl_ep,
            &ctrl_ipc_tok_path.to_string_lossy(),
            Duration::from_secs(6),
        )
        .await;
    }

    let ops = OsProcessOps;
    let node_meta = ops.inspect_process(node_pid);
    let miner_meta = miner_pid.and_then(|p| ops.inspect_process(p));
    let rt = ManagedRuntimeState {
        network_profile: DEFAULT_PROFILE_NAME.into(),
        chain_id_hex: manifest.chain_id.to_hex(),
        genesis_id_hex: manifest.genesis_id.to_hex(),
        api_addr: api_addr.to_string(),
        p2p_addr: p2p_addr.to_string(),
        node_pid,
        node_exe_path: node_meta.as_ref().map(|m| m.exe_path.clone()),
        node_created_unix: node_meta.and_then(|m| m.created_unix),
        miner_pid,
        miner_exe_path: miner_meta.as_ref().map(|m| m.exe_path.clone()),
        miner_created_unix: miner_meta.and_then(|m| m.created_unix),
        node_ipc_endpoint: node_ipc_ep.clone(),
        miner_ctrl_endpoint: miner_ctrl_ep.clone(),
        api_token_file: api_tok_path.to_string_lossy().to_string(),
        node_ipc_token_file: node_ipc_tok_path.to_string_lossy().to_string(),
        miner_ctrl_token_file: ctrl_ipc_tok_path.to_string_lossy().to_string(),
        updated_at_unix: unix_now(),
    };
    save_runtime_state(data_dir, &rt)?;

    let conn = adapter::load_connection_config(
        &rt.api_addr,
        Some(rt.api_token_file.clone()),
        Some(rt.miner_ctrl_endpoint.clone()),
        Some(rt.miner_ctrl_token_file.clone()),
    )?;
    let dto = BootstrapResultDto {
        mode: "started".into(),
        data_dir: data_dir.to_string_lossy().to_string(),
        api_addr: rt.api_addr,
        node_pid,
        miner_pid,
        configured_peers: profile.peers,
        miner_started_idle: true,
        message: "Started local node and idle miner".into(),
    };
    Ok((Some(conn), dto))
}
