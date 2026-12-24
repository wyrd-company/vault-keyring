//! Reaching OpenBao: over a Unix socket, and with nothing taken from the
//! process's own environment.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::Method;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UnixListener};
use vault_keyring::config::{self, Inputs, SecretSetting, SecretSource};
use vault_keyring::item::{Attributes, ItemId};
use vault_keyring::store::kv::KvStore;
use vault_keyring::store::{Store, StoreError};
use vault_keyring::vault::{VaultAddress, VaultAuth, VaultConnection};

const TIMEOUT: Duration = Duration::from_secs(5);

/// The requests a stand-in for OpenBao received: the first line and headers.
type Requests = Arc<Mutex<Vec<String>>>;

/// Answers every request with a status and `body`.
async fn serve_answer(status: &'static str, body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = [0; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut request).await;
            let answer = format!("HTTP/1.1 {status}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len());
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    address
}

/// Answers one connection's requests with 200, or 403 to the token `old`.
async fn answer(stream: impl AsyncRead + AsyncWrite + Unpin, requests: Requests) {
    let mut stream = BufReader::new(stream);
    loop {
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            if stream.read_line(&mut head).await.unwrap_or(0) == 0 {
                return;
            }
        }
        let status = if head.contains("x-vault-token: old") { "403 Forbidden" } else { "200 OK" };
        requests.lock().unwrap().push(head);
        let _ = stream.write_all(format!("HTTP/1.1 {status}\r\ncontent-length: 2\r\n\r\n{{}}").as_bytes()).await;
    }
}

fn serve_socket(path: &std::path::Path) -> Requests {
    let listener = UnixListener::bind(path).unwrap();
    let requests = Requests::default();
    let served = requests.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer(stream, served.clone()));
        }
    });
    requests
}

async fn serve_tcp() -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let requests = Requests::default();
    let served = requests.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer(stream, served.clone()));
        }
    });
    (address, requests)
}

#[tokio::test]
async fn a_socket_is_reached_from_a_relative_address_and_from_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let requests = serve_socket(&dir.path().join("bao.sock"));
    let file = dir.path().join("config.yml");
    // The CA file does not exist, and a socket never needs it.
    let rest = "ca-file: missing.pem, auth: { mode: none } }\nprivate: { mount: kv, path: a }";
    let mut inputs = Inputs { cwd: dir.path().to_path_buf(), config_path: Some(file.clone()), ..Inputs::default() };

    std::fs::write(&file, format!("vault: {{ address: 'unix://bao.sock', {rest}")).unwrap();
    let from_file = config::load(&inputs).unwrap().0;
    std::fs::write(&file, "private: { mount: kv, path: a }").unwrap();
    inputs.env.insert("BAO_ADDR".to_owned(), format!("unix://{}", dir.path().join("bao.sock").display()));
    inputs.env.insert("VAULT_KEYRING_VAULT_AUTH_MODE".to_owned(), "none".to_owned());
    inputs.env.insert("VAULT_KEYRING_VAULT_CA_FILE".to_owned(), "missing.pem".to_owned());
    let from_env = config::load(&inputs).unwrap().0;

    for config in [from_file, from_env] {
        let client = config.vault.client(TIMEOUT).unwrap();
        assert!(client.send(Method::GET, "kv/metadata/a/?list=true", None).await.unwrap().status.is_success());
        let request = requests.lock().unwrap().pop().unwrap();
        assert!(request.starts_with("GET /v1/kv/metadata/a/?list=true HTTP/1.1\r\n"), "{request}");
    }
}

/// Runs itself again with every variable set that a client library may read.
#[test]
fn the_client_takes_nothing_from_the_environment() {
    if std::env::var_os("VAULT_KEYRING_TEST_SENTINELS").is_some() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        return runtime.block_on(async {
            let (address, requests) = serve_tcp().await;
            let address = VaultAddress::parse(&address).unwrap();
            let connection = VaultConnection { address, namespace: None, ca_file: None, auth: VaultAuth::None };
            connection.client(TIMEOUT).unwrap().send(Method::GET, "kv/metadata/a", None).await.unwrap();
            let request = requests.lock().unwrap().pop().unwrap().to_lowercase();
            assert!(!request.contains("sentinel"), "{request}");
        });
    }
    let mut again = std::process::Command::new(std::env::current_exe().unwrap());
    again.args(["--exact", "the_client_takes_nothing_from_the_environment"]).env("VAULT_KEYRING_TEST_SENTINELS", "1");
    for name in ["TOKEN", "NAMESPACE", "HEADERS", "CACERT", "CAPATH", "CLIENT_CERT", "CLIENT_KEY", "TLS_SERVER_NAME", "SKIP_VERIFY"] {
        again.env(format!("VAULT_{name}"), "sentinel").env(format!("BAO_{name}"), "sentinel");
    }
    // Nothing listens here, so a request that went to it would fail.
    for name in ["VAULT_PROXY_ADDR", "VAULT_HTTP_PROXY", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        again.env(name, "http://127.0.0.1:1");
    }
    let output = again.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
}

#[tokio::test]
async fn a_token_that_is_refused_is_read_again() {
    let (address, requests) = serve_tcp().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("token");
    std::fs::write(&file, "old\n").unwrap();
    let token = SecretSetting { source: SecretSource::File(file.clone()), dir: dir.path().to_path_buf() };
    let connection =
        VaultConnection { address: VaultAddress::parse(&address).unwrap(), namespace: None, ca_file: None, auth: VaultAuth::Token(token) };
    let client = connection.client(TIMEOUT).unwrap();
    assert_eq!(client.send(Method::GET, "a", None).await.unwrap().status, 403);
    assert_eq!(requests.lock().unwrap().len(), 1, "the same token is not sent twice");
    std::fs::write(&file, "new\n").unwrap();
    assert_eq!(client.send(Method::GET, "a", None).await.unwrap().status, 200);
}

#[tokio::test]
async fn only_openbao_s_own_answer_says_that_nothing_is_there() {
    let id = ItemId::of(&Attributes::new());
    for (body, is_absence) in [
        (r#"{"errors":[]}"#, true),
        ("<html>404 page not found</html>", false),
        ("", false),
        ("{}", false),
        (r#"{"errors":["no handler for route"]}"#, false),
        (r#"{"errors":[],"message":"not found"}"#, false),
    ] {
        let address = VaultAddress::parse(&serve_answer("404 Not Found", body).await).unwrap();
        let connection = VaultConnection { address, namespace: None, ca_file: None, auth: VaultAuth::None };
        let client = Arc::new(connection.client(TIMEOUT).unwrap());
        let store = KvStore::new(client, "kv".to_owned(), "a".to_owned(), "the private store".to_owned());
        let (listed, read) = (store.list().await, store.read(&id).await);
        if is_absence {
            assert_eq!(listed.unwrap(), Some(vec![]));
            assert_eq!(read.unwrap().version, 0);
        } else {
            assert!(matches!(listed, Err(StoreError::Failed(_))), "{body}: {listed:?}");
            assert!(matches!(read, Err(StoreError::Failed(_))), "{body}: {read:?}");
        }
    }
}
