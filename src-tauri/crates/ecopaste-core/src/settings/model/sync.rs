use minicbor::{Decode, Encode};
use serde::{Deserialize, Serialize};

/// 多端同步的公开配置。设备组 token、内容密钥与 Iroh 私钥单独保存在受限权限文件中。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct SyncSettings {
    pub enabled: bool,
    /// 局域网设备直连通道；关闭时不发现、连接或接受对端同步。
    pub lan_enabled: bool,
    /// 云端 Hub 是可选通道；关闭时不得解析或连接残留的 Hub 配置。
    pub cloud_enabled: bool,
    /// 收到远端内容后是否立即覆盖系统剪贴板；关闭时仍会进入本地历史记录。
    pub auto_write_clipboard: bool,
    /// 文件卡片原始总大小小于等于该值时自动上传云端，0 表示云端文件只允许手动上传。
    pub auto_upload_max_mb: u32,
    /// 远端文件卡片原始总大小小于等于该值时自动接收，0 表示只同步元数据。
    pub auto_download_max_mb: u32,
    /// 敏感内容默认不参与同步，用户必须显式开启。
    pub sync_sensitive: bool,
    /// 云端 Relay 策略。默认关闭；公共模式使用 Iroh 免费公共 Relay，自定义模式使用下方地址。
    pub cloud_relay_mode: CloudRelayMode,
    pub server_endpoint_id: String,
    pub server_direct_addresses: Vec<String>,
    pub server_relay_urls: Vec<String>,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            lan_enabled: true,
            cloud_enabled: false,
            auto_write_clipboard: false,
            auto_upload_max_mb: 10,
            auto_download_max_mb: 100,
            sync_sensitive: false,
            cloud_relay_mode: CloudRelayMode::Off,
            server_endpoint_id: String::new(),
            server_direct_addresses: Vec::new(),
            server_relay_urls: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Encode, Decode)]
#[serde(rename_all = "lowercase")]
pub enum CloudRelayMode {
    #[n(0)]
    #[default]
    Off,
    #[n(1)]
    Public,
    #[n(2)]
    Custom,
}
