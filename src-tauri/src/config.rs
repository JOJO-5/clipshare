use serde::{Deserialize, Serialize};
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static CONFIG_LOCK: Mutex<()> = Mutex::new(());
pub(crate) const BYTES_PER_MB: usize = 1024 * 1024;
pub(crate) const DEFAULT_CLIPBOARD_LIMIT: usize = 100 * BYTES_PER_MB;
// Clipboard frames store their payload length as a u32. Settings use whole MB.
pub(crate) const MAX_CLIPBOARD_LIMIT: usize = (u32::MAX as usize / BYTES_PER_MB) * BYTES_PER_MB;

pub(crate) fn clipboard_limit_error(limit: usize) -> String {
    format!("剪贴板内容超过 {} MB 上限，请分批发送或使用文件快传。", limit / BYTES_PER_MB)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub target_ip: String,
    #[serde(default = "default_port")]
    pub target_port: u16,
    #[serde(default = "default_max_file_size")]
    pub max_file_size: u64,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_true")]
    pub wechat_enabled: bool,
    #[serde(default = "default_preview_limit")]
    pub wechat_preview_limit: usize,
    #[serde(default)]
    pub wechat_show_content: bool,
    #[serde(default)]
    pub wechat_session_filter: String,
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    #[serde(default)]
    pub autostart: bool,
    #[serde(default)]
    pub(crate) send_targets: Vec<SavedTarget>,
    #[serde(default)]
    pub(crate) selected_send_targets: Vec<SendTarget>,
    #[serde(default)]
    pub(crate) device_groups: Vec<DeviceGroup>,
    #[serde(default)]
    pub(crate) remote_discovery: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_quick_target: Option<std::net::Ipv4Addr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_quick_source: Option<std::net::Ipv4Addr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_quick_destination: Option<SendTarget>,
    #[serde(default)]
    pub(crate) quick_receiving: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) quick_receive_directory: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) quick_favorites: Vec<SavedTarget>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) quick_auto_senders: Vec<QuickAutoSender>,
    #[serde(default = "default_true")]
    pub(crate) inbox_auto_copy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) inbox_shortcut: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) inbox_pins: Vec<InboxPin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) discovery_id: Option<[u8; 16]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) paired_receivers: Vec<PairedReceiver>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pairing_keys: Vec<PairingKey>,
    #[serde(default = "default_true")]
    pub(crate) resume_connection: bool,
    #[serde(default)]
    pub(crate) resume_push: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct InboxPin {
    pub(crate) id: u64,
    pub(crate) text: String,
    pub(crate) time: String,
    pub(crate) source: Option<IpAddr>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SavedTarget {
    #[serde(flatten)]
    pub target: SendTarget,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub paired: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PairingKey {
    pub id: [u8; 16],
    pub secret: [u8; 32],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct QuickAutoSender {
    pub(crate) key_id: [u8; 16],
    pub(crate) name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PairedReceiver {
    pub target: SendTarget,
    pub device_id: [u8; 16],
    pub key: PairingKey,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DeviceGroup {
    pub name: String,
    pub targets: Vec<SendTarget>,
}

pub const MAX_SEND_TARGETS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SendTarget {
    pub ip: String,
    pub port: u16,
}

impl std::fmt::Display for SendTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.ip.contains(':') {
            write!(formatter, "[{}]:{}", self.ip, self.port)
        } else {
            write!(formatter, "{}:{}", self.ip, self.port)
        }
    }
}

impl SendTarget {
    pub fn normalized(mut self) -> Result<Self, String> {
        let value = self.ip.trim();
        let host = value.strip_prefix('[').and_then(|inner| inner.strip_suffix(']')).unwrap_or(value);
        if self.port == 0 || host.is_empty() || host.len() > 253 {
            return Err("请输入有效的设备地址和端口。".into());
        }
        self.ip = if let Ok(address) = host.parse::<IpAddr>() {
            address.to_string()
        } else if host.bytes().any(|byte| byte.is_ascii_alphabetic())
            && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            host.trim_end_matches('.').to_ascii_lowercase()
        } else {
            return Err("请输入有效的设备 IP 或主机名。".into());
        };
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupConnection {
    Server { port: u16 },
    Receiver { port: u16 },
    Client { ip: String, port: u16 },
    Sender { auto_push: Option<Vec<SendTarget>> },
    Disconnected,
}

fn default_role() -> String {
    "server".to_string()
}
fn default_port() -> u16 {
    9527
}
fn default_max_file_size() -> u64 {
    DEFAULT_CLIPBOARD_LIMIT as u64
}
fn default_language() -> String {
    "zh-CN".to_string()
}
fn default_true() -> bool {
    true
}
fn default_preview_limit() -> usize {
    40
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            role: "server".to_string(),
            port: 9527,
            target_ip: String::new(),
            target_port: 9527,
            max_file_size: default_max_file_size(),
            language: "zh-CN".to_string(),
            wechat_enabled: true,
            wechat_preview_limit: 40,
            wechat_show_content: true,
            wechat_session_filter: String::new(),
            minimize_to_tray: true,
            autostart: false,
            send_targets: Vec::new(),
            selected_send_targets: Vec::new(),
            device_groups: Vec::new(),
            remote_discovery: None,
            last_quick_target: None,
            last_quick_source: None,
            last_quick_destination: None,
            quick_receiving: false,
            quick_receive_directory: None,
            quick_favorites: Vec::new(),
            quick_auto_senders: Vec::new(),
            inbox_auto_copy: true,
            inbox_shortcut: None,
            inbox_pins: Vec::new(),
            discovery_id: None,
            paired_receivers: Vec::new(),
            pairing_keys: Vec::new(),
            resume_connection: true,
            resume_push: false,
        }
    }
}

impl AppConfig {
    pub(crate) fn clipboard_limit(&self) -> Result<usize, String> {
        if self.max_file_size < BYTES_PER_MB as u64
            || self.max_file_size > MAX_CLIPBOARD_LIMIT as u64
            || self.max_file_size % BYTES_PER_MB as u64 != 0
        {
            return Err(format!("剪贴板同步上限必须为 1–{} MB 的整数。更大的文件请使用文件快传。", MAX_CLIPBOARD_LIMIT / BYTES_PER_MB));
        }
        Ok(self.max_file_size as usize)
    }

    pub(crate) fn for_frontend(mut self) -> Self {
        self.discovery_id = None;
        self.paired_receivers.clear();
        self.pairing_keys.clear();
        self.quick_auto_senders.clear();
        self.inbox_pins.clear();
        self
    }

    pub(crate) fn replace_paired_address(&mut self, old: &SendTarget, new: &SendTarget) {
        for target in self.selected_send_targets.iter_mut().chain(
            self.device_groups.iter_mut().flat_map(|group| &mut group.targets),
        ) {
            if target == old {
                *target = new.clone();
            }
        }
        for saved in &mut self.send_targets {
            if saved.target == *old {
                saved.target = new.clone();
            }
        }
        for paired in &mut self.paired_receivers {
            if paired.target == *old {
                paired.target = new.clone();
            }
        }
    }

    pub fn remember_server_connection(&mut self, port: u16) -> Result<(), String> {
        if port == 0 {
            return Err("Server port is invalid".to_string());
        }
        self.role = "server".to_string();
        self.port = port;
        self.resume_connection = true;
        self.resume_push = false;
        Ok(())
    }

    pub fn remember_client_connection(&mut self, ip: &str, port: u16) -> Result<(), String> {
        let ip = ip.trim();
        if ip.is_empty() {
            return Err("Client target IP is empty".to_string());
        }
        if port == 0 {
            return Err("Client target port is invalid".to_string());
        }
        self.role = "client".to_string();
        self.target_ip = ip.to_string();
        self.target_port = port;
        self.resume_connection = true;
        self.resume_push = false;
        Ok(())
    }

    pub fn remember_receiver_connection(&mut self, port: u16) -> Result<(), String> {
        self.remember_server_connection(port)?;
        self.role = "receiver".to_string();
        Ok(())
    }

    pub(crate) fn remembered_send_targets(&self) -> Vec<SendTarget> {
        self.selected_send_targets
            .iter()
            .filter(|target| {
                self.send_targets
                    .iter()
                    .any(|entry| &entry.target == *target)
            })
            .take(MAX_SEND_TARGETS)
            .cloned()
            .collect()
    }

    pub fn startup_connection(&self) -> Result<StartupConnection, String> {
        if !self.resume_connection {
            return Ok(StartupConnection::Disconnected);
        }
        match self.role.as_str() {
            "server" if self.port > 0 => Ok(StartupConnection::Server { port: self.port }),
            "server" => Err("Saved server port is invalid".to_string()),
            "receiver" if self.port > 0 => Ok(StartupConnection::Receiver { port: self.port }),
            "receiver" => Err("Saved receiver port is invalid".to_string()),
            "sender" => Ok(StartupConnection::Sender {
                auto_push: self.resume_push.then(|| self.remembered_send_targets()),
            }),
            "client" => {
                let ip = self.target_ip.trim();
                if ip.is_empty() {
                    return Err("Saved client target IP is empty".to_string());
                }
                if self.target_port == 0 {
                    return Err("Saved client target port is invalid".to_string());
                }
                Ok(StartupConnection::Client {
                    ip: ip.to_string(),
                    port: self.target_port,
                })
            }
            role => Err(format!("Saved connection role is invalid: {role}")),
        }
    }

    pub fn config_dir() -> PathBuf {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".clipshare")
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.json")
    }

    pub fn logs_dir() -> PathBuf {
        Self::config_dir().join("logs")
    }

    pub fn pending_wechat_path() -> PathBuf {
        Self::config_dir().join("wechat-pending.json")
    }

    pub fn load() -> Self {
        let _lock = CONFIG_LOCK.lock().unwrap();
        Self::read_from_disk()
    }

    pub(crate) fn update(
        change: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<Self, String> {
        let _lock = CONFIG_LOCK.lock().unwrap();
        let mut config = Self::read_from_disk();
        change(&mut config)?;
        config.write_to_disk(&Self::config_path())?;
        Ok(config)
    }

    fn read_from_disk() -> Self {
        let mut config: Self = fs::read_to_string(Self::config_path())
            .ok()
            .and_then(|content| serde_json::from_str(&content).ok())
            .unwrap_or_default();
        if config.clipboard_limit().is_err() {
            config.max_file_size = default_max_file_size();
        }
        config
    }

    fn write_to_disk(&self, path: &Path) -> Result<(), String> {
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory).map_err(|e| e.to_string())?;
        }
        let content = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let result = fs::write(&temp, content).and_then(|()| fs::rename(&temp, path));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_limit_preserves_the_default_and_validates_saved_megabytes() {
        let legacy: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.clipboard_limit().unwrap(), DEFAULT_CLIPBOARD_LIMIT);
        let config = AppConfig { max_file_size: (1024 * BYTES_PER_MB) as u64, ..legacy };
        let loaded: AppConfig = serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert_eq!(loaded.clipboard_limit().unwrap(), 1024 * BYTES_PER_MB);
        for invalid in [0, (BYTES_PER_MB + 1) as u64, MAX_CLIPBOARD_LIMIT as u64 + BYTES_PER_MB as u64] {
            assert!(AppConfig { max_file_size: invalid, ..loaded.clone() }.clipboard_limit().is_err());
        }
    }

    #[test]
    fn an_inbox_shortcut_override_survives_a_config_round_trip() {
        let mut config: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.inbox_shortcut, None);
        config.inbox_shortcut = Some("Ctrl+Shift+F8".into());
        let saved = serde_json::to_value(config).unwrap();
        let restored: AppConfig = serde_json::from_value(saved).unwrap();
        assert_eq!(restored.inbox_shortcut.as_deref(), Some("Ctrl+Shift+F8"));
    }

    #[test]
    fn quick_receiving_and_recent_target_persist_and_legacy_configs_default_to_disabled() {
        let mut config: AppConfig = serde_json::from_value(serde_json::json!({
            "role": "receiver", "port": 9527, "target_ip": "", "target_port": 9527
        })).unwrap();
        assert!(!config.quick_receiving);
        assert_eq!(config.last_quick_destination, None);

        config.quick_receiving = true;
        config.last_quick_destination = Some(SendTarget { ip: "192.168.60.42".into(), port: 19753 });
        let restored: AppConfig = serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
        assert!(restored.quick_receiving);
        assert_eq!(restored.last_quick_destination, config.last_quick_destination);
    }

    #[test]
    fn a_paired_address_change_keeps_groups_and_selection_without_exposing_keys() {
        let old = SendTarget { ip: "192.168.1.20".into(), port: 9527 };
        let new = SendTarget { ip: "192.168.1.38".into(), port: 9527 };
        let key = PairingKey { id: [1; 16], secret: [2; 32] };
        let mut config = AppConfig {
            send_targets: vec![SavedTarget { target: old.clone(), name: "Office".into(), paired: true }],
            selected_send_targets: vec![old.clone()],
            device_groups: vec![DeviceGroup { name: "Work".into(), targets: vec![old.clone()] }],
            discovery_id: Some([3; 16]),
            pairing_keys: vec![key.clone()],
            paired_receivers: vec![PairedReceiver { target: old.clone(), device_id: [4; 16], key }],
            ..AppConfig::default()
        };
        config.replace_paired_address(&old, &new);
        assert_eq!(config.remembered_send_targets(), vec![new.clone()]);
        assert_eq!(config.device_groups[0].targets, vec![new.clone()]);
        assert_eq!(config.paired_receivers[0].target, new);
        let public = serde_json::to_value(config.for_frontend()).unwrap();
        assert!(public.get("paired_receivers").is_none());
        assert!(public.get("pairing_keys").is_none());
        assert!(public.get("discovery_id").is_none());
        assert_eq!(public["send_targets"][0]["paired"], true);
    }

    #[test]
    fn sender_restores_only_the_last_selected_saved_devices() {
        let mut config: AppConfig = serde_json::from_str(r#"{
            "role": "sender",
            "send_targets": [{"ip":"192.168.1.20","port":9527}, {"ip":"192.168.1.21","port":9527}],
            "selected_send_targets": [{"ip":"192.168.1.21","port":9527}, {"ip":"192.168.1.22","port":9527}],
            "resume_push": true
        }"#).unwrap();

        let selected = vec![SendTarget {
            ip: "192.168.1.21".into(),
            port: 9527,
        }];
        assert_eq!(
            config.startup_connection().unwrap(),
            StartupConnection::Sender {
                auto_push: Some(selected.clone())
            }
        );

        config.resume_push = false;
        let paused: AppConfig =
            serde_json::from_value(serde_json::to_value(config).unwrap()).unwrap();
        assert_eq!(
            paused.startup_connection().unwrap(),
            StartupConnection::Sender { auto_push: None }
        );
        assert_eq!(paused.remembered_send_targets(), selected);
    }

    #[test]
    fn legacy_sender_config_restores_manual_mode_without_selecting_the_entire_book() {
        let config: AppConfig = serde_json::from_str(
            r#"{"role":"sender","send_targets":[{"ip":"192.168.1.20","port":9527}]}"#,
        )
        .unwrap();
        assert_eq!(
            config.startup_connection().unwrap(),
            StartupConnection::Sender { auto_push: None }
        );
        assert!(config.remembered_send_targets().is_empty());
    }

    #[test]
    fn explicitly_stopped_connection_stays_stopped_and_keeps_its_mode() {
        let mut config = AppConfig::default();
        config.remember_receiver_connection(18789).unwrap();
        config.resume_connection = false;
        let mut saved: AppConfig =
            serde_json::from_value(serde_json::to_value(config).unwrap()).unwrap();
        assert_eq!(saved.role, "receiver");
        assert_eq!(saved.port, 18789);
        assert_eq!(
            saved.startup_connection().unwrap(),
            StartupConnection::Disconnected
        );

        saved.remember_receiver_connection(18789).unwrap();
        assert_eq!(
            saved.startup_connection().unwrap(),
            StartupConnection::Receiver { port: 18789 }
        );
    }

    #[test]
    fn config_write_replaces_saved_preferences_without_leaving_a_partial_file() {
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("clipshare-config-test-{suffix}"));
        let path = directory.join("config.json");
        let mut config = AppConfig::default();
        config.write_to_disk(&path).unwrap();
        config.remember_receiver_connection(18789).unwrap();
        config.write_to_disk(&path).unwrap();

        let saved: AppConfig = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved.startup_connection().unwrap(),
            StartupConnection::Receiver { port: 18789 }
        );
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        fs::remove_file(path).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn legacy_saved_send_addresses_load_and_keep_optional_device_names() {
        let mut config: AppConfig = serde_json::from_str(
            r#"{"send_targets":[{"ip":"192.168.1.20","port":9527}]}"#,
        ).unwrap();
        assert_eq!(config.send_targets[0].target.ip, "192.168.1.20");
        assert!(config.send_targets[0].name.is_empty());
        config.send_targets[0].name = "Office PC".into();
        let saved = serde_json::to_value(config).unwrap();
        assert_eq!(saved["send_targets"][0]["name"], "Office PC");
        assert_eq!(saved["send_targets"][0]["port"], 9527);
    }

    #[test]
    fn legacy_config_gets_wechat_defaults() {
        let config: AppConfig = serde_json::from_str(
            r#"{"role":"server","port":9527,"target_ip":"","target_port":9527,"max_file_size":104857600,"language":"zh-CN"}"#,
        )
        .unwrap();

        assert!(config.wechat_enabled);
        assert_eq!(config.wechat_preview_limit, 40);
        assert!(!config.wechat_show_content);
        assert!(config.wechat_session_filter.is_empty());
        assert!(config.minimize_to_tray);
        assert!(!config.autostart);
    }

    #[test]
    fn default_config_persists_tray_and_autostart_preferences() {
        let value = serde_json::to_value(AppConfig::default()).unwrap();

        assert_eq!(
            value.get("minimize_to_tray").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(
            value.get("autostart").and_then(|v| v.as_bool()),
            Some(false)
        );
    }

    #[test]
    fn partial_config_uses_connection_defaults() {
        let config: AppConfig = serde_json::from_str(
            r#"{"role":"client","target_ip":"192.168.1.20","target_port":9527}"#,
        )
        .unwrap();

        assert_eq!(config.port, 9527);
        assert_eq!(config.max_file_size, 104857600);
        assert_eq!(config.language, "zh-CN");
    }

    #[test]
    fn saved_server_config_restores_listening_on_startup() {
        let config = AppConfig {
            role: "server".to_string(),
            port: 18789,
            ..AppConfig::default()
        };

        assert_eq!(
            config.startup_connection().unwrap(),
            StartupConnection::Server { port: 18789 }
        );
    }

    #[test]
    fn saved_client_config_restores_target_on_startup() {
        let config = AppConfig {
            role: "client".to_string(),
            target_ip: " 192.168.1.20 ".to_string(),
            target_port: 18789,
            ..AppConfig::default()
        };

        assert_eq!(
            config.startup_connection().unwrap(),
            StartupConnection::Client {
                ip: "192.168.1.20".to_string(),
                port: 18789,
            }
        );
    }

    #[test]
    fn saved_receiver_config_restores_receive_only_on_startup() {
        let mut config = AppConfig::default();
        config.remember_receiver_connection(18789).unwrap();
        let saved: AppConfig = serde_json::from_value(serde_json::to_value(config).unwrap()).unwrap();
        assert_eq!(saved.startup_connection().unwrap(), StartupConnection::Receiver { port: 18789 });
    }

    #[test]
    fn client_startup_rejects_an_empty_saved_target() {
        let config = AppConfig {
            role: "client".to_string(),
            target_ip: "   ".to_string(),
            ..AppConfig::default()
        };

        assert_eq!(
            config.startup_connection().unwrap_err(),
            "Saved client target IP is empty"
        );
    }

    #[test]
    fn manual_client_connection_becomes_the_next_startup_target() {
        let mut config = AppConfig::default();

        config
            .remember_client_connection(" 10.0.0.8 ", 18789)
            .unwrap();

        assert_eq!(config.role, "client");
        assert_eq!(config.target_ip, "10.0.0.8");
        assert_eq!(config.target_port, 18789);
        assert_eq!(
            config.startup_connection().unwrap(),
            StartupConnection::Client {
                ip: "10.0.0.8".to_string(),
                port: 18789,
            }
        );
    }

    #[test]
    fn manual_server_start_becomes_the_next_startup_listener() {
        let mut config = AppConfig::default();

        config.remember_server_connection(18789).unwrap();

        assert_eq!(config.role, "server");
        assert_eq!(config.port, 18789);
    }
}
