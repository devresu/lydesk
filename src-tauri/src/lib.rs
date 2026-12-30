mod capture;
mod clipboard;
mod config;
mod curtain;
mod h264;
mod host;
mod input;
#[cfg(test)]
mod integration_tests;
mod local_stream;
mod memory;
mod nostr_dir;
mod p2p;
mod updater;
mod upnp;
mod viewer;

use config::{received_files_dir, screenshots_dir, AppConfig, PublicConfig};
use host::{ApprovalDecision, HostRuntime, HostStatusDto};
use local_stream::LocalStreamServer;
use memory::{query_memory_stats, trim_tree_working_set, MemoryStatsDto};
use lydesk_core::discovery::{DiscoveredPeer, PeerRegistry};
use lydesk_core::relay_proto::{read_ctrl, write_ctrl, RelayMessage};
use lydesk_core::DEFAULT_RELAY_PORT;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::net::TcpStream;
use tokio::sync::RwLock;
use updater::UpdateInfoDto;
use viewer::ViewerRuntime;

struct AppState {
    config: Arc<RwLock<AppConfig>>,
    peers: PeerRegistry,
    host: Arc<HostRuntime>,
    viewer: Arc<ViewerRuntime>,
}

#[derive(Debug, Serialize)]
struct BootstrapDto {
    config: PublicConfig,
    host_status: HostStatusDto,
    stream_port: u16,
    stream_token: String,
    nearby_peers: Vec<DiscoveredPeer>,
}

#[derive(Debug, Deserialize)]
struct SettingsPatch {
    device_name: Option<String>,
    require_approval: Option<bool>,
    default_allow_control: Option<bool>,
    default_allow_clipboard: Option<bool>,
    default_allow_files: Option<bool>,
    relay_server: Option<String>,
    relay_key: Option<String>,
    enable_upnp: Option<bool>,
    theme: Option<String>,
    reduced_motion: Option<bool>,
    default_preset: Option<String>,
    default_fps: Option<u8>,
    resolution_cap: Option<u16>,
    capture_mode: Option<String>,
    preferred_codec: Option<String>,
    low_ram_mode: Option<bool>,
    adaptive_quality: Option<bool>,
    show_remote_cursor: Option<bool>,
    auto_check_updates: Option<bool>,
    /// `Some("")` clears the passcode, `Some("pw")` sets it, `None` leaves unchanged.
    passcode: Option<String>,
}

#[derive(Debug, Serialize)]
struct RelayTestResult {
    ok: bool,
    rtt_ms: Option<f32>,
    error: Option<String>,
}

#[tauri::command]
async fn get_bootstrap(state: State<'_, AppState>) -> Result<BootstrapDto, String> {
    let config = PublicConfig::from(&*state.config.read().await);
    let host_status = state.host.status().await;
    let (stream_port, stream_token) = state.viewer.stream_info();
    let nearby_peers = state.peers.list(Some(&host_status.code));
    Ok(BootstrapDto {
        config,
        host_status,
        stream_port,
        stream_token,
        nearby_peers,
    })
}

#[tauri::command]
async fn get_nearby_peers(state: State<'_, AppState>) -> Result<Vec<DiscoveredPeer>, String> {
    let my_code = state.host.current_code().await;
    Ok(state.peers.list(Some(&my_code)))
}

#[tauri::command]
async fn rotate_code(state: State<'_, AppState>) -> Result<String, String> {
    Ok(state.host.rotate_code().await)
}

#[tauri::command]
async fn respond_approval(
    state: State<'_, AppState>,
    request_id: u64,
    accept: bool,
    allow_control: bool,
) -> Result<(), String> {
    let decision = if accept {
        ApprovalDecision::Accept { allow_control }
    } else {
        ApprovalDecision::Decline
    };
    state.host.respond_approval(request_id, decision).await
}

#[tauri::command]
async fn host_disconnect(state: State<'_, AppState>) -> Result<(), String> {
    state.host.disconnect_active().await;
    Ok(())
}

#[tauri::command]
async fn host_set_curtain(state: State<'_, AppState>, enabled: bool) -> Result<(), String> {
    state.host.set_host_curtain(enabled).await;
    Ok(())
}

#[tauri::command]
async fn host_update_permissions(
    state: State<'_, AppState>,
    allow_control: bool,
    allow_clipboard: bool,
    allow_files: bool,
) -> Result<(), String> {
    state
        .host
        .update_active_permissions(allow_control, allow_clipboard, allow_files)
        .await;
    Ok(())
}

#[tauri::command]
async fn save_settings(
    state: State<'_, AppState>,
    patch: SettingsPatch,
) -> Result<PublicConfig, String> {
    let mut relay_changed = false;
    let mut upnp_changed = false;
    let public = {
        let mut cfg = state.config.write().await;
        if let Some(name) = patch.device_name {
            let trimmed = name.trim();
            if !trimmed.is_empty() && trimmed != cfg.device_name {
                cfg.device_name = trimmed.chars().take(48).collect();
                relay_changed = true;
            }
        }
        if let Some(v) = patch.require_approval {
            cfg.require_approval = v;
        }
        if let Some(v) = patch.default_allow_control {
            cfg.default_allow_control = v;
        }
        if let Some(v) = patch.default_allow_clipboard {
            cfg.default_allow_clipboard = v;
        }
        if let Some(v) = patch.default_allow_files {
            cfg.default_allow_files = v;
        }
        if let Some(v) = patch.relay_server {
            let cleaned = v.trim().to_string();
            if cleaned != cfg.relay_server {
                cfg.relay_server = cleaned;
                relay_changed = true;
            }
        }
        if let Some(v) = patch.relay_key {
            let cleaned = v.trim().to_string();
            if cleaned != cfg.relay_key {
                cfg.relay_key = cleaned;
                relay_changed = true;
            }
        }
        if let Some(v) = patch.enable_upnp {
            if v != cfg.enable_upnp {
                cfg.enable_upnp = v;
                upnp_changed = true;
            }
        }
        if let Some(v) = patch.theme {
            if v == "dark" || v == "light" {
                cfg.theme = v;
            }
        }
        if let Some(v) = patch.reduced_motion {
            cfg.reduced_motion = v;
        }
        if let Some(v) = patch.default_preset {
            if matches!(
                v.as_str(),
                "fastest" | "fast" | "balanced" | "high_quality" | "ultra" | "low_latency" | "bandwidth"
            ) {
                cfg.default_preset = lydesk_core::QualityPreset::parse_str(&v)
                    .as_config_str()
                    .to_string();
            }
        }
        if let Some(v) = patch.default_fps {
            if matches!(v, 0 | 30 | 60 | 90 | 120 | 144 | 240) {
                cfg.default_fps = v;
            }
        }
        if let Some(v) = patch.resolution_cap {
            if matches!(v, 0 | 1920 | 1600 | 1280 | 960) {
                cfg.resolution_cap = v;
            }
        }
        if let Some(v) = patch.capture_mode {
            if matches!(v.as_str(), "auto" | "gdi") {
                cfg.capture_mode = v;
            }
        }
        if let Some(v) = patch.preferred_codec {
            if matches!(v.as_str(), "auto" | "lyd1") {
                cfg.preferred_codec = v;
            }
        }
        if let Some(v) = patch.low_ram_mode {
            cfg.low_ram_mode = v;
        }
        if let Some(v) = patch.adaptive_quality {
            cfg.adaptive_quality = v;
        }
        if let Some(v) = patch.show_remote_cursor {
            cfg.show_remote_cursor = v;
        }
        if let Some(v) = patch.auto_check_updates {
            cfg.auto_check_updates = v;
        }
        if let Some(pw) = patch.passcode {
            if pw.trim().is_empty() {
                cfg.set_passcode(None);
            } else {
                cfg.set_passcode(Some(&pw));
            }
        }
        cfg.save()?;
        PublicConfig::from(&*cfg)
    };

    if relay_changed {
        state.host.notify_config_changed();
    }
    if upnp_changed {
        let host = state.host.clone();
        tauri::async_runtime::spawn(async move {
            host.try_upnp_map().await;
        });
    }
    state.host.emit_status().await;
    Ok(public)
}

#[tauri::command]
async fn refresh_stun(state: State<'_, AppState>) -> Result<Option<String>, String> {
    Ok(state.host.refresh_stun().await)
}

#[tauri::command]
async fn test_relay(addr: String) -> Result<RelayTestResult, String> {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return Ok(RelayTestResult {
            ok: false,
            rtt_ms: None,
            error: Some("Enter a relay server address first".into()),
        });
    }
    let target = if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{trimmed}:{DEFAULT_RELAY_PORT}")
    };
    let t0 = Instant::now();
    let stream_res = tokio::time::timeout(Duration::from_secs(4), TcpStream::connect(&target)).await;
    let mut stream = match stream_res {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            return Ok(RelayTestResult {
                ok: false,
                rtt_ms: None,
                error: Some(format!("Connection failed: {e}")),
            })
        }
        Err(_) => {
            return Ok(RelayTestResult {
                ok: false,
                rtt_ms: None,
                error: Some("Connection timed out".into()),
            })
        }
    };
    let _ = stream.set_nodelay(true);
    if let Err(e) = write_ctrl(&mut stream, &RelayMessage::Ping).await {
        return Ok(RelayTestResult {
            ok: false,
            rtt_ms: None,
            error: Some(format!("Ping failed: {e}")),
        });
    }
    match tokio::time::timeout(Duration::from_secs(4), read_ctrl(&mut stream)).await {
        Ok(Ok(RelayMessage::Pong)) => Ok(RelayTestResult {
            ok: true,
            rtt_ms: Some(t0.elapsed().as_secs_f32() * 1000.0),
            error: None,
        }),
        Ok(Ok(_)) => Ok(RelayTestResult {
            ok: false,
            rtt_ms: None,
            error: Some("Unexpected response from server".into()),
        }),
        Ok(Err(e)) => Ok(RelayTestResult {
            ok: false,
            rtt_ms: None,
            error: Some(format!("Relay read error: {e}")),
        }),
        Err(_) => Ok(RelayTestResult {
            ok: false,
            rtt_ms: None,
            error: Some("Relay pong timed out".into()),
        }),
    }
}

#[tauri::command]
async fn remove_recent(state: State<'_, AppState>, target: String) -> Result<PublicConfig, String> {
    let mut cfg = state.config.write().await;
    cfg.recent_connections
        .retain(|r| !r.target.eq_ignore_ascii_case(&target));
    cfg.save()?;
    Ok(PublicConfig::from(&*cfg))
}

#[tauri::command]
async fn connect_remote(
    state: State<'_, AppState>,
    target: String,
    passcode: Option<String>,
    direct_code_fallback: Option<String>,
    view_only: bool,
    supports_h264: Option<bool>,
) -> Result<(), String> {
    state
        .viewer
        .connect(
            target,
            passcode,
            direct_code_fallback,
            view_only,
            supports_h264.unwrap_or(true),
        )
        .await
}

#[tauri::command]
async fn disconnect_remote(state: State<'_, AppState>) -> Result<(), String> {
    state.viewer.disconnect().await;
    Ok(())
}

#[tauri::command]
async fn select_monitor(state: State<'_, AppState>, index: u16) -> Result<(), String> {
    state.viewer.select_monitor(index).await
}

#[tauri::command]
async fn set_quality(
    state: State<'_, AppState>,
    preset: String,
    target_fps: u8,
    max_width: u16,
) -> Result<(), String> {
    state.viewer.set_quality(preset, target_fps, max_width).await
}

#[tauri::command]
async fn request_keyframe(state: State<'_, AppState>) -> Result<(), String> {
    state.viewer.request_keyframe().await
}

#[tauri::command]
async fn set_privacy_curtain(state: State<'_, AppState>, enabled: bool) -> Result<(), String> {
    state.viewer.set_privacy_curtain(enabled).await
}

#[tauri::command]
async fn save_screenshot(png_bytes: Vec<u8>) -> Result<String, String> {
    if png_bytes.is_empty() || png_bytes.len() > 25 * 1024 * 1024 {
        return Err("Invalid screenshot payload".into());
    }
    let dir = screenshots_dir();
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("lydesk-{ts}.png"));
    tokio::fs::write(&path, png_bytes)
        .await
        .map_err(|e| format!("Failed to save screenshot: {e}"))?;
    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
async fn send_shortcut(state: State<'_, AppState>, shortcut: String) -> Result<(), String> {
    state.viewer.send_shortcut(shortcut).await
}

#[tauri::command]
async fn send_file(state: State<'_, AppState>, file_path: String) -> Result<(), String> {
    state.viewer.send_file(file_path).await
}

#[tauri::command]
async fn get_memory_stats() -> Result<MemoryStatsDto, String> {
    tokio::task::spawn_blocking(query_memory_stats)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn trim_memory() -> Result<MemoryStatsDto, String> {
    tokio::task::spawn_blocking(|| {
        trim_tree_working_set();
        std::thread::sleep(std::time::Duration::from_millis(80));
        query_memory_stats()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn check_for_updates() -> Result<UpdateInfoDto, String> {
    updater::check_for_updates().await
}

#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    updater::download_and_install_update(app).await
}

#[tauri::command]
async fn open_release_page(url: String) -> Result<(), String> {
    updater::open_release_page(&url)
}

#[tauri::command]
async fn open_received_folder() -> Result<(), String> {
    let dir = received_files_dir();
    #[cfg(windows)]
    {
        std::process::Command::new("explorer")
            .arg(&dir)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            updater::cleanup_stale_update_files();
            let handle = app.handle().clone();
            let config = Arc::new(RwLock::new(AppConfig::load()));
            let peers = PeerRegistry::default();

            let local_stream = tauri::async_runtime::block_on(LocalStreamServer::start())
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;

            let host = HostRuntime::new(handle.clone(), config.clone(), peers.clone());
            let viewer = ViewerRuntime::new(
                handle.clone(),
                config.clone(),
                peers.clone(),
                local_stream,
                host.clone(),
            );

            // Auto-start the built-in host server on launch so the user gets a live 5-char code immediately.
            let host_boot = host.clone();
            let auto_start = tauri::async_runtime::block_on(async {
                config.read().await.auto_start_host
            });
            let low_ram = tauri::async_runtime::block_on(async {
                config.read().await.low_ram_mode
            });
            if auto_start {
                tauri::async_runtime::spawn(async move {
                    host_boot.start().await;
                });
            }
            if low_ram {
                // Gently trim startup working set after initial UI paint
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    let _ = tokio::task::spawn_blocking(trim_tree_working_set).await;
                });
            }

            // Quietly check GitHub latest release on launch (never auto-installs; prompts user!)
            let check_updates_on_boot = tauri::async_runtime::block_on(async {
                config.read().await.auto_check_updates
            });
            if check_updates_on_boot {
                let upd_handle = handle.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(2500)).await;
                    match updater::check_for_updates().await {
                        Ok(info) if info.update_available => {
                            let _ = upd_handle.emit("update-available", info);
                        }
                        Ok(_) => {}
                        Err(e) => {
                            tracing::debug!("Auto-update check skipped: {e}");
                        }
                    }
                });
            }

            app.manage(AppState {
                config,
                peers,
                host,
                viewer,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            get_nearby_peers,
            rotate_code,
            respond_approval,
            host_disconnect,
            host_set_curtain,
            host_update_permissions,
            save_settings,
            refresh_stun,
            test_relay,
            remove_recent,
            connect_remote,
            disconnect_remote,
            select_monitor,
            set_quality,
            request_keyframe,
            set_privacy_curtain,
            save_screenshot,
            send_shortcut,
            send_file,
            get_memory_stats,
            trim_memory,
            check_for_updates,
            install_update,
            open_release_page,
            open_received_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running LyDesk");
}
