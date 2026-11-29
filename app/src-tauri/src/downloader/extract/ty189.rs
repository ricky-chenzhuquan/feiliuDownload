//! 天翼云盘（189）分享解析（r7 轮11 落地）。
//!
//! 端点事实（r7 轮9/10 浏览器流量捕获 + curl 精确头复刻实锤）：
//! - `getShareInfoByCodeV2.action?shareCode=` → XML shareVO（fileId/fileName/fileSize/
//!   isFolder/needAccessCode；**无 shareId 字段**——2022 otokaze 档案过时）
//! - `checkAccessCode.action?shareCode&accessCode` → JSON `{"res_code":0,"shareId":...}`。
//!   **关键请求头 `Accept: application/json;charset=UTF-8` + `Sign-Type: 1`**（axios
//!   拦截器实锤；缺失=空体/XML 陷阱，r7 轮10 破案）。shareId 在场=码对；
//!   HTTP 200 + `success:false` = 码错/缺失（同 200 语义，勿用状态码判定）
//! - `listShareDir.action?fileId&shareMode=1&isFolder&shareId&iconOption=5&pageNum&pageSize&accessCode`
//!   → XML 列表（id/name/size/md5），**匿名直通**（r4「sessionKey 门」在列表层被推翻）
//! - `getFileDownloadUrl.action?dt=1&fileId&shareId` → 匿名 InvalidSessionKey
//!   （cookieUserSession null）400 = **下载登录墙实锤**；登录态（ty189_login 会话
//!   种 cookie）→ 直链（端到端待用户设置页「登录天翼云盘」）
//! - 访问码缓存机制：页面把提交过的码写 cookie `share_{code}={pwd}`（7 天）
//!
//! 定性：123pan 同款「有限支持」形态——匿名=识别+信息+列表全通，下载登录墙。
use super::Extracted;
use reqwest::cookie::CookieStore;

const BROWSER_BASE: &str = "https://cloud.189.cn";
const DL_REFERER: &str = "https://cloud.189.cn/web/share/";
const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn share_code(url: &str) -> Option<String> {
    let lower = url.to_lowercase();
    // /t/{code} 短链 与 /web/share?code={code} 长链
    if let Some(p) = lower.find("/t/") {
        let code: String = url[p + 3..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if code.len() >= 8 {
            return Some(code);
        }
    }
    lower.find("code=").and_then(|p| {
        let code: String = url[p + 5..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        (code.len() >= 8).then_some(code)
    })
}

/// 访问码：?accessCode= / ?pwd=（URL 参数形态；页面 cookie 形态是浏览器侧缓存）
fn access_code_of(url: &str) -> String {
    url.split(['?', '&'])
        .find_map(|p| {
            p.strip_prefix("accessCode=")
                .or_else(|| p.strip_prefix("pwd="))
        })
        .unwrap_or("")
        .to_string()
}

/// 189 家族域判别（cloud.189.cn / 下载 CDN 域；内联实现——cloud_login 的
/// is_family_domain 是 desktop 门控，extract 模块（含移动端编译）不可依赖）
#[cfg(test)]
fn is_189_domain(domain: &str) -> bool {
    let d = domain.trim_start_matches('.');
    d == "189.cn" || d.ends_with(".189.cn")
}

/// 189 API 三头：axios 拦截器实锤（Accept 形态是 JSON 响应开关）
fn apply_api_headers(rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    let browser_id = format!(
        "{:016X}{:016X}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
        std::process::id() as u64
    );
    rb.header("Accept", "application/json;charset=UTF-8")
        .header("Sign-Type", "1")
        .header("Browser-Id", browser_id)
        .header("Referer", DL_REFERER)
}

/// 189 API 客户端：cookie jar（登录态种子）+ UA
fn client(jar: &std::sync::Arc<reqwest::cookie::Jar>) -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .cookie_provider(jar.clone())
        .user_agent(WEB_UA)
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .ok()
}

/// 登录态会话种子：189.cn 家族域全命中（同 uc.rs seed_session 设计）
fn seed_session(jar: &reqwest::cookie::Jar, cookies: &str) {
    let url = reqwest::Url::parse(BROWSER_BASE).expect("189 seed url");
    for pair in cookies.split("; ") {
        let pair = pair.trim();
        if pair.is_empty() || !pair.contains('=') {
            continue;
        }
        jar.add_cookie_str(&format!("{pair}; Domain=189.cn; Path=/"), &url);
    }
}

/// XML 单字段提取（扁平 <tag>value</tag>，regex_lite 同 csdn 先例）
fn xml_field(html: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let i = html.find(&open)?;
    let start = i + open.len();
    let end = html[start..].find(&close)? + start;
    let v = html[start..end].trim();
    (!v.is_empty()).then(|| v.to_string())
}

#[derive(Clone, Debug)]
struct ShareInfo {
    file_id: String,
    file_name: String,
    file_size: u64,
    is_folder: bool,
    need_access_code: bool,
}

async fn fetch_share_info(
    http: &reqwest::Client,
    code: &str,
) -> Result<ShareInfo, String> {
    let url = format!("{BROWSER_BASE}/api/open/share/getShareInfoByCodeV2.action?shareCode={code}");
    let resp = http.get(&url).send().await.map_err(|e| format!("189 分享信息请求失败: {e}"))?;
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let file_id = xml_field(&text, "fileId").ok_or("189 分享信息缺少 fileId（分享不存在或已失效）")?;
    Ok(ShareInfo {
        file_id,
        file_name: xml_field(&text, "fileName").unwrap_or_else(|| format!("189_{code}")),
        file_size: xml_field(&text, "fileSize")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        is_folder: xml_field(&text, "isFolder").as_deref() == Some("true"),
        need_access_code: xml_field(&text, "needAccessCode").as_deref() == Some("1"),
    })
}

/// checkAccessCode → shareId（码对）/ None（码错或缺失——HTTP 200 + success:false）
async fn check_access_code(
    http: &reqwest::Client,
    code: &str,
    access_code: &str,
) -> Result<Option<String>, String> {
    let url = format!(
        "{BROWSER_BASE}/api/open/share/checkAccessCode.action?shareCode={code}&accessCode={access_code}"
    );
    let resp = apply_api_headers(http.get(&url))
        .send()
        .await
        .map_err(|e| format!("189 访问码校验失败: {e}"))?;
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|_| format!("189 访问码校验返回非 JSON: {}", &text[..text.len().min(80)]))?;
    Ok(json
        .get("shareId")
        .and_then(|v| v.as_str().map(String::from).or_else(|| v.as_i64().map(|n| n.to_string()))))
}

#[derive(Clone, Debug)]
struct ShareFile {
    id: String,
    name: String,
    size: u64,
}

/// 解析 listShareDir XML 列表（<file><id>..<name>..<size>.. 重复段）
fn parse_file_list(xml: &str) -> Vec<ShareFile> {
    let mut out = Vec::new();
    for seg in xml.split("<file>") {
        if seg.len() > 1 {
            if let (Some(id), Some(name)) = (xml_field(seg, "id"), xml_field(seg, "name")) {
                out.push(ShareFile {
                    id,
                    name,
                    size: xml_field(seg, "size")
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0),
                });
            }
        }
    }
    out
}

/// 列表（单层；文件夹分享仅列根下文件，子目录走批量递归）
async fn list_dir(
    http: &reqwest::Client,
    share_id: &str,
    file_id: &str,
    is_folder: bool,
    access_code: &str,
    page: u32,
) -> Result<Vec<ShareFile>, String> {
    let url = format!(
        "{BROWSER_BASE}/api/open/share/listShareDir.action?fileId={file_id}&shareMode=1&isFolder={is_folder}&shareId={share_id}&iconOption=5&pageNum={page}&pageSize=60&accessCode={access_code}"
    );
    let resp = http.get(&url).send().await.map_err(|e| format!("189 列表请求失败: {e}"))?;
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if text.contains("<error>") {
        let code = xml_field(&text, "code").unwrap_or_default();
        return Err(format!("189 列表错误: {code}"));
    }
    Ok(parse_file_list(&text))
}

/// 文件夹根层清单（v1 纪律：子目录递归的目录项语义未经验证（现有夹具均为单文件
/// 分享），不 ship 盲递归——根层 size>0 项为可下文件，批量同口径）
async fn walk_files(
    http: &reqwest::Client,
    share_id: &str,
    root_id: &str,
    access_code: &str,
) -> Result<Vec<ShareFile>, String> {
    list_dir(http, share_id, root_id, true, access_code, 1).await
}

/// 下载直链（登录态）：getFileDownloadUrl 带 dt=1；匿名=cookieUserSession 登录墙
async fn fetch_download_url(
    http: &reqwest::Client,
    file_id: &str,
    share_id: &str,
    access_code: &str,
) -> Result<String, String> {
    let url = format!(
        "{BROWSER_BASE}/api/open/file/getFileDownloadUrl.action?dt=1&fileId={file_id}&shareId={share_id}&accessCode={access_code}"
    );
    let resp = apply_api_headers(http.get(&url))
        .send()
        .await
        .map_err(|e| format!("189 直链请求失败: {e}"))?;
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|_| format!("189 直链返回非 JSON: {}", &text[..text.len().min(80)]))?;
    let direct = json
        .pointer("/data/fileDownloadUrl")
        .or_else(|| json.get("fileDownloadUrl"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if direct.is_empty() {
        // 登录墙形态（匿名实测）：{"errorCode":"InvalidSessionKey","success":null}
        // ——success 可为 null，判定以 errorCode 为准勿依赖 success 布尔
        let code = json.get("errorCode").and_then(|v| v.as_str()).unwrap_or("");
        if code.contains("SessionKey") {
            return Err("189_NEED_LOGIN".into());
        }
        return Err(format!("189 直链错误: {code}"));
    }
    Ok(direct)
}

pub async fn resolve(url: &str) -> Option<Extracted> {
    let lower = url.to_lowercase();
    if !lower.contains("189.cn") {
        return None;
    }
    let code = share_code(url)?;
    let access_code = access_code_of(url);
    let idx = feiliu_index(url);

    let jar = std::sync::Arc::new(reqwest::cookie::Jar::default());
    #[cfg(desktop)]
    if let Some(s) = crate::downloader::ty189_login::load_session() {
        seed_session(&jar, &s.cookies);
    }
    let http = client(&jar)?;

    let info = match fetch_share_info(&http, &code).await {
        Ok(x) => x,
        Err(e) => {
            return Some(Extracted {
                direct_url: String::new(),
                filename: format!("189_{code}"),
                referer: Some(DL_REFERER.into()),
                notice: Some(format!("天翼云盘分享解析失败：{e}")),
                cookies: None,
                user_agent: None,
                webview_plan: None,
            });
        }
    };

    if info.need_access_code && access_code.is_empty() {
        return Some(Extracted {
            direct_url: String::new(),
            filename: info.file_name.clone(),
            referer: Some(DL_REFERER.into()),
            notice: Some(
                "该天翼云盘分享需要访问码：请在链接后追加 ?accessCode=访问码 再试（复制分享口令中的访问码）。".into(),
            ),
            cookies: None,
            user_agent: None,
            webview_plan: None,
        });
    }

    let share_id = match check_access_code(&http, &code, &access_code).await {
        Ok(Some(sid)) => sid,
        Ok(None) => {
            return Some(Extracted {
                direct_url: String::new(),
                filename: info.file_name.clone(),
                referer: Some(DL_REFERER.into()),
                notice: Some("天翼云盘分享访问码错误或缺失：请确认分享口令中的访问码后用 ?accessCode= 访问码 重试。".into()),
                cookies: None,
                user_agent: None,
                webview_plan: None,
            });
        }
        Err(e) => {
            return Some(Extracted {
                direct_url: String::new(),
                filename: format!("189_{code}"),
                referer: Some(DL_REFERER.into()),
                notice: Some(format!("天翼云盘分享解析失败：{e}")),
                cookies: None,
                user_agent: None,
                webview_plan: None,
            });
        }
    };

    // 目标文件：根分享（isFolder=false）直接用 shareVO 文件；文件夹分享列表后选
    let files = if info.is_folder {
        match walk_files(&http, &share_id, &info.file_id, &access_code).await {
            Ok(x) => x,
            Err(e) => {
                return Some(Extracted {
                    direct_url: String::new(),
                    filename: info.file_name.clone(),
                    referer: Some(DL_REFERER.into()),
                    notice: Some(format!("天翼云盘分享解析失败：{e}")),
                    cookies: None,
                    user_agent: None,
                    webview_plan: None,
                });
            }
        }
    } else {
        vec![ShareFile {
            id: info.file_id.clone(),
            name: info.file_name.clone(),
            size: info.file_size,
        }]
    };
    let target = match idx {
        Some(i) => files.get(i),
        None => files.iter().find(|f| f.size > 0),
    };
    let target = match target {
        Some(f) if f.size > 0 => f.clone(),
        _ if idx.is_none() => {
            return Some(Extracted {
                direct_url: String::new(),
                filename: info.file_name.clone(),
                referer: Some(DL_REFERER.into()),
                notice: Some(
                    "天翼云盘分享仅含文件夹（或空文件），可点击「一键添加」批量下载其中的文件".into(),
                ),
                cookies: None,
                user_agent: None,
                webview_plan: None,
            });
        }
        _ => return None,
    };

    // 下载直链：登录态 → getFileDownloadUrl；匿名 → 登录墙诚实引导
    match fetch_download_url(&http, &target.id, &share_id, &access_code).await {
        Ok(direct) if !direct.is_empty() => {
            // 会话 cookie 透传（登录态 jar 内容）
            let dl_origin = reqwest::Url::parse(&direct).ok();
            let cookie = dl_origin
                .and_then(|u| jar.cookies(&u))
                .and_then(|v| v.to_str().ok().map(String::from))
                .filter(|s| !s.is_empty());
            Some(Extracted {
                direct_url: direct,
                filename: target.name.clone(),
                referer: Some(DL_REFERER.into()),
                notice: None,
                cookies: cookie,
                user_agent: None,
                webview_plan: None,
            })
        }
        Ok(_) => None,
        Err(e) if e == "189_NEED_LOGIN" => Some(Extracted {
            direct_url: String::new(),
            filename: target.name.clone(),
            referer: Some(DL_REFERER.into()),
            notice: Some(format!(
                "天翼云盘下载需登录（匿名仅可浏览列表）：请在设置页「登录天翼云盘」后重试即可下载「{}」。",
                target.name
            )),
            cookies: None,
            user_agent: None,
            webview_plan: None,
        }),
        Err(e) => Some(Extracted {
            direct_url: String::new(),
            filename: target.name.clone(),
            referer: Some(DL_REFERER.into()),
            notice: Some(format!("天翼云盘分享解析失败：{e}")),
            cookies: None,
            user_agent: None,
            webview_plan: None,
        }),
    }
}

/// 文件夹/多文件批量（v1 纪律：批量入口与引擎接线未落地前不 ship 死代码，
/// 实现轮连同 add_ty189_batch 一起接入；链路事实保留在本文件 git 历史与本注释：
/// folder_file_urls = shareInfo→checkAccessCode→walk_files 根层清单→feiliu_i 序号）
fn feiliu_index(url: &str) -> Option<usize> {
    let lower = url.to_lowercase();
    for m in ["?feiliu_i=", "&feiliu_i="] {
        if let Some(p) = lower.find(m) {
            let digits: String = url[p + m.len()..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if !digits.is_empty() {
                return digits.parse().ok();
            }
        }
    }
    None
}

/// canonical 键：189:{code}（跨 URL 形态查重）
pub fn canonical_key(url: &str) -> Option<String> {
    let lower = url.to_lowercase();
    if !lower.contains("189.cn") {
        return None;
    }
    let code = share_code(url)?;
    let idx = feiliu_index(url);
    Some(match idx {
        Some(i) => format!("189:{code}:i{i}"),
        None => format!("189:{code}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_share_code_parse() {
        assert_eq!(
            share_code("https://cloud.189.cn/t/Evyi2iYF3MVv"),
            Some("Evyi2iYF3MVv".into())
        );
        assert_eq!(
            share_code("https://cloud.189.cn/web/share?code=JR7baebyiqUz#/t/xx"),
            Some("JR7baebyiqUz".into())
        );
        assert_eq!(share_code("https://cloud.189.cn/web/main"), None);
    }

    #[test]
    fn test_access_code_parse() {
        assert_eq!(
            access_code_of("https://cloud.189.cn/t/Evyi2iYF3MVv?accessCode=bde4"),
            "bde4"
        );
        assert_eq!(access_code_of("https://cloud.189.cn/t/Evyi2iYF3MVv?pwd=xy12"), "xy12");
        assert_eq!(access_code_of("https://cloud.189.cn/t/Evyi2iYF3MVv"), "");
    }

    #[test]
    fn test_xml_field_and_list_parse() {
        let xml = "<shareVO><fileId>224141233837012220</fileId><fileName>WPSOffice.exe</fileName><fileSize>697687824</fileSize><isFolder>false</isFolder><needAccessCode>1</needAccessCode></shareVO>";
        assert_eq!(xml_field(xml, "fileId").as_deref(), Some("224141233837012220"));
        let list = parse_file_list("<listFiles><fileList><count>1</count><file><id>1</id><name>a.exe</name><size>10</size></file></fileList></listFiles>");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "a.exe");
        assert_eq!(list[0].size, 10);
    }

    #[test]
    fn test_is_189_domain() {
        assert!(is_189_domain("cloud.189.cn"));
        assert!(is_189_domain(".189.cn"));
        assert!(!is_189_domain("pan.baidu.com"));
    }

    #[test]
    fn test_canonical_key() {
        assert_eq!(
            canonical_key("https://cloud.189.cn/t/Evyi2iYF3MVv"),
            Some("189:Evyi2iYF3MVv".into())
        );
        assert_eq!(
            canonical_key("https://cloud.189.cn/web/share?code=Evyi2iYF3MVv&feiliu_i=2"),
            Some("189:Evyi2iYF3MVv:i2".into())
        );
    }

    /// 真实公开分享（r5 轮28 夹具复活，永久有效）：匿名全链 → 登录墙诚实提示
    #[tokio::test]
    async fn test_ty189_real_share() {
        if std::env::var("FEILIU_NET_TEST").is_err() {
            return;
        }
        let info = super::super::resolve_retry("https://cloud.189.cn/t/Evyi2iYF3MVv?accessCode=bde4")
            .await
            .expect("189 解析失败");
        assert_eq!(info.filename, "WPSOffice.exe", "真实文件名");
        let notice = info.notice.expect("匿名应给登录墙提示");
        assert!(notice.contains("登录"), "提示应含登录引导: {notice}");
        assert!(info.direct_url.is_empty(), "匿名不应有直链");
    }

    /// 访问码缺失语义：needAccessCode=1 无码 → 诚实提示
    #[tokio::test]
    async fn test_ty189_missing_access_code() {
        if std::env::var("FEILIU_NET_TEST").is_err() {
            return;
        }
        let info = super::super::resolve_retry("https://cloud.189.cn/t/Evyi2iYF3MVv")
            .await
            .expect("189 解析失败");
        let notice = info.notice.expect("应提示需要访问码");
        assert!(notice.contains("访问码"), "提示应含访问码引导: {notice}");
    }
}
