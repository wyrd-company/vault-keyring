//! Reaching OpenBao: its address, which may be a Unix socket, the client
//! built strictly from the configuration, and authentication.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use reqwest::{Method, StatusCode, Url};
use tokio::sync::Mutex;
use zeroize::Zeroize;

use crate::config::{SecretSetting, SecretString, clean};

/// Where an OpenBao server listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VaultAddress {
    Http(Url),
    /// The socket's absolute path, cleaned lexically.
    Unix(PathBuf),
}

impl VaultAddress {
    /// Parses an address already resolved by the loader: a Unix socket path
    /// is absolute by then.
    pub fn parse(text: &str) -> Result<VaultAddress, String> {
        if let Some(path) = text.strip_prefix("unix://") {
            if path.is_empty() {
                return Err("a `unix://` address needs the socket's path".to_owned());
            }
            return Ok(VaultAddress::Unix(clean(Path::new(path))));
        }
        let url = Url::parse(text).map_err(|error| format!("is not a URL: {error}"))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err("holds a user name or password: set `vault.auth` instead".to_owned());
        }
        match url.scheme() {
            "http" | "https" if url.host_str().is_some() => Ok(VaultAddress::Http(url)),
            _ => Err("expected an http://, https:// or unix:// address".to_owned()),
        }
    }

    /// The server's identity, compared to bind `auth` mappings: the scheme,
    /// host, port and path of a URL, or a socket's canonical path.
    pub fn server_id(&self) -> String {
        match self {
            VaultAddress::Http(url) => {
                let port = url.port_or_known_default().unwrap_or_default();
                let host = url.host_str().unwrap_or_default().to_lowercase();
                let path = clean(Path::new(url.path()));
                let path = path.to_string_lossy();
                let path = path.trim_end_matches('/');
                format!("{}://{host}:{port}{path}", url.scheme())
            }
            VaultAddress::Unix(path) => format!("unix://{}", path.display()),
        }
    }
}

impl fmt::Display for VaultAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VaultAddress::Http(url) => write!(f, "{url}"),
            VaultAddress::Unix(path) => write!(f, "unix://{}", path.display()),
        }
    }
}

/// How to authenticate to OpenBao.
#[derive(Clone, Debug)]
pub enum VaultAuth {
    None,
    Token(SecretSetting),
}

/// Everything needed to talk to one OpenBao server.
#[derive(Clone, Debug)]
pub struct VaultConnection {
    pub address: VaultAddress,
    pub namespace: Option<String>,
    /// Used only for an `https://` address.
    pub ca_file: Option<PathBuf>,
    pub auth: VaultAuth,
}

#[derive(Debug)]
pub struct VaultError(pub String);

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for VaultError {}

/// Installs ring as the process's TLS provider, which reqwest's
/// `rustls-no-provider` leaves to the application.
fn ensure_tls_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // rustls 0.23.48 deprecated ring's provider because it has no
        // post-quantum key exchange. ring is kept for now: aws-lc-rs builds C
        // with cmake and adds the OpenSSL license.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// An HTTP client for one OpenBao server.
pub struct VaultClient {
    http: reqwest::Client,
    base: Url,
    connection: VaultConnection,
    /// The token in use, read once and again when OpenBao refuses it.
    token: Mutex<Option<SecretString>>,
}

/// OpenBao's answer, whatever its status. The body may hold a secret, so its
/// memory is cleared when the answer is dropped.
pub struct Response {
    pub status: StatusCode,
    pub body: Bytes,
}

impl Drop for Response {
    fn drop(&mut self) {
        if let Ok(mut body) = std::mem::take(&mut self.body).try_into_mut() {
            body.zeroize();
        }
    }
}

impl VaultConnection {
    /// Builds the client from this configuration alone: no `BAO_*` or
    /// `VAULT_*` variable and no proxy variable is read. A Unix socket uses
    /// no TLS settings, so its CA file is never loaded.
    pub fn client(&self, timeout: Duration) -> Result<VaultClient, VaultError> {
        ensure_tls_provider();
        let builder = reqwest::Client::builder().no_proxy().timeout(timeout).redirect(reqwest::redirect::Policy::none());
        let (builder, base) = match &self.address {
            VaultAddress::Unix(path) => (builder.unix_socket(path.clone()), Url::parse("http://localhost/").expect("a fixed URL")),
            VaultAddress::Http(url) => {
                let builder = match &self.ca_file {
                    Some(ca_file) => {
                        let pem = std::fs::read(ca_file)
                            .map_err(|error| VaultError(format!("cannot read the OpenBao CA file {}: {error}", ca_file.display())))?;
                        let certificates = reqwest::Certificate::from_pem_bundle(&pem).map_err(|error| {
                            VaultError(format!("the OpenBao CA file {} is not PEM certificates: {error}", ca_file.display()))
                        })?;
                        builder.tls_certs_only(certificates)
                    }
                    None => builder,
                };
                (builder, url.clone())
            }
        };
        let http = builder.build().map_err(|error| VaultError(format!("cannot build the OpenBao client: {error}")))?;
        Ok(VaultClient { http, base, connection: self.clone(), token: Mutex::new(None) })
    }
}

impl VaultClient {
    /// Sends one request to the OpenBao API, whose path may end with a query.
    pub async fn send(&self, method: Method, api_path: &str, body: Option<Bytes>) -> Result<Response, VaultError> {
        let token = self.token(None).await?;
        let response = self.send_as(token.as_ref(), method.clone(), api_path, body.clone()).await?;
        if response.status != StatusCode::FORBIDDEN || token.is_none() {
            return Ok(response);
        }
        // The token may have been replaced since it was read.
        let newer = self.token(token.as_ref()).await?;
        if newer == token { Ok(response) } else { self.send_as(newer.as_ref(), method, api_path, body).await }
    }

    async fn send_as(
        &self,
        token: Option<&SecretString>,
        method: Method,
        api_path: &str,
        body: Option<Bytes>,
    ) -> Result<Response, VaultError> {
        let mut request = self.http.request(method, self.url(api_path)).header("X-Vault-Request", "true");
        if let Some(namespace) = &self.connection.namespace {
            request = request.header("X-Vault-Namespace", namespace);
        }
        if let Some(token) = token {
            request = request.header("X-Vault-Token", token.expose());
        }
        if let Some(body) = body {
            request = request.header("Content-Type", "application/json").body(body);
        }
        let server = &self.connection.address;
        let response =
            request.send().await.map_err(|error| VaultError(format!("cannot reach OpenBao at {server}: {}", error_chain(&error))))?;
        let status = response.status();
        let body = response
            .bytes()
            .await
            .map_err(|error| VaultError(format!("cannot read OpenBao's answer from {server}: {}", error_chain(&error))))?;
        Ok(Response { status, body })
    }

    /// The token to send. `refused` is one that OpenBao has refused: when it
    /// is still the one held, it is read again.
    async fn token(&self, refused: Option<&SecretString>) -> Result<Option<SecretString>, VaultError> {
        let VaultAuth::Token(source) = &self.connection.auth else { return Ok(None) };
        let mut held = self.token.lock().await;
        if held.is_none() || held.as_ref() == refused {
            *held = Some(source.resolve().await.map_err(|error| VaultError(format!("cannot read the OpenBao token: {error}")))?);
        }
        Ok(held.clone())
    }

    fn url(&self, api_path: &str) -> Url {
        let mut url = self.base.clone();
        let prefix = url.path().trim_end_matches('/').to_owned();
        let (path, query) = api_path.split_once('?').map_or((api_path, None), |(path, query)| (path, Some(query)));
        url.set_path(&format!("{prefix}/v1/{path}"));
        url.set_query(query);
        url
    }
}

fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}
