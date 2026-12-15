//! Narrow CDP transport for an app-owned Chrome profile. No browser scripts or password automation.
use crate::domain::Result;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    net::TcpStream,
    process::{Child, Command},
};
use tokio_tungstenite::{tungstenite::Message, MaybeTlsStream, WebSocketStream};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub(super) struct Browser {
    socket: Socket,
    next_id: u64,
    child: Option<Child>,
}
impl Browser {
    #[cfg(test)]
    pub(super) fn from_socket(socket: Socket) -> Self {
        Self {
            socket,
            next_id: 0,
            child: None,
        }
    }
    /// Google sign-in runs without CDP. Only after the user closes Chrome do we
    /// reopen this app-owned profile for the separately verified capture phase.
    pub(super) async fn interactive_login(
        profile: &Path,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> Result<()> {
        tokio::fs::create_dir_all(profile)
            .await
            .map_err(|_| "Cannot create the dedicated Squarespace Chrome profile")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(profile, std::fs::Permissions::from_mode(0o700))
                .await
                .map_err(|_| "Cannot protect the Squarespace browser profile")?;
        }
        // Close only an old app-owned debugging instance, never personal Chrome.
        let endpoint = profile.join("DevToolsActivePort");
        if let Ok(text) = tokio::fs::read_to_string(&endpoint).await {
            if let Ok(socket) = connect_endpoint(&text).await {
                let mut old = Self {
                    socket,
                    next_id: 0,
                    child: None,
                };
                old.close().await?;
            }
        }
        let _ = tokio::fs::remove_file(endpoint).await;
        let mut child = Command::new(chrome_binary()?)
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-sync",
                "https://rabbiorlofsky.squarespace.com/config/pages",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "Could not open Chrome for manual Squarespace sign-in")?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
        loop {
            if cancelled.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = child.kill().await;
                return Err("Squarespace sign-in cancelled. Saved credentials were kept.".into());
            }
            if let Some(status) = child
                .try_wait()
                .map_err(|_| "Cannot check the login browser")?
            {
                return if status.success() {
                    Ok(())
                } else {
                    Err("The dedicated sign-in browser could not finish. Close its windows and reconnect.".into())
                };
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = child.kill().await;
                return Err("Sign-in timed out. Reconnect, sign in, then quit the dedicated Chrome instance (Command-Q) to continue.".into());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    pub(super) async fn launch(profile: &Path, headless: bool) -> Result<Self> {
        tokio::fs::create_dir_all(profile)
            .await
            .map_err(|_| "Cannot create the dedicated Squarespace Chrome profile")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(profile, std::fs::Permissions::from_mode(0o700))
                .await
                .map_err(|_| "Cannot protect the Squarespace browser profile")?;
        }
        let endpoint = profile.join("DevToolsActivePort");
        if let Ok(text) = tokio::fs::read_to_string(&endpoint).await {
            if let Ok(socket) = connect_endpoint(&text).await {
                return Ok(Self {
                    socket,
                    next_id: 0,
                    child: None,
                });
            }
        }
        let _ = tokio::fs::remove_file(&endpoint).await;
        let mut command = Command::new(chrome_binary()?);
        command
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--remote-debugging-port=0",
                "--remote-debugging-address=127.0.0.1",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-sync",
            ]);
        if headless {
            command.args(["--headless=new", "--no-proxy-server"]);
        }
        let mut child = command
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "Could not launch Google Chrome for Squarespace sign-in")?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while tokio::time::Instant::now() < deadline {
            if child
                .try_wait()
                .map_err(|_| "Could not check the Squarespace Chrome process")?
                .is_some()
            {
                return Err("The dedicated Chrome profile is busy or Chrome could not start. Close its Squarespace window and reconnect.".into());
            }
            if let Ok(text) = tokio::fs::read_to_string(&endpoint).await {
                if let Ok(socket) = connect_endpoint(&text).await {
                    return Ok(Self {
                        socket,
                        next_id: 0,
                        child: Some(child),
                    });
                }
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Err("Timed out starting the Squarespace login browser. Close its dedicated window and reconnect.".into())
    }
    pub(super) async fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let mut message = json!({"id":id,"method":method,"params":params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        tokio::time::timeout(Duration::from_secs(8), async {
            self.socket
                .send(Message::Text(message.to_string().into()))
                .await
                .map_err(|_| "The Squarespace Chrome connection closed")?;
            while let Some(message) = self.socket.next().await {
                match message.map_err(|_| "The Squarespace Chrome connection closed")? {
                    Message::Text(text) => {
                        let reply: Value = serde_json::from_str(&text)
                            .map_err(|_| "Chrome returned an invalid protocol response")?;
                        if reply["id"] == id {
                            if reply.get("error").is_some() {
                                return Err(
                                    "Chrome could not complete the Squarespace session request."
                                        .into(),
                                );
                            }
                            return Ok(reply["result"].clone());
                        }
                    }
                    Message::Ping(bytes) => {
                        self.socket
                            .send(Message::Pong(bytes))
                            .await
                            .map_err(|_| "The Squarespace Chrome connection closed")?;
                    }
                    Message::Close(_) => {
                        return Err(
                            "Squarespace sign-in browser was closed. Reconnect to try again."
                                .into(),
                        )
                    }
                    _ => {}
                }
            }
            Err("Squarespace sign-in browser was closed. Reconnect to try again.".into())
        })
        .await
        .map_err(|_| "Squarespace Chrome request timed out")?
    }
    pub(super) async fn page(&mut self, url: &str) -> Result<String> {
        let targets = self.call("Target.getTargets", json!({}), None).await?;
        let target = targets["targetInfos"]
            .as_array()
            .and_then(|items| items.iter().find(|target| target["type"] == "page"))
            .and_then(|target| target["targetId"].as_str())
            .map(str::to_string);
        let target = match target {
            Some(target) => target,
            None => self
                .call("Target.createTarget", json!({"url":"about:blank"}), None)
                .await?["targetId"]
                .as_str()
                .ok_or("Chrome returned no login target")?
                .into(),
        };
        let attached = self
            .call(
                "Target.attachToTarget",
                json!({"targetId":target,"flatten":true}),
                None,
            )
            .await?;
        let session = attached["sessionId"]
            .as_str()
            .ok_or("Chrome returned no login session")?
            .to_string();
        let navigation = self
            .call("Page.navigate", json!({"url":url}), Some(&session))
            .await?;
        if navigation.get("errorText").is_some() {
            if navigation["errorText"] == "net::ERR_BLOCKED_BY_ADMINISTRATOR" {
                return Err("Chrome policy blocked the sign-in page. Check that Squarespace and Google sign-in are allowed in Chrome.".into());
            }
            return Err(
                "Chrome could not load the sign-in page. Check connectivity and reconnect.".into(),
            );
        }
        Ok(session)
    }
    pub(super) async fn close(&mut self) -> Result<()> {
        let address = match self.socket.get_ref() {
            MaybeTlsStream::Plain(stream) => stream.peer_addr().ok(),
            _ => None,
        };
        let _ = self.call("Browser.close", json!({}), None).await;
        if let Some(child) = &mut self.child {
            if tokio::time::timeout(Duration::from_secs(3), child.wait())
                .await
                .is_err()
            {
                child.kill().await.map_err(|_| {
                    "Close the dedicated Squarespace Chrome window before reconnecting"
                })?;
            }
        }
        if let Some(address) = address {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            while tokio::time::Instant::now() < deadline {
                if TcpStream::connect(address).await.is_err() {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            return Err("The dedicated Chrome connection did not close. Close its window and reconnect; authentication is not marked complete.".into());
        }
        Err(
            "The dedicated Chrome connection could not be verified closed. Reconnect to try again."
                .into(),
        )
    }
}
async fn connect_endpoint(text: &str) -> Result<Socket> {
    let mut lines = text.lines();
    let port: u16 = lines
        .next()
        .ok_or("Missing Chrome debug port")?
        .parse()
        .map_err(|_| "Invalid Chrome debug port")?;
    let path = lines.next().ok_or("Missing Chrome debug path")?;
    if port == 0
        || !path.starts_with("/devtools/browser/")
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-_".contains(&b))
    {
        return Err("Invalid local Chrome debugging endpoint".into());
    }
    let url = format!("ws://127.0.0.1:{port}{path}");
    let (socket, _) = tokio::time::timeout(
        Duration::from_secs(2),
        tokio_tungstenite::connect_async(&url),
    )
    .await
    .map_err(|_| "Chrome debugging connection timed out")?
    .map_err(|_| "Cannot connect to the dedicated Chrome profile")?;
    Ok(socket)
}
fn chrome_binary() -> Result<PathBuf> {
    let mut candidates = vec![PathBuf::from(
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    )];
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(
            PathBuf::from(home).join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
        );
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .ok_or("Install Google Chrome in Applications to use Squarespace browser sign-in.".into())
}
