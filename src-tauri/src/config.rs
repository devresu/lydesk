use lydesk_core::{hash_passcode, DEFAULT_HOST_PORT};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentConnection {
    pub target: String,
    pub label: String,
    pub code: Option<String>,
    pub last_connected_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub device_name: String,
    pub host_port: u16,
    pub auto_start_host: bool,
    pub require_approval: bool,
    pub default_allow_control: bool,
    pub default_allow_clipboard: bool,
    pub default_allow_files: bool,
    pub passcode_salt_hex: Option<String>,
    pub passcode_hash_hex: Option<String>,
    pub relay_server: String,
    #[serde(default)]
    pub relay_key: String,
    pub enable_upnp: bool,
    pub theme: String,
    pub reduced_motion: bool,
    #[serde(default = "default_preset")]
    pub default_preset: String,
    #[serde(default = "default_fps")]
    pub default_fps: u8,
    #[serde(default = "default_res_cap")]
    pub resolution_cap: u16,
    #[serde(default = "default_capture_mode")]
    pub capture_mode: String,
    #[serde(default = "default_preferred_codec")]
    pub preferred_codec: String,
    #[serde(default)]
    pub low_ram_mode: bool,
    #[serde(default = "default_true")]
    pub adaptive_quality: bool,
    #[serde(default = "default_true")]
    pub show_remote_cursor: bool,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    pub recent_connections: Vec<RecentConnection>,
}

fn default_preset() -> String {
    "fast".to_string()
}
fn default_fps() -> u8 {
    0
}
fn default_res_cap() -> u16 {
    0
}
fn default_capture_mode() -> String {
    "auto".to_string()
}
fn default_preferred_codec() -> String {
    "auto".to_string()
}
fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            device_name: default_device_name(),
            host_port: DEFAULT_HOST_PORT,
            auto_start_host: true,
            require_approval: true,
            default_allow_control: true,
            default_allow_clipboard: true,
            default_allow_files: true,
            passcode_salt_hex: None,
            passcode_hash_hex: None,
            relay_server: option_env!("LYDESK_DEFAULT_RELAY")
                .unwrap_or("")
                .to_string(),
            relay_key: String::new(),
            enable_upnp: false,
            theme: "dark".to_string(),
            reduced_motion: false,
            default_preset: default_preset(),
            default_fps: default_fps(),
            resolution_cap: default_res_cap(),
            capture_mode: default_capture_mode(),
            preferred_codec: default_preferred_codec(),
            low_ram_mode: false,
            adaptive_quality: true,
            show_remote_cursor: true,
            auto_check_updates: true,
            recent_connections: Vec::new(),
        }
    }
}

pub fn default_device_name() -> String {
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(name) = std::env::var("HOSTNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "LyDesk-PC".to_string()
}

pub fn data_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("LyDesk");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn received_files_dir() -> PathBuf {
    let base = dirs::download_dir().unwrap_or_else(data_dir);
    let dir = base.join("LyDesk Received");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn screenshots_dir() -> PathBuf {
    let base = dirs::picture_dir()
        .or_else(dirs::download_dir)
        .unwrap_or_else(data_dir);
    let dir = base.join("LyDesk Screenshots");
    let _ = fs::create_dir_all(&dir);
    dir
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            let cfg = Self::default();
            let _ = cfg.save();
            return cfg;
        };
        let mut cfg: Self = serde_json::from_str(&raw).unwrap_or_else(|_| Self::default());
        // Seamlessly migrate v1/v2/v3.0 preset identifiers to the 4 v3.1 plans
        cfg.default_preset = lydesk_core::QualityPreset::parse_str(&cfg.default_preset)
            .as_config_str()
            .to_string();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let path = config_path();
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&path, json).map_err(|e| format!("Failed to save config: {e}"))
    }

    pub fn has_passcode(&self) -> bool {
        self.passcode_auth().is_some()
    }

    pub fn passcode_auth(&self) -> Option<([u8; 16], [u8; 32])> {
        let salt_bytes = hex::decode(self.passcode_salt_hex.as_deref()?).ok()?;
        let hash_bytes = hex::decode(self.passcode_hash_hex.as_deref()?).ok()?;
        if salt_bytes.len() != 16 || hash_bytes.len() != 32 {
            return None;
        }
        let mut salt = [0u8; 16];
        let mut hash = [0u8; 32];
        salt.copy_from_slice(&salt_bytes);
        hash.copy_from_slice(&hash_bytes);
        Some((salt, hash))
    }

    pub fn set_passcode(&mut self, passcode: Option<&str>) {
        match passcode.map(str::trim).filter(|s| !s.is_empty()) {
            Some(pw) => {
                let mut salt = [0u8; 16];
                OsRng.fill_bytes(&mut salt);
                let hash = hash_passcode(pw, &salt);
                self.passcode_salt_hex = Some(hex::encode(salt));
                self.passcode_hash_hex = Some(hex::encode(hash));
            }
            None => {
                self.passcode_salt_hex = None;
                self.passcode_hash_hex = None;
            }
        }
    }

    pub fn push_recent(&mut self, target: String, label: String, code: Option<String>) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.recent_connections
            .retain(|r| !r.target.eq_ignore_ascii_case(&target));
        self.recent_connections.insert(
            0,
            RecentConnection {
                target,
                label,
                code,
                last_connected_ms: now_ms,
            },
        );
        self.recent_connections.truncate(12);
    }
}

/// Public DTO sent to the UI (excludes passcode hash/salt).
#[derive(Debug, Clone, Serialize)]
pub struct PublicConfig {
    pub device_name: String,
    pub host_port: u16,
    pub auto_start_host: bool,
    pub require_approval: bool,
    pub default_allow_control: bool,
    pub default_allow_clipboard: bool,
    pub default_allow_files: bool,
    pub has_passcode: bool,
    pub relay_server: String,
    pub relay_key: String,
    pub enable_upnp: bool,
    pub theme: String,
    pub reduced_motion: bool,
    pub default_preset: String,
    pub default_fps: u8,
    pub resolution_cap: u16,
    pub capture_mode: String,
    pub preferred_codec: String,
    pub low_ram_mode: bool,
    pub adaptive_quality: bool,
    pub show_remote_cursor: bool,
    pub auto_check_updates: bool,
    pub recent_connections: Vec<RecentConnection>,
}

impl From<&AppConfig> for PublicConfig {
    fn from(c: &AppConfig) -> Self {
        Self {
            device_name: c.device_name.clone(),
            host_port: c.host_port,
            auto_start_host: c.auto_start_host,
            require_approval: c.require_approval,
            default_allow_control: c.default_allow_control,
            default_allow_clipboard: c.default_allow_clipboard,
            default_allow_files: c.default_allow_files,
            has_passcode: c.has_passcode(),
            relay_server: c.relay_server.clone(),
            relay_key: c.relay_key.clone(),
            enable_upnp: c.enable_upnp,
            theme: c.theme.clone(),
            reduced_motion: c.reduced_motion,
            default_preset: c.default_preset.clone(),
            default_fps: c.default_fps,
            resolution_cap: c.resolution_cap,
            capture_mode: c.capture_mode.clone(),
            preferred_codec: c.preferred_codec.clone(),
            low_ram_mode: c.low_ram_mode,
            adaptive_quality: c.adaptive_quality,
            show_remote_cursor: c.show_remote_cursor,
            auto_check_updates: c.auto_check_updates,
            recent_connections: c.recent_connections.clone(),
        }
    }
}
