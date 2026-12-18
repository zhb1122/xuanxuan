//! Device discovery and management.

#![allow(dead_code)]
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub address: String,
    pub online: bool,
    pub last_seen: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_address: Option<String>,
}

fn normalize_optional_mac(mac: Option<String>) -> Option<String> {
    mac.and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            let _ = trimmed;
            None
        }
    })
}

impl Device {
    pub fn new(name: &str, address: &str) -> Self {
        Self::with_mac(name, address, None)
    }

    pub fn with_mac(name: &str, address: &str, mac: Option<String>) -> Self {
        Self {
            id: format!("{}@{}", name, address),
            name: name.to_string(),
            address: address.to_string(),
            online: false,
            last_seen: None,
            mac_address: normalize_optional_mac(mac),
        }
    }

    #[allow(dead_code)]
    pub fn discovered(name: &str, address: &str) -> Self {
        Self {
            id: format!("{}@{}", name, address),
            name: name.to_string(),
            address: address.to_string(),
            online: true,
            last_seen: None,
            mac_address: None,
        }
    }
}

/// A list of saved/recent devices, persisted to JSON.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DeviceList {
    pub devices: Vec<Device>,
}

impl DeviceList {
    pub fn add(&mut self, name: &str, address: &str) {
        self.add_with_mac(name, address, None);
    }

    pub fn add_with_mac(&mut self, name: &str, address: &str, mac: Option<String>) {
        let normalized_mac = normalize_optional_mac(mac);
        if let Some(existing) = self.devices.iter_mut().find(|d| d.address == address) {
            if normalized_mac.is_some() {
                existing.mac_address = normalized_mac;
            }
        } else {
            let dev = match normalized_mac {
                Some(m) => Device::with_mac(name, address, Some(m)),
                None => Device::new(name, address),
            };
            self.devices.push(dev);
        }
    }

    #[allow(dead_code)]
    pub fn remove(&mut self, address: &str) {
        self.devices.retain(|d| d.address != address);
    }

    /// Record or promote a successfully connected peer to the front (`index 0`) of recent devices.
    pub fn upsert_recent(&mut self, name: &str, address: &str, seen_epoch_secs: u64) {
        let clean_name = name.trim();
        if let Some(pos) = self.devices.iter().position(|d| d.address == address) {
            let mut dev = self.devices.remove(pos);
            dev.last_seen = Some(seen_epoch_secs);
            if !clean_name.is_empty() && clean_name != address && dev.name == address {
                dev.name = clean_name.to_string();
            }
            self.devices.insert(0, dev);
        } else {
            let label = if clean_name.is_empty() {
                address
            } else {
                clean_name
            };
            let mut dev = Device::new(label, address);
            dev.last_seen = Some(seen_epoch_secs);
            self.devices.insert(0, dev);
            if self.devices.len() > 32 {
                self.devices.truncate(32);
            }
        }
    }

    pub fn save(&self, path: &str) -> Result<(), String> {
        if let Some(parent) = std::path::Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| format!("create directory: {e}"))?;
            }
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("serialize: {e}"))?;
        let temporary = format!("{path}.{}.tmp", uuid::Uuid::new_v4());
        let result = (|| {
            std::fs::write(&temporary, json).map_err(|e| format!("write: {e}"))?;
            std::fs::rename(&temporary, path).map_err(|e| format!("save: {e}"))
        })();
        if result.is_err() { let _ = std::fs::remove_file(&temporary); }
        result?;
        Ok(())
    }

    pub fn load(path: &str) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(data) => serde_json::from_str(&data).map_err(|e| format!("我的设备无法读取：{e}（{path}）")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("我的设备无法读取：{e}（{path}）")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_storage_roundtrip_and_corruption_are_distinct() {
        let dir = std::env::temp_dir().join(format!("remotecraft-devices-{}", uuid::Uuid::new_v4()));
        let path = dir.join("devices.json").to_string_lossy().to_string();
        assert!(DeviceList::load(&path).unwrap().devices.is_empty());
        let mut list = DeviceList::default();
        list.add("工作站 🖥", "[::1]:9001");
        list.add("重复", "[::1]:9001");
        list.save(&path).unwrap();
        let stored = DeviceList::load(&path).unwrap();
        assert_eq!(stored.devices.len(), 1);
        assert_eq!(stored.devices[0].name, "工作站 🖥");
        assert!(!stored.devices[0].online);
        std::fs::write(&path, "broken json").unwrap();
        assert!(DeviceList::load(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "broken json");
        std::fs::remove_dir_all(dir).unwrap();
    }

}
