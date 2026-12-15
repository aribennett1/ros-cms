//! Session authentication for the existing 7.0 site. Only read-only verification is implemented here.
#[path = "squarespace_draft.rs"]
mod draft;
use super::squarespace_browser::Browser;
use crate::{auth::CredentialStore, domain::Result};
use chrono::Utc;
use reqwest::{Client, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
const SITE: &str = "https://rabbiorlofsky.squarespace.com";
const HOST: &str = "rabbiorlofsky.squarespace.com";
const COLLECTIONS: &str = "/api/commondata/GetCollections/";
const SLOT: &str = "squarespace-auth";
fn valid_item_id(value: &str) -> bool {
    value.len() == 24 && value.bytes().all(|b| b.is_ascii_hexdigit())
}
fn session_expiry() -> f64 {
    -1.
}
// Deliberately no Debug implementation or cookie-bearing frontend response.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SiteCookie {
    name: String,
    value: String,
    domain: String,
    path: String,
    #[serde(default)]
    secure: bool,
    #[serde(default)]
    http_only: bool,
    #[serde(default = "session_expiry")]
    expires: f64,
    #[serde(default)]
    partition_key: Option<Value>,
}
#[derive(Clone, Deserialize, Serialize)]
struct Session {
    site: String,
    cookies: Vec<SiteCookie>,
    user_agent: String,
    captured_at: String,
    #[serde(default)]
    simultaneous_verified: bool,
}
pub struct Squarespace {
    http: Client,
    vault: Arc<dyn CredentialStore>,
    operation: tokio::sync::Mutex<()>,
    cancel: AtomicBool,
    api: String,
}
impl Squarespace {
    pub fn new(http: Client, vault: Arc<dyn CredentialStore>) -> Self {
        Self {
            http,
            vault,
            operation: tokio::sync::Mutex::new(()),
            cancel: AtomicBool::new(false),
            api: SITE.into(),
        }
    }
    pub fn cancel_connect(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
    pub async fn save_credential(&self, name: &str, value: &str) -> Result<()> {
        if ![SLOT, "squarespace-session", "squarespace-crumb"].contains(&name) {
            return Err("Unknown Squarespace credential".into());
        }
        let _guard = self
            .operation
            .try_lock()
            .map_err(|_| "Finish or cancel Squarespace sign-in before changing its credentials")?;
        if name == SLOT {
            if !value.is_empty() {
                return Err("Squarespace browser sessions cannot be entered manually.".into());
            }
            self.vault.write(SLOT, "")?;
            self.vault.write("squarespace-session", "")?;
            self.vault.write("squarespace-crumb", "")?;
            return Ok(());
        }
        self.vault.write(SLOT, "")?;
        self.vault.write(name, value)
    }
    pub async fn ensure_connection(
        &self,
        profile: &Path,
        progress: impl Fn(&str),
    ) -> Result<String> {
        let saved_is_verified = self.saved().is_ok_and(|s| s.simultaneous_verified);
        if saved_is_verified {
            if let Ok(message) = self.test_connection().await {
                return Ok(message);
            }
        }
        progress("Checking simultaneous Squarespace browser/app access with the saved session…");
        if let Ok(message) = self.verify_saved_in_browser(profile, &progress).await {
            return Ok(message);
        }
        if self.cancel.load(Ordering::SeqCst) {
            return Err("Squarespace connection check cancelled.".into());
        }
        progress("The saved session needs sign-in. Opening the Squarespace login window…");
        self.connect(profile, progress).await
    }
    async fn verify_saved_in_browser(
        &self,
        profile: &Path,
        progress: &impl Fn(&str),
    ) -> Result<String> {
        let _guard = self
            .operation
            .try_lock()
            .map_err(|_| "Another Squarespace operation is running")?;
        self.cancel.store(false, Ordering::SeqCst);
        let mut saved = self.saved()?;
        self.verify(&mut saved).await?;
        let mut browser = Browser::launch(profile, false).await?;
        let result=async {
            let page=browser.page("about:blank").await?;
            let cookies:Vec<Value>=saved.cookies.iter().filter(|c|cookie_allowed(c,COLLECTIONS)).map(|c| {
                let mut value=json!({"name":c.name,"value":c.value,"domain":c.domain,"path":c.path,"secure":c.secure,"httpOnly":c.http_only});
                if c.expires>0. { value["expires"]=json!(c.expires); }
                value
            }).collect();
            browser.call("Network.setCookies",json!({"cookies":cookies}),Some(&page)).await?;
            self.capture_for(&mut browser,progress,Duration::from_secs(20)).await
        }.await;
        browser.close().await?;
        let mut session = result?;
        if self.cancel.load(Ordering::SeqCst) {
            return Err("Squarespace connection check cancelled.".into());
        }
        let count = self.verify(&mut session).await?;
        self.persist(&session)?;
        progress(
            "Squarespace simultaneous-use verification passed. The saved operation can continue.",
        );
        Ok(verified_message(count, &session))
    }
    pub fn require_verified_session(&self) -> Result<()> {
        let session = self.saved()?;
        if !session.simultaneous_verified || !session.has_member() {
            return Err("Connect Squarespace to verify browser/app access before saving. No operation was queued.".into());
        }
        Ok(())
    }
    pub async fn connect(&self, profile: &Path, progress: impl Fn(&str)) -> Result<String> {
        let _guard = self
            .operation
            .try_lock()
            .map_err(|_| "A Squarespace connection check is already running")?;
        self.cancel.store(false, Ordering::SeqCst);
        progress("Sign in using Continue with Google in the dedicated Chrome window, then quit that dedicated Chrome instance (Command-Q) to continue. The app is not controlling Chrome during sign-in.");
        Browser::interactive_login(profile, &self.cancel).await?;
        progress("Reopening the signed-in profile to verify simultaneous browser/API access…");
        let mut browser = Browser::launch(profile, false).await?;
        let result = self
            .capture_for(&mut browser, &progress, Duration::from_secs(300))
            .await;
        // Stop browser use of the copied session: it can rotate and invalidate the backend copy.
        browser.close().await?;
        let mut session = result?;
        if self.cancel.load(Ordering::SeqCst) {
            return Err(
                "Squarespace sign-in cancelled. Any previously saved connection was kept.".into(),
            );
        }
        // Browser shutdown ends further browser-side cookie rotation before the final backend check.
        let count = self.verify(&mut session).await?;
        if self.cancel.load(Ordering::SeqCst) {
            return Err(
                "Squarespace sign-in cancelled. Any previously saved connection was kept.".into(),
            );
        }
        self.persist(&session)?;
        progress("Squarespace simultaneous-use and read-only API checks passed. Session saved in credential storage.");
        Ok(verified_message(count, &session))
    }
    async fn capture_for(
        &self,
        browser: &mut Browser,
        progress: &impl Fn(&str),
        timeout: Duration,
    ) -> Result<Session> {
        let version = browser.call("Browser.getVersion", json!({}), None).await?;
        let ua = version["userAgent"]
            .as_str()
            .unwrap_or("Mozilla/5.0")
            .to_string();
        let page = browser.page(&format!("{SITE}/config/pages")).await?;
        progress("Checking the saved browser sign-in. If Google sign-in is requested again, cancel and reconnect to sign in before verification.");
        let deadline = tokio::time::Instant::now() + timeout;
        let mut next_probe = tokio::time::Instant::now();
        let mut last_failure = None;
        while tokio::time::Instant::now() < deadline {
            if self.cancel.load(Ordering::SeqCst) {
                return Err(
                    "Squarespace sign-in cancelled. Any previously saved connection was kept."
                        .into(),
                );
            }
            // URL-scoped capture, never Storage.getCookies or a read of the personal Chrome profile.
            let captured = browser
                .call(
                    "Network.getCookies",
                    json!({"urls":[format!("{SITE}/config/pages"),format!("{SITE}{COLLECTIONS}")]}),
                    Some(&page),
                )
                .await?;
            let cookies: Vec<SiteCookie> = serde_json::from_value(captured["cookies"].clone())
                .map_err(|_| "Chrome returned an invalid Squarespace cookie list")?;
            let mut session = Session {
                site: SITE.into(),
                cookies: cookies
                    .into_iter()
                    .filter(|c| cookie_allowed(c, COLLECTIONS))
                    .collect(),
                user_agent: ua.clone(),
                captured_at: Utc::now().to_rfc3339(),
                simultaneous_verified: false,
            };
            if session.has_member() && tokio::time::Instant::now() >= next_probe {
                progress("Sign-in detected. Checking read-only access to your Squarespace site…");
                match self.verify_overlap(&mut session, browser, &page).await {
                    Ok(()) => {
                        if self.cancel.load(Ordering::SeqCst) {
                            return Err("Squarespace sign-in cancelled. Any previously saved connection was kept.".into());
                        }
                        progress("Simultaneous browser/API checks passed. Capturing the latest browser session before closing Chrome…");
                        let latest=browser.call("Network.getCookies",json!({"urls":[format!("{SITE}/config/pages"),format!("{SITE}{COLLECTIONS}")]}),Some(&page)).await?;
                        let cookies: Vec<SiteCookie> =
                            serde_json::from_value(latest["cookies"].clone())
                                .map_err(|_| "Chrome returned invalid site cookies")?;
                        session.cookies = cookies
                            .into_iter()
                            .filter(|c| cookie_allowed(c, COLLECTIONS))
                            .collect();
                        session.simultaneous_verified = true;
                        return Ok(session);
                    }
                    Err(error) => {
                        last_failure = Some(error);
                        next_probe = tokio::time::Instant::now() + Duration::from_secs(10);
                        progress("Simultaneous browser/API access has not passed yet. Finish site sign-in or reconnect; no connection will be marked complete.");
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        Err(last_failure.unwrap_or_else(||"Squarespace verification timed out. Reconnect and finish sign-in in the dedicated Chrome window.".into()))
    }
    /// Inspect existing content only. Never duplicates, saves, or publishes a post.
    pub async fn inspect_template(&self, collection: &str, template: &str) -> Result<Value> {
        if !valid_item_id(collection) || (!template.is_empty() && !valid_item_id(template)) {
            return Err(
                "Squarespace collection/template IDs must be 24 hexadecimal characters".into(),
            );
        }
        let _guard = self
            .operation
            .try_lock()
            .map_err(|_| "Finish Squarespace sign-in or testing first")?;
        let mut session = self.saved()?;
        if !session.simultaneous_verified {
            return Err("Connect Squarespace and pass simultaneous-use verification first".into());
        }
        self.verify(&mut session).await?;
        let full = self
            .source_post(collection, template, &mut session)
            .await
            .map_err(|e| e.message)?;
        let id = full["id"].as_str().ok_or("Template ID is missing")?;
        self.persist(&session)?;
        Ok(json!({"collectionId": collection, "itemId": id, "post": full}))
    }
    pub async fn test_connection(&self) -> Result<String> {
        let _guard = self.operation.try_lock().map_err(|_| {
            "Finish or cancel Squarespace browser sign-in before testing the connection"
        })?;
        let mut session = self.saved()?;
        let count = self.verify(&mut session).await?;
        if !session.simultaneous_verified {
            return Err("Read-only API access works, but simultaneous browser/API use is not verified. Connect Squarespace to run that check before marking authentication complete.".into());
        }
        self.persist(&session)?;
        Ok(verified_message(count, &session))
    }
    async fn verify_overlap(
        &self,
        session: &mut Session,
        browser: &mut Browser,
        page: &str,
    ) -> Result<()> {
        // Both futures are polled together: this is a real concurrent browser/API check, not two serial probes.
        let (native, browser) = tokio::join!(
            self.verify(session),
            browser_collections(browser, page, &self.api)
        );
        native.map_err(|_|"Simultaneous use failed: the backend API session was rejected while Chrome was active. Reconnect and try again.".to_string())?;
        browser.map_err(|_|"Simultaneous use failed: Chrome could not read site collections while the backend was using the session. Reconnect and try again.".to_string())?;
        Ok(())
    }
    fn saved(&self) -> Result<Session> {
        if let Some(raw) = self.vault.read(SLOT)? {
            let s: Session = serde_json::from_str(&raw).map_err(|_| {
                "Saved Squarespace session is invalid. Click Reconnect Squarespace."
            })?;
            if s.site != SITE {
                return Err(
                    "Saved session belongs to another site. Click Reconnect Squarespace.".into(),
                );
            }
            return Ok(s);
        }
        let header = self
            .vault
            .read("squarespace-session")?
            .ok_or("No saved Squarespace session. Click Connect Squarespace first.")?;
        let mut cookies = Vec::new();
        for item in header.split(';') {
            let (name, value) = item
                .trim()
                .split_once('=')
                .ok_or("Invalid manual cookie header. Use Connect Squarespace.")?;
            if !safe_name(name) || !safe_value(value) {
                return Err("Invalid manual cookie header. Use Connect Squarespace.".into());
            }
            cookies.push(SiteCookie {
                name: name.into(),
                value: value.into(),
                domain: HOST.into(),
                path: "/".into(),
                secure: true,
                http_only: false,
                expires: -1.,
                partition_key: None,
            });
        }
        if let Some(crumb) = self.vault.read("squarespace-crumb")? {
            cookies.retain(|c| c.name != "crumb");
            cookies.push(SiteCookie {
                name: "crumb".into(),
                value: urlencoding::encode(&crumb).into_owned(),
                domain: HOST.into(),
                path: "/".into(),
                secure: true,
                http_only: false,
                expires: -1.,
                partition_key: None,
            });
        }
        Ok(Session {
            site: SITE.into(),
            cookies,
            user_agent: "Mozilla/5.0".into(),
            captured_at: Utc::now().to_rfc3339(),
            simultaneous_verified: false,
        })
    }
    fn persist(&self, session: &Session) -> Result<()> {
        let mut filtered = session.clone();
        filtered.cookies.retain(|cookie| {
            cookie_allowed(cookie, COLLECTIONS) || cookie_allowed(cookie, "/config")
        });
        self.vault.write(
            SLOT,
            &serde_json::to_string(&filtered).map_err(|_| "Cannot save Squarespace session")?,
        )
    }
    async fn get(&self, path: &str, session: &Session) -> Result<Response> {
        let header = session.header(path)?;
        let mut request = self
            .http
            .get(format!("{}{path}", self.api))
            .timeout(Duration::from_secs(20))
            .header("Cookie", header)
            .header("Origin", SITE)
            .header("Referer", format!("{SITE}/config/pages"))
            .header("User-Agent", &session.user_agent)
            .header("Accept", "application/json, text/plain, */*");
        if let Some(crumb) = session.crumb() {
            request = request.header("x-csrf-token", crumb);
        }
        request
            .send()
            .await
            .map_err(|_| "Could not reach Squarespace. Check connectivity and test again.".into())
    }
    async fn verify(&self, session: &mut Session) -> Result<usize> {
        if !session.has_member() {
            return Err(
                "Squarespace session is missing or expired. Click Reconnect Squarespace.".into(),
            );
        }
        if session.crumb().is_none() {
            self.refresh_crumb(session).await?;
        }
        for attempt in 0..2 {
            let response = self.get(COLLECTIONS, session).await?;
            apply_cookies(session, &response);
            let status = response.status();
            if status.is_redirection() || status.as_u16() == 401 || status.as_u16() == 403 {
                return Err("Squarespace requires sign-in or site access. Click Reconnect Squarespace and choose the account that can edit this site.".into());
            }
            if status.as_u16() == 429 || status.is_server_error() {
                return Err("Squarespace is temporarily unavailable or rate-limiting requests. Test the connection again later.".into());
            }
            if !status.is_success() {
                return Err("Squarespace rejected the read-only connection check. Reconnect and verify site access.".into());
            }
            let value:Value=response.json().await.map_err(|_|"Squarespace returned a login page or unexpected response. Click Reconnect Squarespace." )?;
            let crumb_failed = value["crumbFail"] == true
                || value
                    .get("error")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.contains("crumb"));
            if crumb_failed && attempt == 0 {
                self.refresh_crumb(session).await?;
                continue;
            }
            if crumb_failed {
                return Err(
                    "Squarespace rejected the refreshed CSRF crumb. Click Reconnect Squarespace."
                        .into(),
                );
            }
            let count = collection_count(&value)?;
            if !session.has_member() || session.crumb().is_none() {
                return Err(
                    "Squarespace returned an incomplete session. Click Reconnect Squarespace."
                        .into(),
                );
            }
            return Ok(count);
        }
        Err("Squarespace connection could not be verified. Reconnect and try again.".into())
    }
    async fn refresh_crumb(&self, session: &mut Session) -> Result<()> {
        let previous = session.crumb();
        let response = self.get("/config", session).await?;
        if !response.status().is_success() {
            return Err(
                "Squarespace could not refresh the site session. Click Reconnect Squarespace."
                    .into(),
            );
        }
        apply_cookies(session, &response);
        if session.crumb() == previous {
            let body = response
                .text()
                .await
                .map_err(|_| "Squarespace returned an unreadable session page")?;
            if let Some(crumb) = html_crumb(&body) {
                session.cookies.retain(|c| c.name != "crumb");
                session.cookies.push(SiteCookie {
                    name: "crumb".into(),
                    value: urlencoding::encode(&crumb).into_owned(),
                    domain: HOST.into(),
                    path: "/".into(),
                    secure: true,
                    http_only: false,
                    expires: -1.,
                    partition_key: None,
                });
            }
        }
        if session.crumb().is_none() {
            return Err("No CSRF crumb was available. Click Reconnect Squarespace.".into());
        }
        Ok(())
    }
}
impl Session {
    fn has_member(&self) -> bool {
        self.cookies.iter().any(|c| {
            c.name == "member-session" && !c.value.is_empty() && cookie_allowed(c, COLLECTIONS)
        })
    }
    fn crumb(&self) -> Option<String> {
        self.cookies
            .iter()
            .filter(|c| c.name == "crumb" && cookie_allowed(c, COLLECTIONS))
            .max_by_key(|c| c.domain.len())
            .and_then(|c| urlencoding::decode(&c.value).ok())
            .map(|s| s.into_owned())
            .filter(|s| !s.is_empty() && safe_value(s))
    }
    fn header(&self, path: &str) -> Result<String> {
        let mut cookies: Vec<_> = self
            .cookies
            .iter()
            .filter(|c| cookie_allowed(c, path))
            .collect();
        cookies.sort_by_key(|c| {
            (
                std::cmp::Reverse(c.path.len()),
                std::cmp::Reverse(c.domain.len()),
            )
        });
        let mut seen = std::collections::HashSet::new();
        cookies.retain(|cookie| seen.insert(cookie.name.as_str()));
        if cookies.is_empty() {
            return Err("Squarespace session is empty or expired. Reconnect first.".into());
        }
        Ok(cookies
            .into_iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; "))
    }
}
fn safe_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}
fn safe_value(value: &str) -> bool {
    value
        .bytes()
        .all(|b| (0x21..=0x7e).contains(&b) && b != b';')
}
fn cookie_allowed(c: &SiteCookie, path: &str) -> bool {
    let domain = c.domain.trim_start_matches('.');
    let scoped = c.domain == HOST
        || (c.domain.starts_with('.') && (domain == HOST || domain == "squarespace.com"));
    scoped
        && c.partition_key.is_none()
        && safe_name(&c.name)
        && safe_value(&c.value)
        && (c.expires < 0. || c.expires > Utc::now().timestamp() as f64)
        && (path == c.path || path.starts_with(&format!("{}/", c.path.trim_end_matches('/'))))
}
fn apply_cookies(session: &mut Session, response: &Response) {
    for header in response.headers().get_all("set-cookie") {
        let Ok(header) = header.to_str() else {
            continue;
        };
        let Ok(parsed) = cookie::Cookie::parse(header.to_string()) else {
            continue;
        };
        let c = SiteCookie {
            name: parsed.name().into(),
            value: parsed.value().into(),
            domain: parsed
                .domain()
                .map(|s| {
                    if s == HOST {
                        s.into()
                    } else {
                        format!(".{}", s.trim_start_matches('.'))
                    }
                })
                .unwrap_or_else(|| HOST.into()),
            path: parsed.path().unwrap_or("/").into(),
            secure: parsed.secure().unwrap_or(false),
            http_only: parsed.http_only().unwrap_or(false),
            expires: parsed
                .max_age()
                .map(|age| Utc::now().timestamp() as f64 + age.whole_seconds() as f64)
                .or_else(|| parsed.expires_datetime().map(|t| t.unix_timestamp() as f64))
                .unwrap_or(-1.),
            partition_key: None,
        };
        if c.domain != HOST && c.domain != ".squarespace.com" && c.domain != format!(".{HOST}") {
            continue;
        }
        session.cookies.retain(|old| {
            !(old.name == c.name
                && old.domain.trim_start_matches('.') == c.domain.trim_start_matches('.')
                && old.path == c.path)
        });
        if cookie_allowed(&c, COLLECTIONS) || cookie_allowed(&c, "/config") {
            session.cookies.push(c);
        }
    }
}
fn html_crumb(body: &str) -> Option<String> {
    for (at, _) in body.match_indices("\"crumb\"") {
        let Some(rest) = body[at + 7..].trim_start().strip_prefix(':') else {
            continue;
        };
        let rest = rest.trim_start();
        if let Some(Ok(value)) = serde_json::Deserializer::from_str(rest)
            .into_iter::<String>()
            .next()
        {
            if safe_value(&value) {
                return Some(value);
            }
        }
    }
    None
}
fn collection_count(value: &Value) -> Result<usize> {
    if value.get("error").is_some() || value["success"] == false {
        return Err(
            "Squarespace did not grant read access. Reconnect with the site's editor account."
                .into(),
        );
    }
    let collections = value.get("collections").unwrap_or(value);
    let items: Vec<&Value> =
        match collections {
            Value::Array(items) => items.iter().collect(),
            Value::Object(items) if !items.is_empty() || value.get("collections").is_some() => {
                items.values().collect()
            }
            _ => return Err(
                "Squarespace returned an unexpected collection response. Reconnect and test again."
                    .into(),
            ),
        };
    if !items.iter().all(|v| {
        v.get("id")
            .is_some_and(|id| id.is_string() || id.is_number())
    }) {
        return Err(
            "Squarespace returned an unexpected collection response. No connection was verified."
                .into(),
        );
    }
    Ok(items.len())
}
fn verified_message(count: usize, session: &Session) -> String {
    let expiry = session
        .cookies
        .iter()
        .filter(|c| c.name == "member-session" && c.expires > 0.)
        .map(|c| c.expires as i64)
        .min()
        .and_then(|expiry| chrono::DateTime::from_timestamp(expiry, 0))
        .map(|date| format!(" Browser expiry: {}.", date.to_rfc3339()))
        .unwrap_or_default();
    format!(
        "Squarespace read-only access verified for {HOST}: {count} collections readable. Simultaneous browser/API verification passed.{expiry}"
    )
}

async fn browser_collections(browser: &mut Browser, page: &str, api: &str) -> Result<usize> {
    // The expression is fixed except for our internal API origin, never frontend-supplied code.
    // It returns API JSON for Rust validation; it never reads document.cookie or any Google page.
    let origin = url::Url::parse(api)
        .map_err(|_| "Invalid Squarespace site origin")?
        .origin()
        .ascii_serialization();
    let expression=format!("(async()=>{{if(location.origin!=={})return {{status:0}};const response=await fetch({},{{credentials:'include',cache:'no-store'}});return {{status:response.status,body:await response.json()}};}})()",serde_json::to_string(&origin).map_err(|_|"Invalid origin")?,serde_json::to_string(COLLECTIONS).map_err(|_|"Invalid collections path")?);
    let result = browser
        .call(
            "Runtime.evaluate",
            json!({"expression":expression,"awaitPromise":true,"returnByValue":true}),
            Some(page),
        )
        .await?;
    if result.get("exceptionDetails").is_some() {
        return Err("Browser could not perform the read-only Squarespace check".into());
    }
    let value = &result["result"]["value"];
    if value["status"].as_u64() != Some(200) {
        return Err("Browser did not authenticate to the Squarespace site".into());
    }
    if value["body"]["crumbFail"] == true {
        return Err("Browser session crumb was rejected".into());
    }
    collection_count(&value["body"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use std::{collections::HashMap, sync::Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[derive(Default)]
    struct Vault(Mutex<HashMap<String, String>>);
    impl CredentialStore for Vault {
        fn read(&self, name: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(name).cloned())
        }
        fn write(&self, name: &str, value: &str) -> Result<()> {
            let mut values = self.0.lock().unwrap();
            if value.is_empty() {
                values.remove(name);
            } else {
                values.insert(name.into(), value.into());
            }
            Ok(())
        }
    }
    fn c(name: &str, value: &str, domain: &str) -> SiteCookie {
        SiteCookie {
            name: name.into(),
            value: value.into(),
            domain: domain.into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            expires: -1.,
            partition_key: None,
        }
    }
    fn session() -> Session {
        Session {
            site: SITE.into(),
            cookies: vec![
                c("member-session", "fixture-member", HOST),
                c("crumb", "fixture-crumb", HOST),
            ],
            user_agent: "fixture-browser".into(),
            captured_at: "2026-12-15T00:00:00Z".into(),
            simultaneous_verified: true,
        }
    }
    fn adapter() -> (Squarespace, Arc<Vault>) {
        let vault = Arc::new(Vault::default());
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .unwrap();
        (Squarespace::new(client, vault.clone()), vault)
    }
    async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 2048];
        while !bytes.windows(4).any(|v| v == b"\r\n\r\n") {
            let n = socket.read(&mut buffer).await.unwrap();
            assert!(n > 0);
            bytes.extend_from_slice(&buffer[..n]);
            assert!(bytes.len() < 32768);
        }
        String::from_utf8(bytes).unwrap()
    }
    struct Reply {
        path: &'static str,
        status: u16,
        headers: Vec<&'static str>,
        body: &'static str,
    }
    async fn server(replies: Vec<Reply>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let mut requests = Vec::new();
            for reply in replies {
                let (mut socket, _) =
                    tokio::time::timeout(Duration::from_secs(5), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                let request = read_request(&mut socket).await;
                assert!(request.starts_with(&format!("GET {} HTTP/1.1", reply.path)));
                requests.push(request);
                socket.write_all(format!("HTTP/1.1 {} Test\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n{}",reply.status,reply.body.len(),reply.headers.iter().map(|h|format!("{h}\r\n")).collect::<String>(),reply.body).as_bytes()).await.unwrap();
            }
            requests
        });
        (url, handle)
    }
    fn ok() -> Reply {
        Reply {
            path: COLLECTIONS,
            status: 200,
            headers: vec!["Content-Type: application/json"],
            body: r#"{"collections":[{"id":"fixture-collection","title":"Fixture"}]}"#,
        }
    }
    #[tokio::test]
    async fn inspection_reads_latest_full_template_without_any_write() {
        let (mut a, _) = adapter();
        a.persist(&session()).unwrap();
        let (url, server) = server(vec![ok(), Reply {
            path: "/api/content/blogs/5bbbdc809140b782d10ee6ca/posts?limit=20&fields=addedOn,publishOn,body,author,title,urlId,fullUrl,likeCount,collectionId,id,coverImageUrl,recordType,contentType,commentCount,workflowState,recordTypeLabel,updatedOn", status:200,headers:vec![],
            body:r#"{"items":[{"id":"111111111111111111111111","addedOn":10,"workflowState":1},{"id":"222222222222222222222222","addedOn":20,"workflowState":1}]}"#,
        }, Reply { path:"/api/content/blogs/5bbbdc809140b782d10ee6ca/text-posts/222222222222222222222222",status:200,headers:vec![],
            body:r#"{"id":"222222222222222222222222","title":"Latest","collectionId":"5bbbdc809140b782d10ee6ca","body":{"html":"preserved footer"},"excerpt":{"html":"preserved excerpt"}}"#,
        }]).await;
        a.api = url;
        let result = a
            .inspect_template("5bbbdc809140b782d10ee6ca", "")
            .await
            .unwrap();
        assert_eq!(result["itemId"], "222222222222222222222222");
        assert_eq!(result["post"]["body"]["html"], "preserved footer");
        assert!(!result.to_string().contains("fixture-member"));
        assert_eq!(server.await.unwrap().len(), 3);
    }
    #[test]
    fn captures_only_applicable_site_cookies_including_http_only() {
        let mut s = session();
        s.cookies.extend([
            c("google-session", "do-not-capture-google", ".google.com"),
            c(
                "other-site",
                "do-not-capture-other",
                "another.squarespace.com",
            ),
            c(
                "evil",
                "do-not-capture-suffix",
                ".squarespace.com.evil.invalid",
            ),
        ]);
        let mut expired = c("expired", "do-not-capture-expired", HOST);
        expired.expires = 0.;
        s.cookies.push(expired);
        let header = s.header(COLLECTIONS).unwrap();
        assert!(header.contains("member-session=fixture-member"));
        assert!(s.cookies[0].http_only);
        assert!(!header.contains("do-not-capture"));
        let (a, vault) = adapter();
        a.persist(&s).unwrap();
        assert!(!vault
            .read(SLOT)
            .unwrap()
            .unwrap()
            .contains("do-not-capture"));
    }
    #[test]
    fn rejects_header_injection_and_prefers_site_specific_crumb() {
        let mut s = session();
        s.cookies
            .push(c("crumb", "parent-crumb", ".squarespace.com"));
        s.cookies.push(c("bad\r\nname", "bad", HOST));
        s.cookies.push(c("bad-value", "bad;value", HOST));
        let header = s.header(COLLECTIONS).unwrap();
        assert_eq!(header.matches("crumb=").count(), 1);
        assert!(header.contains("crumb=fixture-crumb"));
        assert!(!header.contains("bad"));
        assert_eq!(s.crumb().as_deref(), Some("fixture-crumb"));
    }
    #[tokio::test]
    async fn real_read_only_test_requires_valid_api_response_and_no_secret_output() {
        let (mut a, vault) = adapter();
        a.persist(&session()).unwrap();
        let (url, server) = server(vec![ok()]).await;
        a.api = url;
        let message = a.test_connection().await.unwrap();
        assert!(message.contains("1 collections"));
        assert!(message.contains("Simultaneous"));
        assert!(!message.contains("fixture-member"));
        let requests = server.await.unwrap();
        assert!(requests[0]
            .to_lowercase()
            .contains("cookie: member-session=fixture-member; crumb=fixture-crumb"));
        assert!(vault.read(SLOT).unwrap().is_some());
    }
    #[tokio::test]
    async fn verified_session_is_reused_without_launching_a_browser() {
        let (mut a, _) = adapter();
        a.persist(&session()).unwrap();
        let (api, server) = server(vec![ok()]).await;
        a.api = api;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("must-not-launch");
        a.ensure_connection(&profile, |_| {}).await.unwrap();
        assert!(!profile.exists());
        assert_eq!(server.await.unwrap().len(), 1);
    }
    #[tokio::test]
    async fn cookie_presence_or_login_html_cannot_mark_connection_verified() {
        for response in [
            Reply {
                path: COLLECTIONS,
                status: 302,
                headers: vec!["Location: https://accounts.google.com/fixture"],
                body: "",
            },
            Reply {
                path: COLLECTIONS,
                status: 200,
                headers: vec!["Content-Type: text/html"],
                body: "<html>login</html>",
            },
            Reply {
                path: COLLECTIONS,
                status: 200,
                headers: vec![],
                body: r#"{"error":"private-response-must-not-leak"}"#,
            },
        ] {
            let (mut a, vault) = adapter();
            a.persist(&session()).unwrap();
            let original = vault.read(SLOT).unwrap();
            let (url, server) = server(vec![response]).await;
            a.api = url;
            let error = a.test_connection().await.unwrap_err();
            assert!(!error.contains("private-response"));
            assert_eq!(original, vault.read(SLOT).unwrap());
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn expired_session_never_sends_an_http_request() {
        let (a, vault) = adapter();
        let mut saved = session();
        saved.cookies[0].expires = 1.;
        vault
            .write(SLOT, &serde_json::to_string(&saved).unwrap())
            .unwrap();
        assert!(a.test_connection().await.unwrap_err().contains("expired"));
    }
    #[tokio::test]
    async fn manual_or_legacy_session_cannot_bypass_simultaneous_check() {
        let (mut a, vault) = adapter();
        let mut s = session();
        s.simultaneous_verified = false;
        a.persist(&s).unwrap();
        let (url, server) = server(vec![ok()]).await;
        a.api = url;
        assert!(a
            .test_connection()
            .await
            .unwrap_err()
            .contains("simultaneous browser/API use is not verified"));
        let saved: Session = serde_json::from_str(&vault.read(SLOT).unwrap().unwrap()).unwrap();
        assert!(!saved.simultaneous_verified);
        server.await.unwrap();
    }
    #[tokio::test]
    async fn repairs_crumb_and_persists_rotated_member_session() {
        let (mut a, vault) = adapter();
        a.persist(&session()).unwrap();
        let (url, server) = server(vec![
            Reply {
                path: COLLECTIONS,
                status: 200,
                headers: vec![],
                body: r#"{"crumbFail":true}"#,
            },
            Reply {
                path: "/config",
                status: 200,
                headers: vec![
                    "Set-Cookie: member-session=rotated-member; Path=/; Secure; HttpOnly",
                    "Set-Cookie: crumb=fresh%2Bcrumb; Path=/; Secure",
                ],
                body: "",
            },
            ok(),
        ])
        .await;
        a.api = url;
        a.test_connection().await.unwrap();
        let requests = server.await.unwrap();
        assert!(requests[2].contains("member-session=rotated-member"));
        assert!(requests[2]
            .to_lowercase()
            .contains("x-csrf-token: fresh+crumb"));
        let saved = vault.read(SLOT).unwrap().unwrap();
        assert!(saved.contains("rotated-member"));
        assert!(!saved.contains("fixture-member"));
    }
    #[tokio::test]
    async fn repairs_crumb_from_config_html_when_no_cookie_is_returned() {
        let (mut a, _) = adapter();
        a.persist(&session()).unwrap();
        let (url, server) = server(vec![
            Reply {
                path: COLLECTIONS,
                status: 200,
                headers: vec![],
                body: r#"{"crumbFail":true}"#,
            },
            Reply {
                path: "/config",
                status: 200,
                headers: vec![],
                body: r#"<script>const config={"crumb":"html-fresh"};</script>"#,
            },
            ok(),
        ])
        .await;
        a.api = url;
        a.test_connection().await.unwrap();
        assert!(server.await.unwrap()[2]
            .to_lowercase()
            .contains("x-csrf-token: html-fresh"));
    }
    #[tokio::test]
    async fn forgetting_connection_clears_only_squarespace_slots() {
        let (a, vault) = adapter();
        a.persist(&session()).unwrap();
        vault.write("squarespace-session", "legacy").unwrap();
        vault.write("squarespace-crumb", "legacy").unwrap();
        vault.write("google-drive", "preserve-google").unwrap();
        a.save_credential(SLOT, "").await.unwrap();
        assert!(vault.read(SLOT).unwrap().is_none());
        assert!(vault.read("squarespace-session").unwrap().is_none());
        assert_eq!(
            vault.read("google-drive").unwrap().as_deref(),
            Some("preserve-google")
        );
    }
    async fn overlap_fixture(
        browser_ok: bool,
    ) -> (
        Squarespace,
        Browser,
        Arc<Vault>,
        tokio::task::JoinHandle<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}", http.local_addr().unwrap());
        let hgate = gate.clone();
        let http_server = tokio::spawn(async move {
            let (mut socket, _) = http.accept().await.unwrap();
            let request = read_request(&mut socket).await;
            assert!(request.starts_with(&format!("GET {COLLECTIONS} HTTP/1.1")));
            hgate.wait().await;
            let body = r#"{"collections":[{"id":"fixture"}]}"#;
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });
        let ws = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_url = format!("ws://{}", ws.local_addr().unwrap());
        let ws_server = tokio::spawn(async move {
            let (socket, _) = ws.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
            let message = socket.next().await.unwrap().unwrap();
            let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            assert_eq!(request["method"], "Runtime.evaluate");
            let expression = request["params"]["expression"].as_str().unwrap();
            assert!(expression.contains("credentials:'include'"));
            assert!(!expression.contains("document.cookie"));
            gate.wait().await;
            let status = if browser_ok { 200 } else { 401 };
            socket.send(tokio_tungstenite::tungstenite::Message::Text(json!({"id":request["id"],"result":{"result":{"value":{"status":status,"body":{"collections":[{"id":"fixture"}]}}}}}).to_string().into())).await.unwrap();
        });
        let (socket, _) = tokio_tungstenite::connect_async(ws_url).await.unwrap();
        let (mut a, vault) = adapter();
        a.api = api;
        (
            a,
            Browser::from_socket(socket),
            vault,
            http_server,
            ws_server,
        )
    }
    #[tokio::test]
    async fn simultaneous_check_really_overlaps_browser_and_backend_requests() {
        let (a, mut browser, vault, http, ws) = overlap_fixture(true).await;
        let mut s = session();
        s.simultaneous_verified = false;
        tokio::time::timeout(
            Duration::from_secs(3),
            a.verify_overlap(&mut s, &mut browser, "fixture-session"),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(vault.read(SLOT).unwrap().is_none());
        http.await.unwrap();
        ws.await.unwrap();
    }
    #[tokio::test]
    async fn failed_overlap_is_not_an_authenticated_connection() {
        let (a, mut browser, vault, http, ws) = overlap_fixture(false).await;
        let mut s = session();
        s.simultaneous_verified = false;
        let error = tokio::time::timeout(
            Duration::from_secs(3),
            a.verify_overlap(&mut s, &mut browser, "fixture-session"),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(error.contains("Simultaneous use failed"));
        assert!(!s.simultaneous_verified);
        assert!(vault.read(SLOT).unwrap().is_none());
        http.await.unwrap();
        ws.await.unwrap();
    }
}

#[cfg(all(test, target_os = "macos"))]
mod chrome_smoke {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[derive(Default)]
    struct Vault(Mutex<HashMap<String, String>>);
    impl CredentialStore for Vault {
        fn read(&self, key: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn write(&self, key: &str, value: &str) -> Result<()> {
            self.0.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }
    }
    #[tokio::test]
    #[ignore = "Requires installed Chrome; isolated headless profile, no user credentials"]
    async fn installed_chrome_captures_http_only_site_cookies_without_google_cookies() {
        let dir = tempfile::tempdir().unwrap();
        let mut browser = Browser::launch(dir.path(), true).await.unwrap();
        let page = browser.page("about:blank").await.unwrap();
        for (url, name, value) in [
            (SITE, "member-session", "fixture-member"),
            (
                "https://accounts.google.com",
                "fixture-google",
                "fixture-google-secret",
            ),
        ] {
            browser.call("Network.setCookie",json!({"url":url,"name":name,"value":value,"path":"/","secure":true,"httpOnly":true}),Some(&page)).await.unwrap();
        }
        let captured = browser
            .call(
                "Network.getCookies",
                json!({"urls":[format!("{SITE}{COLLECTIONS}")]}),
                Some(&page),
            )
            .await
            .unwrap();
        let cookies: Vec<SiteCookie> = serde_json::from_value(captured["cookies"].clone()).unwrap();
        let member = cookies.iter().find(|c| c.name == "member-session").unwrap();
        assert!(member.http_only);
        assert_eq!(member.value, "fixture-member");
        assert!(!cookies.iter().any(|c| c.name == "fixture-google"));
        browser.close().await.unwrap();
    }
    #[tokio::test]
    #[ignore = "Requires installed Chrome; concurrent localhost browser/API fixture, no user credentials"]
    async fn installed_chrome_and_native_http_read_simultaneously() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://localhost:{}", listener.local_addr().unwrap().port());
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        let done = Arc::new(tokio::sync::Notify::new());
        let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = completed.clone();
        let server = tokio::spawn(async move {
            let mut handlers = Vec::new();
            loop {
                tokio::select! {
                    accepted=listener.accept()=>{let(mut socket,_)=accepted.unwrap();let gate=gate.clone();let done=done.clone();let completed=completed.clone();handlers.push(tokio::spawn(async move{
                        let mut bytes=Vec::new();let mut buffer=[0_u8;4096];while !bytes.windows(4).any(|w|w==b"\r\n\r\n"){let n=socket.read(&mut buffer).await.unwrap();if n==0{return}bytes.extend_from_slice(&buffer[..n]);}
                        let head=String::from_utf8(bytes).unwrap();
                        if head.starts_with(&format!("GET {COLLECTIONS} ")){assert!(head.contains("member-session=fixture-member"));gate.wait().await;let body=r#"{"collections":[{"id":"fixture"}]}"#;socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();if completed.fetch_add(1,Ordering::SeqCst)==1{done.notify_one();}}
                        else{let body="<html><title>Local fixture</title></html>";let _=socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await;}
                    }));},_ = done.notified()=>break
                }
            }
            for handler in handlers {
                handler.await.unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let mut browser = Browser::launch(dir.path(), true).await.unwrap();
        let page = browser.page(&format!("{api}/config/pages")).await.unwrap();
        for (name, value, http_only) in [
            ("member-session", "fixture-member", true),
            ("crumb", "fixture-crumb", false),
        ] {
            browser
                .call(
                    "Network.setCookie",
                    json!({"url":api,"name":name,"value":value,"path":"/","httpOnly":http_only}),
                    Some(&page),
                )
                .await
                .unwrap();
        }
        let mut loaded = false;
        let mut last_origin = Value::Null;
        for _ in 0..100 {
            let result = browser
                .call(
                    "Runtime.evaluate",
                    json!({"expression":"location.origin","returnByValue":true}),
                    Some(&page),
                )
                .await
                .unwrap();
            last_origin = result.clone();
            if result["result"]["value"].as_str() == Some(&api) {
                loaded = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(loaded, "Local Chrome fixture did not load: {last_origin}");
        let mut adapter = Squarespace::new(
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            Arc::new(Vault::default()),
        );
        adapter.api = api;
        let cookie = |name: &str, value: &str| SiteCookie {
            name: name.into(),
            value: value.into(),
            domain: HOST.into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            expires: -1.,
            partition_key: None,
        };
        let mut session = Session {
            site: SITE.into(),
            cookies: vec![
                cookie("member-session", "fixture-member"),
                cookie("crumb", "fixture-crumb"),
            ],
            user_agent: "fixture".into(),
            captured_at: Utc::now().to_rfc3339(),
            simultaneous_verified: false,
        };
        let result = tokio::time::timeout(
            Duration::from_secs(8),
            adapter.verify_overlap(&mut session, &mut browser, &page),
        )
        .await;
        browser.close().await.unwrap();
        result.unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }
}
