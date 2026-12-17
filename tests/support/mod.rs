//! Real Plexus connections, with a scripted Ardia peer on a private Unix socket.
use plexus::{Caller, Connection, Server, pair};
use plexus_ardia::{Access, Browser, Role, server};
use serde_json::{Value, json};
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::time::timeout;

pub const WAIT: Duration = Duration::from_secs(3);
pub type Peer = BufReader<UnixStream>;

pub struct Site {
    pub dir: TempDir,
    pub listener: UnixListener,
    pub access: Access,
    pub server: Arc<Server>,
}

pub fn connect(server: &Arc<Server>, who: &str) -> Connection {
    let (near, far) = pair();
    tokio::spawn(server.serve_as(far, Caller::new(who)));
    let (conn, driver) = Connection::new(near, None);
    tokio::spawn(driver);
    conn
}

impl Site {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), Permissions::from_mode(0o700)).unwrap();
        let listener = UnixListener::bind(dir.path().join("ArdiaControl.sock")).unwrap();
        let access = Access::default();
        access.grant("reader", Role::Reader);
        access.grant("operator", Role::Operator);
        let server = Arc::new(server(Browser::new(dir.path()), access.clone()));
        Self {
            dir,
            listener,
            access,
            server,
        }
    }
    pub fn client(&self, who: &str) -> Connection {
        connect(&self.server, who)
    }

    pub async fn handshake(&self) -> Peer {
        let (socket, _) = timeout(WAIT, self.listener.accept())
            .await
            .expect("expected Ardia connection")
            .unwrap();
        let mut peer = BufReader::new(socket);
        let hello = next(&mut peer).await;
        assert_eq!(
            hello,
            json!({"id":1,"method":"hello","params":{"protocol":4}})
        );
        peer
    }

    pub async fn request(&self, method: &str) -> (Peer, Value) {
        let mut peer = self.handshake().await;
        write(&mut peer,json!({"id":1,"result":{"app":"Ardia","version":"0.2.51","protocol":4,"minClientProtocol":4}})).await;
        let req = next(&mut peer).await;
        assert_eq!(req["id"], 2);
        assert_eq!(req["method"], method);
        (peer, req["params"].clone())
    }

    pub async fn answer(&self, method: &str, value: Value) -> Value {
        let (mut peer, params) = self.request(method).await;
        write(&mut peer, json!({"id":2,"result":value})).await;
        params
    }
    pub async fn untouched(&self) {
        assert!(
            timeout(Duration::from_millis(25), self.listener.accept())
                .await
                .is_err(),
            "unexpected browser access"
        );
    }
}

pub async fn next(peer: &mut Peer) -> Value {
    let mut text = String::new();
    timeout(WAIT, peer.read_line(&mut text))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_str(&text).unwrap()
}
pub async fn write(peer: &mut Peer, value: Value) {
    peer.get_mut()
        .write_all(format!("{value}\n").as_bytes())
        .await
        .unwrap();
}
pub async fn ended(peer: &mut Peer) {
    let mut bytes = Vec::new();
    let n = timeout(WAIT, peer.read_until(b'\n', &mut bytes))
        .await
        .expect("Ardia socket still open")
        .unwrap();
    assert_eq!(n, 0, "unexpected subsequent request");
}
pub async fn call(conn: &Connection, method: &str, params: Value) -> Value {
    let v = timeout(WAIT, conn.call(method, params))
        .await
        .expect("call timed out")
        .unwrap();
    serde_json::from_str(v.get()).unwrap()
}
pub async fn fail(conn: &Connection, method: &str, params: Value, code: &str) {
    let err = timeout(WAIT, conn.call(method, params))
        .await
        .expect("call timed out")
        .unwrap_err();
    assert_eq!(
        err.code(),
        Some(code),
        "wrong failure for {method}: {err:?}"
    );
}
