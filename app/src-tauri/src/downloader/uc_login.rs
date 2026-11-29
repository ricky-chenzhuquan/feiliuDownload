//! UC 网盘登录态代取：应用内可见 WebView 打开 drive.uc.cn，用户完成登录后
//! 收割 uc.cn 家族会话 cookie（核心凭据 __pus，阿里系 passport 与夸克同构）。
//!
//! r7 轮2 落地（登录栈第 5 薄壳，同构段在 `cloud_login.rs` 共享核心）：
//! - 无登录态：匿名链 token→detail→file/download，31001 诚实登录墙提示
//!   （r6 轮1 实锤：平台关闭访客免登录下载，仅放行单张图片）
//! - 登录态：同链带 uc.cn 会话 cookie（见 uc.rs，r7 轮3 接入解析器），
//!   `__pugs` 直链凭据仍由 API 流程按需下发
//!
//! ⚠️ 登录完成标记 cookie 取 __pus（夸克同款 passport 家族）——尚未经用户
//! 真机登录终验，若设置页登录后状态不翻转，优先核查此标记名。
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::cloud_login::{self, SiteLoginSpec};

/// 收割到的 UC 会话（cookie 头形态 "__pus=...; __puus=...; ..."）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UcSession {
    pub cookies: String,
    /// 收割时间（ms）
    pub saved_at: i64,
}

/// UC 站登录规格
pub const SPEC: SiteLoginSpec = SiteLoginSpec {
    title: "UC 网盘",
    log_tag: "uc",
    family_label: "uc",
    login_url: "https://drive.uc.cn/",
    window_label: "feiliu-uc-login",
    timeout_secs: 300,
    login_cookie_mark: "__pus",
    family_domain: "uc.cn",
    session_file: "uc_session.json",
    env_session_file: "FEILIU_UC_SESSION_FILE",
};

/// 会话文件路径：应用启动时由 lib.rs setup 调 init 注入
static SESSION_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn init(app: &tauri::AppHandle) {
    let _ = SESSION_PATH.set(cloud_login::session_path(app, &SPEC));
}

/// 读取已存会话（无初始化/无文件/损坏 → None）
/// 测试/诊断可用 FEILIU_UC_SESSION_FILE 覆盖路径
pub fn load_session() -> Option<UcSession> {
    let p = std::env::var(SPEC.env_session_file)
        .ok()
        .map(PathBuf::from)
        .or_else(|| SESSION_PATH.get().cloned())?;
    cloud_login::load_json_at(&p)
}

/// 收割到的 UC 会话落盘（login 命令成功后调用）
pub fn save_session(session: &UcSession) -> Result<(), String> {
    let path = SESSION_PATH.get().ok_or("会话路径未初始化")?;
    cloud_login::save_json_at(path, session)
}

/// 退出登录：删除会话文件（不存在视为已退出，幂等）
pub fn clear_session() {
    if let Some(p) = SESSION_PATH.get() {
        cloud_login::clear_at(p);
    }
}

/// 登录状态摘要（前端设置页展示；各站统一 cloud_login::CloudLoginStatus）
pub fn login_status() -> cloud_login::CloudLoginStatus {
    cloud_login::status_of(load_session().map(|s| s.saved_at))
}

/// 打开可见登录窗口并收割会话（共享流程见 `cloud_login::collect`）
pub async fn login_collect(app: tauri::AppHandle) -> Result<UcSession, String> {
    cloud_login::collect(app, &SPEC).await.map(|(cookies, saved_at)| UcSession {
        cookies,
        saved_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 会话序列化往返（不落盘——路径依赖应用环境）
    #[test]
    fn test_session_roundtrip() {
        let s = UcSession {
            cookies: "__pus=abc; __puus=def; __pugs=xyz".into(),
            saved_at: 1,
        };
        let raw = serde_json::to_string(&s).unwrap();
        let back: UcSession = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.cookies, s.cookies);
    }

    /// uc 家族域判别：前导点域/子域命中，相近域与夸克域不误判
    #[test]
    fn test_is_uc_domain() {
        let f = |d| cloud_login::is_family_domain(d, SPEC.family_domain);
        assert!(f(".uc.cn"));
        assert!(f("uc.cn"));
        assert!(f("drive.uc.cn"));
        assert!(f("fast.uc.cn"));
        assert!(f("pc-api.uc.cn"));
        assert!(!f("quark.cn"));
        assert!(!f("pan.baidu.com"));
        assert!(!f("uc.com"));
    }
}
