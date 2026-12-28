use serde::Serialize;

pub const MEMORY_BUDGET_MB: f32 = 120.0;

#[derive(Debug, Clone, Serialize)]
pub struct MemoryStatsDto {
    pub rust_ws_mb: f32,
    pub rust_private_mb: f32,
    pub webview_ws_mb: f32,
    pub webview_private_mb: f32,
    pub total_ws_mb: f32,
    pub total_private_mb: f32,
    pub process_count: u32,
    pub budget_mb: f32,
}

#[cfg(windows)]
mod win_mem {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::mem::{size_of, zeroed};
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::ProcessStatus::{
        EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_VM_READ,
    };

    fn collect_tree_pids(root: u32) -> Vec<u32> {
        let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return vec![root];
            };
            let mut entry: PROCESSENTRY32W = zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    children_map
                        .entry(entry.th32ParentProcessID)
                        .or_default()
                        .push(entry.th32ProcessID);
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }

        let mut seen = HashSet::new();
        let mut stack = vec![root];
        let mut out = Vec::new();
        while let Some(pid) = stack.pop() {
            if !seen.insert(pid) {
                continue;
            }
            out.push(pid);
            if let Some(kids) = children_map.get(&pid) {
                for &k in kids {
                    stack.push(k);
                }
            }
        }
        out
    }

    fn read_mem(pid: u32) -> Option<(f32, f32)> {
        unsafe {
            let handle: HANDLE =
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, false, pid)
                    .ok()?;
            let mut counters: PROCESS_MEMORY_COUNTERS_EX = zeroed();
            counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            let ok = GetProcessMemoryInfo(
                handle,
                &mut counters as *mut _ as *mut _,
                size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            )
            .is_ok();
            let _ = CloseHandle(handle);
            if !ok {
                return None;
            }
            let ws = counters.WorkingSetSize as f32 / (1024.0 * 1024.0);
            let priv_mb = counters.PrivateUsage as f32 / (1024.0 * 1024.0);
            Some((ws, priv_mb))
        }
    }

    pub fn query_memory_stats() -> MemoryStatsDto {
        let self_pid = std::process::id();
        let pids = collect_tree_pids(self_pid);
        let mut rust_ws = 0.0f32;
        let mut rust_priv = 0.0f32;
        let mut wv_ws = 0.0f32;
        let mut wv_priv = 0.0f32;
        let mut count = 0u32;

        for pid in pids {
            if let Some((ws, priv_mb)) = read_mem(pid) {
                count += 1;
                if pid == self_pid {
                    rust_ws += ws;
                    rust_priv += priv_mb;
                } else {
                    wv_ws += ws;
                    wv_priv += priv_mb;
                }
            }
        }

        MemoryStatsDto {
            rust_ws_mb: rust_ws,
            rust_private_mb: rust_priv,
            webview_ws_mb: wv_ws,
            webview_private_mb: wv_priv,
            total_ws_mb: rust_ws + wv_ws,
            total_private_mb: rust_priv + wv_priv,
            process_count: count,
            budget_mb: MEMORY_BUDGET_MB,
        }
    }

    pub fn trim_tree_working_set() {
        let pids = collect_tree_pids(std::process::id());
        unsafe {
            for pid in pids {
                if let Ok(h) = OpenProcess(
                    PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
                    false,
                    pid,
                ) {
                    let _ = EmptyWorkingSet(h);
                    let _ = CloseHandle(h);
                }
            }
        }
    }
}

#[cfg(windows)]
pub use win_mem::{query_memory_stats, trim_tree_working_set};

#[cfg(not(windows))]
pub fn query_memory_stats() -> MemoryStatsDto {
    MemoryStatsDto {
        rust_ws_mb: 0.0,
        rust_private_mb: 0.0,
        webview_ws_mb: 0.0,
        webview_private_mb: 0.0,
        total_ws_mb: 0.0,
        total_private_mb: 0.0,
        process_count: 1,
        budget_mb: MEMORY_BUDGET_MB,
    }
}

#[cfg(not(windows))]
pub fn trim_tree_working_set() {}
