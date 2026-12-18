//! Open-source UI localization (简体中文 / English / 日本語) and persisted UI preferences.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiLanguage {
    #[default]
    ZhCn,
    EnUs,
    JaJp,
}

impl UiLanguage {
    #[cfg(test)]
    pub const ALL: [Self; 3] = [Self::ZhCn, Self::EnUs, Self::JaJp];
    pub const SEGMENT_LABELS: [&'static str; 2] = ["简体中文", "English"];

    pub const fn index(self) -> usize {
        match self {
            Self::ZhCn => 0,
            Self::EnUs => 1,
            Self::JaJp => 2,
        }
    }

    pub fn from_env_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh_cn" | "zh-cn" | "cn" => Some(Self::ZhCn),
            "en" | "en_us" | "en-us" | "us" => Some(Self::EnUs),
            "ja" | "ja_jp" | "ja-jp" | "jp" => Some(Self::JaJp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearancePref {
    #[default]
    FollowSystem,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UiPrefs {
    #[serde(default)]
    pub language: UiLanguage,
    #[serde(default = "default_true")]
    pub auto_start_sharing: bool,
    #[serde(default)]
    pub window_pos: Option<[i32; 2]>,
    #[serde(default)]
    pub window_size: Option<[i32; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dismissed_recent: Vec<String>,
    #[serde(default)]
    pub appearance: AppearancePref,
    #[serde(default)]
    pub accent_color_idx: usize,
    #[serde(default)]
    pub text_scale: usize,
}

fn default_true() -> bool {
    true
}

pub fn ui_prefs_path(state_dir: &Path) -> PathBuf {
    state_dir.join("ui-prefs.json")
}

pub fn env_language_override() -> Option<UiLanguage> {
    std::env::var("RC_LANG")
        .ok()
        .and_then(|val| UiLanguage::from_env_str(&val))
}

pub fn detect_system_default_language() -> UiLanguage {
    if cfg!(test) {
        return UiLanguage::ZhCn;
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("/usr/bin/defaults")
            .args(["read", "-g", "AppleLanguages"])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    let trimmed = line.trim().trim_matches(|c: char| {
                        c == '(' || c == ')' || c == '"' || c == ',' || c.is_whitespace()
                    });
                    if trimmed.is_empty() {
                        continue;
                    }
                    let lower = trimmed.to_ascii_lowercase();
                    if lower.starts_with("zh") {
                        return UiLanguage::ZhCn;
                    }
                    if lower.starts_with("en") {
                        return UiLanguage::EnUs;
                    }
                    if lower.starts_with("ja") {
                        return UiLanguage::JaJp;
                    }
                    break;
                }
            }
        }
    }
    if let Ok(lang_env) = std::env::var("LANG").or_else(|_| std::env::var("LC_ALL")) {
        let lower = lang_env.trim().to_ascii_lowercase();
        if lower.starts_with("en") {
            return UiLanguage::EnUs;
        }
        if lower.starts_with("ja") {
            return UiLanguage::JaJp;
        }
    }
    UiLanguage::ZhCn
}

pub fn load_ui_prefs(state_dir: &Path) -> UiPrefs {
    let mut prefs = std::fs::read_to_string(ui_prefs_path(state_dir))
        .ok()
        .and_then(|s| serde_json::from_str::<UiPrefs>(&s).ok())
        .unwrap_or_else(|| UiPrefs {
            language: detect_system_default_language(),
            auto_start_sharing: true,
            window_pos: None,
            window_size: None,
            dismissed_recent: Vec::new(),
            appearance: AppearancePref::FollowSystem,
            accent_color_idx: 0,
            text_scale: 0,
        });
    prefs.accent_color_idx = prefs.accent_color_idx.min(5);
    prefs.text_scale = prefs.text_scale.min(2);
    if let Some(override_lang) = env_language_override() {
        prefs.language = override_lang;
    }
    prefs
}

pub fn save_ui_prefs(state_dir: &Path, prefs: &UiPrefs) -> Result<(), String> {
    std::fs::create_dir_all(state_dir).map_err(|e| format!("create state dir: {e}"))?;
    let path = ui_prefs_path(state_dir);
    let tmp = state_dir.join(format!(".ui-prefs-{}.tmp", uuid::Uuid::new_v4()));
    let json = serde_json::to_vec_pretty(prefs).map_err(|e| format!("serialize ui prefs: {e}"))?;
    let res = (|| {
        std::fs::write(&tmp, &json).map_err(|e| format!("write ui prefs: {e}"))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("save ui prefs: {e}"))
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

pub struct I18n {
    pub app_brand_name: &'static str,
    pub nav_group_workspace: &'static str,
    pub nav_group_system: &'static str,
    pub nav_connect: &'static str,
    pub nav_this_device: &'static str,
    pub nav_settings: &'static str,
    pub nav_about: &'static str,
    pub pod_idle: &'static str,

    pub connect_title: &'static str,
    pub state_stream_established: &'static str,
    pub state_handshaking: &'static str,
    pub state_disconnected: &'static str,
    pub state_error_short: &'static str,
    pub switcher_close_hover: &'static str,
    pub switcher_back_current: &'static str,
    pub switcher_new_session: &'static str,

    pub hero_new_connect_label: &'static str,
    pub hero_device_code_label: &'static str,
    pub hero_input_hint: &'static str,
    pub btn_connect_now: &'static str,
    pub btn_bookmark: &'static str,
    pub hint_access_password: &'static str,

    pub tofu_body: &'static str,
    pub tofu_trust_relaunch_btn: &'static str,
    pub tofu_cancel_btn: &'static str,
    pub btn_dismiss_error: &'static str,
    pub btn_cancel_connect: &'static str,

    pub quick_targets_title: &'static str,
    pub btn_remove: &'static str,
    pub btn_disconnect_session: &'static str,
    pub metric_conn_path: &'static str,
    pub metric_frame_size: &'static str,
    pub metric_rtt: &'static str,
    pub metric_rx_totals: &'static str,
    pub metric_cert_fingerprint: &'static str,

    pub this_device_title: &'static str,
    pub host_status_online: &'static str,
    pub local_code_card_title: &'static str,
    pub btn_copy_device_code: &'static str,
    pub label_local_access_code: &'static str,
    pub btn_refresh_access_code: &'static str,
    pub btn_edit_access_code: &'static str,

    pub cloud_endpoint_card_title: &'static str,
    pub cloud_server_url_label: &'static str,
    pub cloud_server_url_hint: &'static str,
    pub cloud_enrollment_key_label: &'static str,
    pub cloud_enrollment_key_hint: &'static str,
    pub cloud_ca_pem_label: &'static str,
    pub cloud_ca_pem_hint: &'static str,
    pub btn_clear_ca_pem: &'static str,
    pub btn_save_cloud_settings: &'static str,
    pub note_cloud_settings_saved: &'static str,

    pub settings_title: &'static str,
    pub visual_card_title: &'static str,
    pub row_language_title: &'static str,
    pub row_appearance_title: &'static str,
    pub appearance_segments: [&'static str; 3],
    pub row_accent_title: &'static str,
    pub accent_swatch_names: [&'static str; 6],
    pub row_scale_title: &'static str,
    pub scale_segments: [&'static str; 3],

    pub about_title: &'static str,
    pub about_hero_tagline: &'static str,
}

#[cfg(target_os = "macos")]
const EN_THIS_DEVICE: &str = "This Mac";
#[cfg(not(target_os = "macos"))]
const EN_THIS_DEVICE: &str = "This Device";

#[cfg(target_os = "macos")]
const JA_THIS_DEVICE: &str = "この Mac";
#[cfg(not(target_os = "macos"))]
const JA_THIS_DEVICE: &str = "このデバイス";

pub const ZH_CN: I18n = I18n {
    app_brand_name: "璇璇",
    nav_group_workspace: "工作台",
    nav_group_system: "服务与系统",
    nav_connect: "远程连接",
    nav_this_device: "本机设备",
    nav_settings: "系统设置",
    nav_about: "关于软件",
    pod_idle: "就绪",

    connect_title: "远程连接",
    state_stream_established: "已连接",
    state_handshaking: "握手中",
    state_disconnected: "已断开",
    state_error_short: "异常",
    switcher_close_hover: "关闭会话",
    switcher_back_current: "返回会话",
    switcher_new_session: "+ 新建连接",

    hero_new_connect_label: "新建连接",
    hero_device_code_label: "设备 ID",
    hero_input_hint: "输入 9 位设备 ID",
    btn_connect_now: "连接",
    btn_bookmark: "收藏",
    hint_access_password: "输入对方连接码",

    tofu_body: "远端证书指纹已变更。仅在确认对方重装或重置后信任重连。",
    tofu_trust_relaunch_btn: "信任新证书并重连",
    tofu_cancel_btn: "取消",
    btn_dismiss_error: "关闭",
    btn_cancel_connect: "取消",

    quick_targets_title: "最近连接",
    btn_remove: "移除",
    btn_disconnect_session: "断开",
    metric_conn_path: "路径",
    metric_frame_size: "分辨率",
    metric_rtt: "延迟",
    metric_rx_totals: "已接收",
    metric_cert_fingerprint: "指纹",

    this_device_title: "本机设备",
    host_status_online: "在线",
    local_code_card_title: "设备 ID",
    btn_copy_device_code: "复制",
    label_local_access_code: "连接码",
    btn_refresh_access_code: "刷新",
    btn_edit_access_code: "修改",

    cloud_endpoint_card_title: "自建打洞服务器",
    cloud_server_url_label: "服务地址或一键配置串",
    cloud_server_url_hint: "https://host:21118 或粘贴 install.sh 配置串 / client.json",
    cloud_enrollment_key_label: "注册密钥",
    cloud_enrollment_key_hint: "DDR_ENROLLMENT_KEY（至少 16 位）",
    cloud_ca_pem_label: "CA 证书（PEM，自签证书必填）",
    cloud_ca_pem_hint: "-----BEGIN CERTIFICATE----- ...（公网正规证书可留空）",
    btn_clear_ca_pem: "清空证书",
    btn_save_cloud_settings: "保存",
    note_cloud_settings_saved: "已保存",

    settings_title: "系统设置",
    visual_card_title: "界面",
    row_language_title: "语言",
    row_appearance_title: "外观",
    appearance_segments: ["跟随系统", "浅色", "深色"],
    row_accent_title: "强调色",
    accent_swatch_names: ["电光蓝", "靛青紫", "青碧色", "翠绿色", "琥珀橙", "石墨灰"],
    row_scale_title: "缩放比例",
    scale_segments: ["100%", "107%", "115%"],

    about_title: "关于",
    about_hero_tagline: "客户端桌面前端与自建 UDP 打洞连接",
};

pub const EN_US: I18n = I18n {
    app_brand_name: "璇璇",
    nav_group_workspace: "Workspace",
    nav_group_system: "Server & System",
    nav_connect: "Remote Connect",
    nav_this_device: EN_THIS_DEVICE,
    nav_settings: "System Settings",
    nav_about: "About",
    pod_idle: "Ready",

    connect_title: "Remote Connect",
    state_stream_established: "Connected",
    state_handshaking: "Handshaking",
    state_disconnected: "Disconnected",
    state_error_short: "Error",
    switcher_close_hover: "Close session",
    switcher_back_current: "Back",
    switcher_new_session: "+ New",

    hero_new_connect_label: "New Connection",
    hero_device_code_label: "Device ID",
    hero_input_hint: "9-digit Device ID",
    btn_connect_now: "Connect",
    btn_bookmark: "Save",
    hint_access_password: "Enter access code",

    tofu_body: "Remote certificate fingerprint changed. Only trust if the host was reinstalled.",
    tofu_trust_relaunch_btn: "Trust & Reconnect",
    tofu_cancel_btn: "Cancel",
    btn_dismiss_error: "Dismiss",
    btn_cancel_connect: "Cancel",

    quick_targets_title: "Recent",
    btn_remove: "Remove",
    btn_disconnect_session: "Disconnect",
    metric_conn_path: "Path",
    metric_frame_size: "Resolution",
    metric_rtt: "RTT",
    metric_rx_totals: "Received",
    metric_cert_fingerprint: "Fingerprint",

    this_device_title: EN_THIS_DEVICE,
    host_status_online: "Online",
    local_code_card_title: "Device ID",
    btn_copy_device_code: "Copy",
    label_local_access_code: "Access Code",
    btn_refresh_access_code: "Reset",
    btn_edit_access_code: "Edit",

    cloud_endpoint_card_title: "Self-Hosted Hole-Punching Server",
    cloud_server_url_label: "Server URL or Config String",
    cloud_server_url_hint: "https://host:21118 or paste install.sh Base64 / client.json",
    cloud_enrollment_key_label: "Enrollment Key",
    cloud_enrollment_key_hint: "DDR_ENROLLMENT_KEY (16+ chars)",
    cloud_ca_pem_label: "CA Certificate (PEM, required for self-signed TLS)",
    cloud_ca_pem_hint: "-----BEGIN CERTIFICATE----- ... (leave empty for public CA)",
    btn_clear_ca_pem: "Clear CA",
    btn_save_cloud_settings: "Save",
    note_cloud_settings_saved: "Saved",

    settings_title: "System Settings",
    visual_card_title: "Interface",
    row_language_title: "Language",
    row_appearance_title: "Appearance",
    appearance_segments: ["System", "Light", "Dark"],
    row_accent_title: "Accent",
    accent_swatch_names: ["Cobalt", "Indigo", "Teal", "Emerald", "Amber", "Slate"],
    row_scale_title: "Scale",
    scale_segments: ["100%", "107%", "115%"],

    about_title: "About",
    about_hero_tagline: "Desktop Client Frontend & Self-Hosted UDP Hole Punching",
};

pub const JA_JP: I18n = I18n {
    app_brand_name: "璇璇",
    nav_group_workspace: "ワークスペース",
    nav_group_system: "サーバーとシステム",
    nav_connect: "リモート接続",
    nav_this_device: JA_THIS_DEVICE,
    nav_settings: "システム設定",
    nav_about: "このアプリについて",
    pod_idle: "待機中",

    connect_title: "リモート接続",
    state_stream_established: "接続済み",
    state_handshaking: "ハンドシェイク中",
    state_disconnected: "切断",
    state_error_short: "エラー",
    switcher_close_hover: "セッションを閉じる",
    switcher_back_current: "戻る",
    switcher_new_session: "+ 新規接続",

    hero_new_connect_label: "新規接続",
    hero_device_code_label: "デバイス ID",
    hero_input_hint: "9 桁のデバイス ID を入力",
    btn_connect_now: "接続",
    btn_bookmark: "保存",
    hint_access_password: "相手の接続コードを入力",

    tofu_body: "接続先の証明書指紋が変更されました。再インストールを確認した場合のみ信頼してください。",
    tofu_trust_relaunch_btn: "新しい証明書を信頼して再接続",
    tofu_cancel_btn: "キャンセル",
    btn_dismiss_error: "閉じる",
    btn_cancel_connect: "キャンセル",

    quick_targets_title: "最近の接続",
    btn_remove: "削除",
    btn_disconnect_session: "切断",
    metric_conn_path: "経路",
    metric_frame_size: "解像度",
    metric_rtt: "遅延",
    metric_rx_totals: "受信済み",
    metric_cert_fingerprint: "指紋",

    this_device_title: JA_THIS_DEVICE,
    host_status_online: "オンライン",
    local_code_card_title: "デバイス ID",
    btn_copy_device_code: "コピー",
    label_local_access_code: "接続コード",
    btn_refresh_access_code: "更新",
    btn_edit_access_code: "変更",

    cloud_endpoint_card_title: "自前ホールパンチングサーバー",
    cloud_server_url_label: "サーバー URL または設定文字列",
    cloud_server_url_hint: "https://host:21118 または install.sh の設定文字列 / client.json",
    cloud_enrollment_key_label: "登録キー",
    cloud_enrollment_key_hint: "DDR_ENROLLMENT_KEY（16 文字以上）",
    cloud_ca_pem_label: "CA 証明書（PEM・自己署名証明書で必須）",
    cloud_ca_pem_hint: "-----BEGIN CERTIFICATE----- ...（公的証明書の場合は空欄可）",
    btn_clear_ca_pem: "CA を消去",
    btn_save_cloud_settings: "保存",
    note_cloud_settings_saved: "保存しました",

    settings_title: "システム設定",
    visual_card_title: "外観と表示",
    row_language_title: "言語",
    row_appearance_title: "テーマ",
    appearance_segments: ["システム連動", "ライト", "ダーク"],
    row_accent_title: "アクセントカラー",
    accent_swatch_names: ["ブルー", "インディゴ", "ティール", "エメラルド", "アンバー", "スレート"],
    row_scale_title: "表示倍率",
    scale_segments: ["100%", "107%", "115%"],

    about_title: "アプリ情報",
    about_hero_tagline: "デスクトップフロントエンドと UDP ホールパンチング接続",
};

pub const fn catalog(lang: UiLanguage) -> &'static I18n {
    match lang {
        UiLanguage::ZhCn => &ZH_CN,
        UiLanguage::EnUs => &EN_US,
        UiLanguage::JaJp => &JA_JP,
    }
}

pub fn default_saved_host_name(lang: UiLanguage, idx: usize) -> String {
    match lang {
        UiLanguage::ZhCn => format!("远程设备 {idx}"),
        UiLanguage::EnUs => format!("Remote Host {idx}"),
        UiLanguage::JaJp => format!("リモートホスト {idx}"),
    }
}

pub fn duplicate_session_notice(lang: UiLanguage, target: &str) -> String {
    match lang {
        UiLanguage::ZhCn => format!("已存在 {target} 会话，已切换"),
        UiLanguage::EnUs => format!("Session to {target} already exists; switched"),
        UiLanguage::JaJp => format!("{target} のセッションが既に存在するため切り替えました"),
    }
}

pub fn max_sessions_notice(lang: UiLanguage, max: usize) -> String {
    match lang {
        UiLanguage::ZhCn => format!("最多同时运行 {max} 个远程会话，请先关闭部分会话。"),
        UiLanguage::EnUs => format!("Up to {max} concurrent sessions are supported; please close one first."),
        UiLanguage::JaJp => format!("同時実行できるセッションは最大 {max} 件です。不要な接続を閉じてください。"),
    }
}

pub fn access_pw_modal_title(lang: UiLanguage) -> &'static str {
    match lang {
        UiLanguage::ZhCn => "输入连接码",
        UiLanguage::EnUs => "Enter Access Code",
        UiLanguage::JaJp => "接続コードを入力",
    }
}

pub fn access_pw_show_label(lang: UiLanguage, showing: bool) -> &'static str {
    match (lang, showing) {
        (UiLanguage::ZhCn, true) => "隐藏",
        (UiLanguage::ZhCn, false) => "显示",
        (UiLanguage::EnUs, true) => "Hide",
        (UiLanguage::EnUs, false) => "Show",
        (UiLanguage::JaJp, true) => "隠す",
        (UiLanguage::JaJp, false) => "表示",
    }
}

pub fn access_pw_min_len_error(lang: UiLanguage) -> String {
    match lang {
        UiLanguage::ZhCn => "连接码至少需要 6 位字符。".into(),
        UiLanguage::EnUs => "Connection code must be at least 6 characters.".into(),
        UiLanguage::JaJp => "接続コードは 6 文字以上で入力してください。".into(),
    }
}

pub fn readonly_devices_error(lang: UiLanguage, path: &str) -> String {
    match lang {
        UiLanguage::ZhCn => format!(
            "原设备文件无法读取，为避免覆盖已禁止保存。请先修复或备份移走 {path} 后重新打开应用。"
        ),
        UiLanguage::EnUs => format!(
            "Existing device file could not be parsed; saving is disabled to prevent data loss ({path})."
        ),
        UiLanguage::JaJp => format!(
            "既存のデバイスファイルを読み込めないため、上書き防止のため保存を無効化しました ({path})。"
        ),
    }
}

pub fn save_devices_error(lang: UiLanguage, err: &str) -> String {
    match lang {
        UiLanguage::ZhCn => format!("保存设备失败：{err}"),
        UiLanguage::EnUs => format!("Failed to save devices: {err}"),
        UiLanguage::JaJp => format!("デバイスの保存に失敗しました：{err}"),
    }
}

pub fn tofu_warning_title(lang: UiLanguage, target: &str) -> String {
    match lang {
        UiLanguage::ZhCn => format!("安全警告：设备 {target} 证书指纹已变更 (TOFU 拦截)"),
        UiLanguage::EnUs => format!("Security Warning: Certificate fingerprint changed for {target} (TOFU)"),
        UiLanguage::JaJp => format!("セキュリティ警告：デバイス {target} の証明書指紋が変更されました (TOFU)"),
    }
}

pub fn received_frames_mb(lang: UiLanguage, frames: u64, mb: f64) -> String {
    match lang {
        UiLanguage::ZhCn => format!("{frames} 帧 · {mb:.1} MB"),
        UiLanguage::EnUs => format!("{frames} f · {mb:.1} MB"),
        UiLanguage::JaJp => format!("{frames} フレーム · {mb:.1} MB"),
    }
}

/// Localize open-source client & self-hosted server status/error messages across ZhCn / EnUs / JaJp
/// while keeping actionable self-hosted server configuration hints intact.
pub fn localize_message(lang: UiLanguage, msg: &str) -> String {
    let trimmed = msg.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    const TABLE: &[(&str, &str, &str)] = &[
        (
            "请先在「系统设置」中填写并保存打洞服务器配置。",
            "Configure and save your hole-punching server in System Settings first.",
            "先に「システム設定」でホールパンチングサーバーを設定・保存してください。",
        ),
        (
            "请先停止远程访问，再更改服务器配置。",
            "Stop remote access before changing server settings.",
            "サーバー設定を変更する前にリモートアクセスを停止してください。",
        ),
        (
            "与打洞服务器的连接中断，正在自动重试。请检查网络与服务地址。",
            "Connection to the hole-punching server was interrupted; retrying automatically.",
            "ホールパンチングサーバーとの接続が切断されました。自動再試行中です。",
        ),
        (
            "请先开启「屏幕与音频录制」和「辅助功能」两项系统权限。",
            "Grant both Screen Recording and Accessibility permissions first.",
            "先に「画面収録」と「アクセシビリティ」の両方の権限を許可してください。",
        ),
        (
            "连接码至少需要 6 位字符。",
            "Connection code must be at least 6 characters.",
            "接続コードは 6 文字以上で入力してください。",
        ),
        (
            "连接码需要 6–128 个字符",
            "Connection code must be 6–128 characters.",
            "接続コードは 6〜128 文字である必要があります。",
        ),
        (
            "已有会话正在运行，请先断开",
            "A session is already running; please disconnect first.",
            "実行中のセッションがあります。先に切断してください。",
        ),
        (
            "云服务地址不是有效 URL",
            "Server URL is not a valid URL (or valid client.json / Base64 config).",
            "サーバー URL（または client.json / Base64 設定）の形式が無効です。",
        ),
        (
            "云服务地址缺少主机名",
            "Server URL is missing a host name.",
            "サーバー URL にホスト名がありません。",
        ),
        (
            "云服务必须使用 HTTPS；仅本机回环地址允许 HTTP",
            "Server URL must use HTTPS (HTTP is only allowed for localhost/loopback).",
            "サーバー URL は HTTPS を使用してください（HTTP はループバックのみ許可）。",
        ),
        (
            "云服务地址只允许 HTTPS 源站地址，不得包含账号、密码、路径、查询或片段",
            "Server URL must be a bare origin (https://host:port) without path, query, or credentials.",
            "サーバー URL はパスやクエリを含まないオリジン（https://host:port）で指定してください。",
        ),
        (
            "云服务 CA 不是有效 PEM X.509 证书",
            "CA certificate is not a valid PEM X.509 certificate.",
            "CA 証明書が有効な PEM X.509 証明書ではありません。",
        ),
        (
            "云服务 CA 证书为空或超过 64 KiB",
            "CA certificate is empty or exceeds 64 KiB.",
            "CA 証明書が空であるか、64 KiB を超えています。",
        ),
    ];

    for &(zh, en, ja) in TABLE {
        if trimmed == zh || trimmed == en || trimmed == ja {
            return match lang {
                UiLanguage::ZhCn => zh.into(),
                UiLanguage::EnUs => en.into(),
                UiLanguage::JaJp => ja.into(),
            };
        }
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("screen recording permission") {
        return match lang {
            UiLanguage::ZhCn => "需要授予「屏幕与系统音频录制」权限：请在「系统设置 → 隐私与安全 → 屏幕与系统音频录制」中勾选 璇璇 后重试。".into(),
            UiLanguage::EnUs => "Screen & System Audio Recording permission is required. Enable 璇璇 in System Settings > Privacy & Security, then retry.".into(),
            UiLanguage::JaJp => "「画面収録とシステムオーディオ録音」の権限が必要です。システム設定 ＞ プライバシーとセキュリティで 璇璇 を許可してください。".into(),
        };
    }
    if lower.contains("connection refused") {
        return match lang {
            UiLanguage::ZhCn => "连接被拒绝，请确认对端已开启远程访问且打洞服务器在线".into(),
            UiLanguage::EnUs => "Connection refused. Ensure the remote host has enabled remote access and the server is reachable.".into(),
            UiLanguage::JaJp => "接続が拒否されました。相手側のリモートアクセスとサーバー稼働状況を確認してください。".into(),
        };
    }
    if lower.contains("timed out") || lower.contains("timeout") {
        return match lang {
            UiLanguage::ZhCn => "网络连接超时，请检查网络或防火墙端口后重试".into(),
            UiLanguage::EnUs => "Connection timed out. Check your network and firewall ports, then try again.".into(),
            UiLanguage::JaJp => "接続がタイムアウトしました。通信環境とファイアウォール設定を確認してください。".into(),
        };
    }

    let mut clean = remotecraft_cloud::rendezvous::sanitize_error_message(trimmed);
    if clean.starts_with("主控端退出：") || clean.starts_with("被控端服务退出：") {
        if let Some((_, after_err)) = clean.split_once("Error:") {
            let tail = after_err.trim();
            if !tail.is_empty() {
                clean = tail.to_string();
            }
        }
    }

    if lang != UiLanguage::ZhCn {
        if clean.contains("9 位") {
            return match lang {
                UiLanguage::EnUs => "Device ID must contain 9 digits.".into(),
                UiLanguage::JaJp => "デバイス ID は 9 桁の数字で入力してください。".into(),
                UiLanguage::ZhCn => unreachable!(),
            };
        }
        if clean.contains("证书校验未通过") {
            return match lang {
                UiLanguage::EnUs => "TLS certificate verification failed. Paste your server's CA certificate (or install.sh config string) in System Settings.".into(),
                UiLanguage::JaJp => "サーバー証明書の検証に失敗しました。システム設定で CA 証明書（または install.sh の設定文字列）を設定してください。".into(),
                UiLanguage::ZhCn => unreachable!(),
            };
        }
        if clean.contains("认证失败") || clean.contains("连接码错误") || clean.contains("设备不在线") {
            return match lang {
                UiLanguage::EnUs => "Authentication failed, wrong access code/enrollment key, or target device is offline.".into(),
                UiLanguage::JaJp => "認証失敗、接続コード／登録キーの誤り、または相手デバイスがオフラインです。".into(),
                UiLanguage::ZhCn => unreachable!(),
            };
        }
        if clean.contains("网络连接") {
            return match lang {
                UiLanguage::EnUs => "Network connection failed. Check your network and server URL.".into(),
                UiLanguage::JaJp => "ネットワーク接続に失敗しました。通信環境とサーバー URL を確認してください。".into(),
                UiLanguage::ZhCn => unreachable!(),
            };
        }
    }

    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_prefs_roundtrip_and_backward_compat_with_legacy_files() {
        let dir = std::env::temp_dir().join(format!("rc-oss-prefs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // Legacy ui-prefs.json from official client (missing appearance/accent/scale, extra recording_dir)
        std::fs::write(
            ui_prefs_path(&dir),
            r#"{"language":"en_us","auto_start_sharing":false,"recording_dir":"/tmp/rec"}"#,
        )
        .unwrap();
        let loaded = load_ui_prefs(&dir);
        assert_eq!(loaded.language, UiLanguage::EnUs);
        assert!(!loaded.auto_start_sharing);
        assert_eq!(loaded.appearance, AppearancePref::FollowSystem);
        assert_eq!(loaded.accent_color_idx, 0);
        assert_eq!(loaded.text_scale, 0);

        let updated = UiPrefs {
            language: UiLanguage::JaJp,
            auto_start_sharing: true,
            window_pos: Some([120, 80]),
            window_size: Some([1040, 740]),
            dismissed_recent: vec!["662754485".into()],
            appearance: AppearancePref::Dark,
            accent_color_idx: 3,
            text_scale: 2,
        };
        save_ui_prefs(&dir, &updated).unwrap();
        assert_eq!(load_ui_prefs(&dir), updated);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn self_hosted_server_setup_errors_remain_actionable_in_all_languages() {
        for lang in UiLanguage::ALL {
            let msg = localize_message(lang, "请先在「系统设置」中填写并保存打洞服务器配置。");
            assert!(!msg.is_empty());
            assert!(!msg.contains("服务未就绪"));
            assert!(!msg.contains("Service is not ready"));
        }
    }
}
