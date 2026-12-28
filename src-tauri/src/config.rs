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
    pub enable_upnp: bool,
    pub theme: String,
    pub reduced_motion: bool,
    pub recent_connections: Vec<RecentConnection>,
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
            relay_server: String::new(),
            enable_upnp: false,
            theme: "dark".to_string(),
            reduced_motion: false,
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

impl AppConfig {
    pub fn load() -> Self {
        let path = config_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            let cfg = Self::default();
            let _ = cfg.save();
            return cfg;
        };
        serde_json::from_str(&raw).unwrap_or_else(|_| Self::default())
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
    pub enable_upnp: bool,
    pub theme: String,
    pub reduced_motion: bool,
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
            enable_upnp: c.enable_upnp,
            theme: c.theme.clone(),
            reduced_motion: c.reduced_motion,
            recent_connections: c.recent_connections.clone(),
        }
    }
}
