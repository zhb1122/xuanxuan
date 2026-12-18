//! Background GitHub release updater for the GUI.

use remotecraft_cloud::update::{download_installer, check_latest_update, UpdateInfo};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Downloading(UpdateInfo),
    Installing,
    Error(String),
}

#[derive(Clone)]
pub struct Updater {
    status: Arc<Mutex<UpdateStatus>>,
}

impl Default for Updater {
    fn default() -> Self {
        Self::new()
    }
}

impl Updater {
    pub fn new() -> Self {
        Self {
            status: Arc::new(Mutex::new(UpdateStatus::Idle)),
        }
    }

    pub fn status(&self) -> UpdateStatus {
        self.status.lock().map(|g| g.clone()).unwrap_or(UpdateStatus::Idle)
    }

    fn set(&self, value: UpdateStatus) {
        if let Ok(mut g) = self.status.lock() {
            *g = value;
        }
    }

    /// Start a background check for a newer GitHub release.
    pub fn start_check(&self, current_version: &'static str) {
        {
            let Ok(mut g) = self.status.lock() else { return };
            if matches!(*g, UpdateStatus::Checking | UpdateStatus::Downloading(_) | UpdateStatus::Installing) {
                return;
            }
            *g = UpdateStatus::Checking;
        }
        let status = self.status.clone();
        std::thread::spawn(move || {
            let result = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt.block_on(check_latest_update(current_version)),
                Err(_) => Err("更新检查初始化失败".to_string()),
            };
            if let Ok(mut g) = status.lock() {
                *g = match result {
                    Ok(Some(info)) => UpdateStatus::Available(info),
                    Ok(None) => UpdateStatus::UpToDate,
                    Err(error) => UpdateStatus::Error(error),
                };
            }
        });
    }

    /// Download the installer in the background, run it silently, then exit this process.
    pub fn start_install(&self, info: UpdateInfo) {
        {
            let Ok(mut g) = self.status.lock() else { return };
            if matches!(*g, UpdateStatus::Downloading(_) | UpdateStatus::Installing) {
                return;
            }
            *g = UpdateStatus::Downloading(info.clone());
        }
        let status = self.status.clone();
        std::thread::spawn(move || {
            let dest = std::env::temp_dir().join(format!("XuanXuan-Setup-{}.exe", info.version));
            let result = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt.block_on(download_installer(&info, &dest)),
                Err(_) => Err("更新下载初始化失败".to_string()),
            };
            if let Err(error) = result {
                if let Ok(mut g) = status.lock() {
                    *g = UpdateStatus::Error(error);
                }
                return;
            }
            match std::process::Command::new(&dest)
                .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS"])
                .spawn()
            {
                Ok(_) => {
                    if let Ok(mut g) = status.lock() {
                        *g = UpdateStatus::Installing;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(600));
                    std::process::exit(0);
                }
                Err(error) => {
                    if let Ok(mut g) = status.lock() {
                        *g = UpdateStatus::Error(format!("启动更新安装包失败：{error}"));
                    }
                }
            }
        });
    }
}
