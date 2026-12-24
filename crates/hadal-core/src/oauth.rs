//! Browser sign-in (OAuth 2.0 with PKCE on a loopback redirect).
//!
//! Two vendors document this for locally run, open-source tools:
//! * ChatGPT plan usage ("Sign in with ChatGPT"), which yields a short-lived
//!   access token and a rotating refresh token.
//! * OpenRouter, which yields an ordinary API key.

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::error::{HadalError, Result};
use crate::provider::live::now;

const OPENAI_AUTH: &str = "https://auth.openai.com/api/accounts";
const OPENAI_RESOURCE: &str = "https://api.openai.com/v1";
const OPENAI_SCOPE: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const OPENROUTER: &str = "https://openrouter.ai";
const WAIT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Account {
    ChatGpt,
    OpenRouter,
}

/// What a finished sign-in produced.
#[derive(Debug)]
pub enum Signed {
    /// Tokens are saved; the `chatgpt` provider uses them.
    ChatGpt,
    /// An OpenRouter API key for the caller to store.
    Key(String),
}

pub struct Login {
    account: Account,
    /// Open this in a browser.
    pub url: String,
    listener: TcpListener,
    redirect: String,
    verifier: String,
    state: String,
    client_id: String,
    host_id: String,
    base: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ChatGptFile {
    /// Issued to this user at first sign-in and kept across sign-outs.
    #[serde(default)]
    client_id: String,
    /// Stable, opaque identifier for this installation.
    #[serde(default)]
    host_id: String,
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_at: u64,
}

fn chatgpt_path() -> PathBuf {
    crate::config::hadal_home()
        .join("oauth")
        .join("chatgpt.json")
}

fn load_chatgpt() -> ChatGptFile {
    std::fs::read(chatgpt_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_chatgpt(file: &ChatGptFile) -> Result<()> {
    let path = chatgpt_path();
    crate::config::write_atomic(&path, &serde_json::to_vec_pretty(file)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn chatgpt_signed_in() -> bool {
    !load_chatgpt().refresh_token.is_empty()
}

/// Forget the tokens. The issued client id stays for the next sign-in.
pub fn chatgpt_sign_out() -> Result<()> {
    let mut file = load_chatgpt();
    file.access_token.clear();
    file.refresh_token.clear();
    file.expires_at = 0;
    save_chatgpt(&file)
}

fn random() -> String {
    let mut bytes = [0u8; 32];
    bytes[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    bytes[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    URL_SAFE_NO_PAD.encode(bytes)
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn fail(message: impl Into<String>) -> HadalError {
    HadalError::Config(message.into())
}

/// Start listening for the redirect and build the sign-in URL.
pub async fn begin(account: Account) -> Result<Login> {
    let base = match account {
        Account::ChatGpt => OPENAI_AUTH,
        Account::OpenRouter => OPENROUTER,
    };
    begin_at(account, base).await
}

async fn begin_at(account: Account, base: &str) -> Result<Login> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| fail(format!("cannot listen for the sign-in redirect: {e}")))?;
    let port = listener.local_addr()?.port();
    let verifier = random();
    let state = random();
    let challenge = challenge(&verifier);
    let mut client_id = String::new();
    let mut host_id = String::new();
    let (redirect, url) = match account {
        Account::ChatGpt => {
            let mut file = load_chatgpt();
            if file.host_id.is_empty() {
                file.host_id = format!("urn:uuid:{}", uuid::Uuid::new_v4());
                save_chatgpt(&file)?;
            }
            host_id = file.host_id;
            client_id = file.client_id;
            let redirect = format!("http://127.0.0.1:{port}/auth/callback");
            let nonce = random();
            let mut params = vec![
                (
                    "client_id",
                    if client_id.is_empty() {
                        "dynamic_agent_client"
                    } else {
                        client_id.as_str()
                    },
                ),
                ("ext_agent_host_id", host_id.as_str()),
                ("response_type", "code"),
                ("redirect_uri", redirect.as_str()),
                ("scope", OPENAI_SCOPE),
                ("resource", OPENAI_RESOURCE),
                ("state", state.as_str()),
                ("nonce", nonce.as_str()),
                ("code_challenge_method", "S256"),
                ("code_challenge", challenge.as_str()),
            ];
            if client_id.is_empty() {
                params.push(("agent_name_hint", "Hadal"));
            }
            let url = Url::parse_with_params(&format!("{base}/authorize"), &params)
                .map_err(|e| fail(e.to_string()))?;
            (redirect, url)
        }
        Account::OpenRouter => {
            // OpenRouter hands `state` back on the callback.
            let redirect = format!("http://localhost:{port}/auth/callback");
            let url = Url::parse_with_params(
                &format!("{base}/auth"),
                &[
                    ("callback_url", redirect.as_str()),
                    ("state", state.as_str()),
                    ("code_challenge", challenge.as_str()),
                    ("code_challenge_method", "S256"),
                    ("key_label", "Hadal"),
                ],
            )
            .map_err(|e| fail(e.to_string()))?;
            (redirect, url)
        }
    };
    Ok(Login {
        account,
        url: url.into(),
        listener,
        redirect,
        verifier,
        state,
        client_id,
        host_id,
        base: base.to_string(),
    })
}

/// Wait for the browser to come back, then trade the code for credentials.
pub async fn finish(login: Login) -> Result<Signed> {
    let query = tokio::time::timeout(WAIT, redirect_query(&login.listener, &login.state))
        .await
        .map_err(|_| fail("sign-in timed out after 5 minutes"))??;
    let param = |name: &str| {
        query
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    let code = param("code").ok_or_else(|| {
        fail(format!(
            "sign-in was not completed: {}",
            param("error").unwrap_or_else(|| "no code returned".into())
        ))
    })?;
    let http = crate::provider::http_client()?;
    match login.account {
        Account::ChatGpt => {
            let client_id = param("client_id")
                .filter(|c| !c.is_empty())
                .unwrap_or(login.client_id);
            if client_id.is_empty() {
                return Err(fail("sign-in returned no client id"));
            }
            let body = token_request(
                &http,
                &login.base,
                &[
                    ("grant_type", "authorization_code"),
                    ("client_id", &client_id),
                    ("code", &code),
                    ("code_verifier", &login.verifier),
                    ("redirect_uri", &login.redirect),
                    ("resource", OPENAI_RESOURCE),
                ],
            )
            .await?;
            let granted = body["scope"].as_str().unwrap_or_default();
            if !granted
                .split_whitespace()
                .any(|s| s == "chatgpt.tokens.use.direct")
            {
                return Err(fail(
                    "this account did not grant ChatGPT plan usage to third-party apps",
                ));
            }
            let mut file = ChatGptFile {
                client_id,
                host_id: login.host_id,
                ..Default::default()
            };
            apply_tokens(&mut file, &body)?;
            save_chatgpt(&file)?;
            Ok(Signed::ChatGpt)
        }
        Account::OpenRouter => {
            let response = http
                .post(format!("{}/api/v1/auth/keys", login.base))
                .json(&serde_json::json!({
                    "code": code,
                    "code_verifier": login.verifier,
                    "code_challenge_method": "S256",
                }))
                .timeout(Duration::from_secs(30))
                .send()
                .await
                .map_err(|e| fail(format!("sign-in exchange failed: {e}")))?;
            let status = response.status();
            let body: Value = response.json().await.unwrap_or_default();
            body["key"]
                .as_str()
                .filter(|k| status.is_success() && !k.is_empty())
                .map(|k| Signed::Key(k.to_string()))
                .ok_or_else(|| fail(format!("sign-in exchange failed (HTTP {status})")))
        }
    }
}

/// Serve loopback requests until one carries the redirect with our `state`.
async fn redirect_query(listener: &TcpListener, state: &str) -> Result<Vec<(String, String)>> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        let mut buf = vec![0u8; 16 * 1024];
        let mut len = 0;
        // A client that connects and says nothing must not block the real one.
        let read = tokio::time::timeout(Duration::from_secs(5), async {
            while len < buf.len() {
                let n = stream.read(&mut buf[len..]).await?;
                len += n;
                if n == 0 || buf[..len].windows(2).any(|w| w == b"\r\n") {
                    break;
                }
            }
            std::io::Result::Ok(())
        })
        .await;
        if !matches!(read, Ok(Ok(()))) {
            continue;
        }
        let request = String::from_utf8_lossy(&buf[..len]);
        let path = request.split_whitespace().nth(1).unwrap_or_default();
        let query: Vec<(String, String)> = Url::parse(&format!("http://127.0.0.1{path}"))
            .ok()
            .filter(|u| u.path() == "/auth/callback")
            .map(|u| u.query_pairs().into_owned().collect())
            .unwrap_or_default();
        let ours = query.iter().any(|(k, v)| k == "state" && v == state);
        let (status, text) = if ours {
            (
                "200 OK",
                "Signed in. You can close this tab and return to Hadal.",
            )
        } else {
            ("404 Not Found", "Not found.")
        };
        let reply = format!(
            "HTTP/1.1 {status}\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
            text.len()
        );
        let _ = stream.write_all(reply.as_bytes()).await;
        let _ = stream.shutdown().await;
        if ours {
            return Ok(query);
        }
    }
}

async fn token_request(http: &reqwest::Client, base: &str, form: &[(&str, &str)]) -> Result<Value> {
    let response = http
        .post(format!("{base}/oauth/token"))
        .form(form)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| fail(format!("token request failed: {e}")))?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    if status.is_success() {
        return Ok(body);
    }
    // Only the machine-readable code: bodies can echo request fields.
    let code = body["error"]["code"]
        .as_str()
        .or_else(|| body["error"].as_str())
        .unwrap_or("unknown_error");
    Err(HadalError::Upstream {
        status: status.as_u16(),
        body: format!("token request: {code}"),
    })
}

fn apply_tokens(file: &mut ChatGptFile, body: &Value) -> Result<()> {
    let access = body["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| fail("token response has no access_token"))?;
    file.access_token = access.to_string();
    if let Some(refresh) = body["refresh_token"].as_str().filter(|s| !s.is_empty()) {
        file.refresh_token = refresh.to_string();
    }
    file.expires_at = now() + body["expires_in"].as_u64().unwrap_or(3600);
    Ok(())
}

/// A live ChatGPT access token, refreshed when it is about to expire.
/// `rejected` forces a refresh if that token is still the saved one.
pub async fn chatgpt_access_token(rejected: Option<&str>) -> Result<String> {
    chatgpt_token_at(OPENAI_AUTH, rejected).await
}

async fn chatgpt_token_at(base: &str, rejected: Option<&str>) -> Result<String> {
    // Refresh tokens rotate, so refreshes are serialised and the file is read
    // again inside the lock in case another caller or process already did it.
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    let mut file = load_chatgpt();
    if file.refresh_token.is_empty() {
        return Err(fail("not signed in to ChatGPT: run /connect chatgpt"));
    }
    let fresh = !file.access_token.is_empty() && file.expires_at > now() + 60;
    if fresh && rejected != Some(file.access_token.as_str()) {
        return Ok(file.access_token);
    }
    let body = token_request(
        &crate::provider::http_client()?,
        base,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", &file.client_id),
            ("refresh_token", &file.refresh_token),
            ("resource", OPENAI_RESOURCE),
        ],
    )
    .await
    .map_err(|error| match error {
        HadalError::Upstream { status, body } if status == 400 || status == 401 => fail(format!(
            "ChatGPT sign-in expired ({body}): run /connect chatgpt"
        )),
        other => other,
    })?;
    apply_tokens(&mut file, &body)?;
    save_chatgpt(&file)?;
    Ok(file.access_token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_matches_the_rfc_vector() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[tokio::test]
    async fn openrouter_sign_in_trades_the_code_for_a_key() {
        let exchange = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://127.0.0.1:{}", exchange.local_addr().unwrap().port());
        let server = tokio::spawn(async move {
            let (mut stream, _) = exchange.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let mut len = 0;
            while !String::from_utf8_lossy(&buf[..len]).contains("S256\"") {
                len += stream.read(&mut buf[len..]).await.unwrap();
            }
            let body = r#"{"key":"sk-or-issued"}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&buf[..len]).into_owned()
        });

        let login = begin_at(Account::OpenRouter, &base).await.unwrap();
        let url = Url::parse(&login.url).unwrap();
        let param = |name: &str| {
            url.query_pairs()
                .find(|(k, _)| k == name)
                .unwrap()
                .1
                .into_owned()
        };
        let redirect = param("callback_url").replace("localhost", "127.0.0.1");
        let callback = format!("{redirect}?state={}", param("state"));
        let browser = tokio::spawn(async move {
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            // A request without our state is ignored.
            let stray = format!("{redirect}?code=evil");
            assert_eq!(client.get(stray).send().await.unwrap().status(), 404);
            client
                .get(format!("{callback}&code=abc"))
                .send()
                .await
                .unwrap()
                .status()
        });
        let signed = finish(login).await.unwrap();
        assert!(matches!(signed, Signed::Key(k) if k == "sk-or-issued"));
        assert_eq!(browser.await.unwrap(), 200);
        let sent = server.await.unwrap();
        assert!(sent.contains("\"code\":\"abc\""), "{sent}");
        assert!(sent.contains("code_verifier"), "{sent}");
    }
}
