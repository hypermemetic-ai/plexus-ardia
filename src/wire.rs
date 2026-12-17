//! A dedicated connection per operation. Dropping the future also drops its
//! socket, including when an event reader is cancelled or a grant expires.
use rustix::process::geteuid;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;

pub(crate) const PROTOCOL: u32 = 4;
const MAX_FRAME: usize = 8 * 1024 * 1024;
const CONNECT: Duration = Duration::from_secs(6);
const REQUEST: Duration = Duration::from_secs(12);

#[derive(Debug)]
pub(crate) enum Fault {
    Invalid(&'static str),
    UnsafeDirectory,
    Unavailable,
    Incompatible,
    TimedOut,
    Malformed,
    TooLarge,
    Busy,
    Missing,
    Denied,
    Rejected,
    NotDelivered,
    ConfirmationRequired,
    HandoffUnavailable,
}

pub(crate) type Result<T> = std::result::Result<T, Fault>;

/// A host-selected Ardia data directory. Every profile in this directory
/// belongs to the same trust boundary. No RPC can change this selection.
#[derive(Clone)]
pub struct Browser {
    directory: Arc<PathBuf>,
    calls: Arc<Semaphore>,
    subscriptions: Arc<Semaphore>,
}

pub(crate) struct Session {
    reader: BufReader<UnixStream>,
    _permit: OwnedSemaphorePermit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hello {
    app: String,
    protocol: u32,
    min_client_protocol: u32,
    version: String,
}

pub(crate) fn decode<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| Fault::Malformed)
}

pub(crate) fn verify_tab(value: &Value, tab: &str) -> Result<()> {
    if value["tab"] != tab {
        return Err(Fault::Malformed);
    }
    Ok(())
}

impl Browser {
    /// Configure a dedicated data directory. No connection is made until
    /// an authorized call, so discovery works while the browser is offline.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: Arc::new(directory.into()),
            calls: Arc::new(Semaphore::new(16)),
            subscriptions: Arc::new(Semaphore::new(8)),
        }
    }

    fn socket(&self) -> Result<PathBuf> {
        let dir: &Path = self.directory.as_path();
        let meta = std::fs::symlink_metadata(dir).map_err(|_| Fault::Unavailable)?;
        if !dir.is_absolute()
            || !meta.is_dir()
            || meta.uid() != geteuid().as_raw()
            || meta.mode() & 0o077 != 0
        {
            return Err(Fault::UnsafeDirectory);
        }
        let path = dir.join("ArdiaControl.sock");
        let meta = std::fs::symlink_metadata(&path).map_err(|_| Fault::Unavailable)?;
        if !meta.file_type().is_socket() || meta.uid() != geteuid().as_raw() {
            return Err(Fault::UnsafeDirectory);
        }
        Ok(path)
    }

    async fn connect(&self, pool: &Arc<Semaphore>) -> Result<Session> {
        let permit = pool.clone().try_acquire_owned().map_err(|_| Fault::Busy)?;
        timeout(CONNECT, async {
            let socket = UnixStream::connect(self.socket()?)
                .await
                .map_err(|_| Fault::Unavailable)?;
            if socket
                .peer_cred()
                .map_err(|_| Fault::UnsafeDirectory)?
                .uid()
                != geteuid().as_raw()
            {
                return Err(Fault::UnsafeDirectory);
            }
            let mut session = Session {
                reader: BufReader::new(socket),
                _permit: permit,
            };
            let hello: Hello = decode(
                session
                    .exchange(1, "hello", json!({"protocol": PROTOCOL}))
                    .await?,
            )?;
            if hello.app != "Ardia"
                || hello.protocol < PROTOCOL
                || hello.min_client_protocol > PROTOCOL
            {
                return Err(Fault::Incompatible);
            }
            if hello.version.is_empty() {
                return Err(Fault::Malformed);
            }
            Ok(session)
        })
        .await
        .map_err(|_| Fault::TimedOut)?
    }

    pub(crate) async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.call_for(method, params, REQUEST).await
    }

    pub(crate) async fn call_for(
        &self,
        method: &str,
        params: Value,
        duration: Duration,
    ) -> Result<Value> {
        let mut session = self.connect(&self.calls).await?;
        // No retries. The browser might have executed a write even if the
        // response never arrived.
        timeout(duration, session.exchange(2, method, params))
            .await
            .map_err(|_| Fault::TimedOut)?
    }

    pub(crate) async fn subscribe(&self) -> Result<Session> {
        let mut session = self.connect(&self.subscriptions).await?;
        let topics =
            json!({"events": ["tab.opened", "tab.navigated", "tab.closed"], "fullUrls": false});
        let reply = timeout(REQUEST, session.exchange(2, "subscribe", topics))
            .await
            .map_err(|_| Fault::TimedOut)??;
        if reply["ok"] != true {
            return Err(Fault::Rejected);
        }
        Ok(session)
    }
}

impl Session {
    pub(crate) async fn frame(&mut self) -> Result<Value> {
        // Keep all subsequent frames in the same BufReader. A subscription
        // acknowledgment and its first events may arrive in a single read.
        let mut line = Vec::new();
        let len = (&mut self.reader)
            .take((MAX_FRAME + 1) as u64)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| Fault::Unavailable)?;
        if len > MAX_FRAME {
            return Err(Fault::TooLarge);
        }
        if len == 0 || line.last() != Some(&b'\n') {
            return Err(Fault::Unavailable);
        }
        serde_json::from_slice(&line).map_err(|_| Fault::Malformed)
    }

    async fn exchange(&mut self, id: u32, method: &str, params: Value) -> Result<Value> {
        let mut request = serde_json::to_vec(&json!({"id":id,"method":method,"params":params}))
            .map_err(|_| Fault::Malformed)?;
        request.push(b'\n');
        self.reader
            .get_mut()
            .write_all(&request)
            .await
            .map_err(|_| Fault::Unavailable)?;
        let mut reply = self.frame().await?;
        if reply["id"] != id
            && !(reply.get("id") == Some(&Value::Null) && reply.get("error").is_some())
        {
            return Err(Fault::Malformed);
        }
        // Browser messages can quote URLs, arguments and page text. Only
        // propagate a known category to callers and never log the frame.
        if let Some(error) = reply.get("error") {
            return Err(match error["code"].as_str() {
                Some("refused") if method == "tabs.handoff" => Fault::HandoffUnavailable,
                Some("busy") => Fault::Busy,
                Some("no_window" | "no_tab" | "not_found") => Fault::Missing,
                Some("denied" | "forbidden" | "unauthorized" | "control_disabled") => Fault::Denied,
                Some("unknown_method" | "unsupported" | "protocol_mismatch" | "not_supported") => {
                    Fault::Incompatible
                }
                Some("timeout") => Fault::TimedOut,
                Some(_) => Fault::Rejected,
                None => Fault::Malformed,
            });
        }
        if reply["result"].is_null() {
            return Err(Fault::Malformed);
        }
        Ok(reply["result"].take())
    }
}
