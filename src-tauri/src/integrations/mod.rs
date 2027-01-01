pub mod backblaze;
pub mod downloadall;
pub mod google;
pub mod readback;
pub mod squarespace;
mod squarespace_browser;
mod squarespace_content;
pub mod squarespace_plan;
pub mod torah_anytime;
pub mod torah_shorts;
pub mod torah_workflow;
use crate::jobs::Failure;
pub async fn response(
    response: std::result::Result<reqwest::Response, reqwest::Error>,
) -> std::result::Result<reqwest::Response, Failure> {
    let r = response
        .map_err(|_| Failure::transient("Network request failed. Check connectivity and retry."))?;
    if r.status().is_success() || r.status().as_u16() == 308 {
        return Ok(r);
    }
    let status = r.status().as_u16();
    Err(if status == 401 || status == 403 {
        Failure::permanent(format!("Authorization or permissions rejected (HTTP {status}). Reconnect this destination in Settings."))
    } else if status == 429 || status >= 500 {
        Failure::transient(format!("Service temporarily unavailable (HTTP {status})."))
    } else {
        Failure::permanent(format!("Service rejected the operation (HTTP {status}). Review configuration and required fields."))
    })
}
pub fn trusted_url(value: &str, domain: &str) -> std::result::Result<url::Url, Failure> {
    let url = url::Url::parse(value).map_err(|_| Failure::permanent("Invalid service URL"))?;
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https"
        || !(host == domain || host.ends_with(&format!(".{domain}")))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Failure::permanent("Untrusted service URL was rejected"));
    }
    Ok(url)
}
