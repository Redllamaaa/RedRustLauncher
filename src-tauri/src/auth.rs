//! Microsoft → Xbox Live → XSTS → Minecraft login.
//!
//! Flow: device-code sign-in (consumers tenant, `XboxLive.signin offline_access`),
//! then XBL, XSTS, `login_with_xbox`, entitlement check, profile. The Microsoft
//! refresh token lives in the OS keyring; Minecraft tokens are memory-only.
//! Tokens are never logged: `Session` has a redacting `Debug`, and errors carry
//! status codes and Microsoft's own messages, never response bodies.

use std::time::Duration;

use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use thiserror::Error;

const MS_BASE: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0";
const SCOPE: &str = "XboxLive.signin offline_access";
const XBL_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
const XSTS_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
const MC_LOGIN_URL: &str = "https://api.minecraftservices.com/authentication/login_with_xbox";
const MC_ENTITLEMENTS_URL: &str = "https://api.minecraftservices.com/entitlements/mcstore";
const MC_PROFILE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";
const KEYRING_SERVICE: &str = "RedLauncher";
const KEYRING_USER: &str = "microsoft-refresh-token";
const KEYRING_PROFILE: &str = "last-profile";
/// Stands in for the access token when launching offline; the game just can't join servers.
const OFFLINE_TOKEN: &str = "0";

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("sign-in was declined in the browser")]
    Declined,
    #[error("the sign-in code expired; start sign-in again")]
    CodeExpired,
    #[error("you need to sign in again")]
    SignInRequired,
    #[error("this Microsoft account has no Xbox account; create one at xbox.com, then retry")]
    NoXboxAccount,
    #[error("this account is banned from Xbox")]
    XboxBanned,
    #[error("Xbox Live isn't available in this account's country")]
    RegionBlocked,
    #[error("this account needs adult verification on the Xbox site")]
    AdultVerification,
    #[error("this is a child account; an adult must add it to a Microsoft family first")]
    ChildAccount,
    #[error("Xbox rejected the request (code {0})")]
    Xbox(u64),
    #[error("this Microsoft account doesn't own Minecraft: Java Edition")]
    NotOwned,
    #[error("this account owns Minecraft but has no Java profile yet; open the official launcher once to create it")]
    NoProfile,
    #[error("AZURE_CLIENT_ID is not set (set it at build time, or in the environment for dev)")]
    NoClientId,
    #[error("{what}: HTTP {status}")]
    Http { what: &'static str, status: u16 },
    #[error("{what}: unexpected response")]
    Malformed { what: &'static str },
    #[error("network error: {0}")]
    Network(String),
    #[error("couldn't use the OS keyring: {0}")]
    Keyring(String),
}

impl AuthError {
    /// Map an XSTS `XErr` code (see minecraft.wiki "Microsoft authentication").
    pub fn from_xerr(code: u64) -> Self {
        match code {
            2148916227 => Self::XboxBanned,
            2148916233 => Self::NoXboxAccount,
            2148916235 => Self::RegionBlocked,
            2148916236 | 2148916237 => Self::AdultVerification,
            2148916238 => Self::ChildAccount,
            other => Self::Xbox(other),
        }
    }
}

impl From<reqwest::Error> for AuthError {
    fn from(e: reqwest::Error) -> Self {
        // `without_url` keeps query strings out of messages.
        Self::Network(e.without_url().to_string())
    }
}

pub type Result<T> = std::result::Result<T, AuthError>;

/// Build-time `AZURE_CLIENT_ID`, falling back to the runtime env var for dev runs.
pub fn client_id() -> Result<String> {
    option_env!("AZURE_CLIENT_ID")
        .map(str::to_owned)
        .or_else(|| std::env::var("AZURE_CLIENT_ID").ok())
        .filter(|s| !s.is_empty())
        .ok_or(AuthError::NoClientId)
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCode {
    pub user_code: String,
    pub device_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    #[serde(default = "default_interval")]
    pub interval: u64,
}

fn default_interval() -> u64 {
    5
}

#[derive(Deserialize)]
pub struct MsTokens {
    pub access_token: String,
    pub refresh_token: String,
}

pub enum Poll {
    Pending,
    SlowDown,
    Ready(MsTokens),
}

/// A signed-in Minecraft session. Memory only; `Debug` redacts the token.
#[derive(Clone)]
pub struct Session {
    pub access_token: String,
    pub uuid: String,
    pub name: String,
    pub expires_in: u64,
}

impl Session {
    /// True for a session rebuilt from the saved profile because we couldn't reach Microsoft.
    pub fn is_offline(&self) -> bool {
        self.access_token == OFFLINE_TOKEN
    }
}

fn encode_profile(s: &Session) -> String {
    json!({ "uuid": s.uuid, "name": s.name }).to_string()
}

fn offline_from_cache(text: &str) -> Option<Session> {
    let v: Value = serde_json::from_str(text).ok()?;
    Some(Session {
        access_token: OFFLINE_TOKEN.into(),
        uuid: v["uuid"].as_str()?.to_owned(),
        name: v["name"].as_str()?.to_owned(),
        expires_in: 0,
    })
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("name", &self.name)
            .field("uuid", &self.uuid)
            .field("access_token", &"<redacted>")
            .finish()
    }
}

// ---------- pure parsers (unit-tested) ----------

/// Parse the body of a `/token` response (device-code poll or refresh).
pub fn parse_token_response(body: &str) -> Result<Poll> {
    let v: Value = serde_json::from_str(body).map_err(|_| AuthError::Malformed {
        what: "Microsoft token",
    })?;
    if let Some(err) = v.get("error").and_then(Value::as_str) {
        return match err {
            "authorization_pending" => Ok(Poll::Pending),
            "slow_down" => Ok(Poll::SlowDown),
            "authorization_declined" => Err(AuthError::Declined),
            "expired_token" | "code_expired" => Err(AuthError::CodeExpired),
            _ => Err(AuthError::SignInRequired), // invalid_grant etc.
        };
    }
    serde_json::from_value(v)
        .map(Poll::Ready)
        .map_err(|_| AuthError::Malformed {
            what: "Microsoft token",
        })
}

/// Parse an Xbox Live / XSTS success body into `(token, user_hash)`.
pub fn parse_xbox(body: &str, what: &'static str) -> Result<(String, String)> {
    let v: Value = serde_json::from_str(body).map_err(|_| AuthError::Malformed { what })?;
    let token = v["Token"].as_str();
    let uhs = v["DisplayClaims"]["xui"][0]["uhs"].as_str();
    match (token, uhs) {
        (Some(t), Some(u)) => Ok((t.to_owned(), u.to_owned())),
        _ => Err(AuthError::Malformed { what }),
    }
}

/// XSTS answers 401 with `{"XErr": <code>}` for account problems.
pub fn parse_xsts_error(body: &str) -> AuthError {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["XErr"].as_u64())
        .map(AuthError::from_xerr)
        .unwrap_or(AuthError::Http {
            what: "Xbox XSTS",
            status: 401,
        })
}

pub fn identity_token(uhs: &str, xsts: &str) -> String {
    format!("XBL3.0 x={uhs};{xsts}")
}

/// True if the entitlement list includes the Java game.
pub fn owns_game(body: &str) -> bool {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["items"].as_array().cloned())
        .is_some_and(|items| {
            items.iter().any(|i| {
                matches!(
                    i["name"].as_str(),
                    Some("product_minecraft" | "game_minecraft")
                )
            })
        })
}

pub fn parse_profile(status: u16, body: &str) -> Result<(String, String)> {
    if status == 404 {
        return Err(AuthError::NoProfile);
    }
    let v: Value = serde_json::from_str(body).map_err(|_| AuthError::Malformed {
        what: "Minecraft profile",
    })?;
    match (v["id"].as_str(), v["name"].as_str()) {
        (Some(id), Some(name)) => Ok((id.to_owned(), name.to_owned())),
        _ => Err(AuthError::Malformed {
            what: "Minecraft profile",
        }),
    }
}

// ---------- keyring ----------

fn entry() -> Result<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
        .map_err(|e| AuthError::Keyring(e.to_string()))
}

fn store_refresh(token: &str) -> Result<()> {
    entry()?
        .set_password(token)
        .map_err(|e| AuthError::Keyring(e.to_string()))
}

fn load_refresh() -> Result<Option<String>> {
    match entry()?.get_password() {
        Ok(t) => Ok(Some(t)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(AuthError::Keyring(e.to_string())),
    }
}

fn profile_entry() -> Result<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_PROFILE)
        .map_err(|e| AuthError::Keyring(e.to_string()))
}

/// Forget the stored sign-in and the saved profile.
pub fn sign_out() -> Result<()> {
    for e in [entry()?, profile_entry()?] {
        match e.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(e) => return Err(AuthError::Keyring(e.to_string())),
        }
    }
    Ok(())
}

// ---------- network ----------

async fn send(req: reqwest::RequestBuilder, what: &'static str) -> Result<(u16, String)> {
    let net = |e: reqwest::Error| AuthError::Network(format!("{what}: {}", e.without_url()));
    let resp = req.send().await.map_err(net)?;
    let status = resp.status().as_u16();
    let body = resp.text().await.map_err(net)?;
    Ok((status, body))
}

pub fn http_client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("RedLauncher/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .build()?)
}

/// Step 1 of a fresh sign-in: ask Microsoft for a code the user types at the URL.
pub async fn start_device_code(client: &Client, client_id: &str) -> Result<DeviceCode> {
    let (status, body) = send(
        client
            .post(format!("{MS_BASE}/devicecode"))
            .form(&[("client_id", client_id), ("scope", SCOPE)]),
        "Microsoft device code",
    )
    .await?;
    if status != 200 {
        return Err(AuthError::Http {
            what: "Microsoft device code",
            status,
        });
    }
    serde_json::from_str(&body).map_err(|_| AuthError::Malformed {
        what: "Microsoft device code",
    })
}

/// Step 2: poll until the user finishes (or declines / the code expires).
pub async fn poll_device_code(
    client: &Client,
    client_id: &str,
    code: &DeviceCode,
) -> Result<MsTokens> {
    let mut interval = code.interval.max(1);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(code.expires_in);
    loop {
        tokio::time::sleep(Duration::from_secs(interval)).await;
        if tokio::time::Instant::now() >= deadline {
            return Err(AuthError::CodeExpired);
        }
        let (_, body) = send(
            client.post(format!("{MS_BASE}/token")).form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", client_id),
                ("device_code", code.device_code.as_str()),
            ]),
            "Microsoft token",
        )
        .await?;
        match parse_token_response(&body)? {
            Poll::Ready(t) => return Ok(t),
            Poll::Pending => {}
            Poll::SlowDown => interval += 5,
        }
    }
}

async fn refresh_ms(client: &Client, client_id: &str, refresh: &str) -> Result<MsTokens> {
    let (_, body) = send(
        client.post(format!("{MS_BASE}/token")).form(&[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh),
            ("scope", SCOPE),
        ]),
        "Microsoft refresh",
    )
    .await?;
    match parse_token_response(&body)? {
        Poll::Ready(t) => Ok(t),
        _ => Err(AuthError::SignInRequired),
    }
}

/// Microsoft access token → Minecraft session. Stores the new refresh token.
async fn minecraft_session(client: &Client, ms: &MsTokens) -> Result<Session> {
    store_refresh(&ms.refresh_token)?;

    let (status, body) = send(
        client.post(XBL_URL).json(&json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={}", ms.access_token),
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT",
        })),
        "Xbox Live",
    )
    .await?;
    if status != 200 {
        return Err(AuthError::Http {
            what: "Xbox Live",
            status,
        });
    }
    let (xbl, _) = parse_xbox(&body, "Xbox Live")?;

    let (status, body) = send(
        client.post(XSTS_URL).json(&json!({
            "Properties": { "SandboxId": "RETAIL", "UserTokens": [xbl] },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT",
        })),
        "Xbox XSTS",
    )
    .await?;
    if status == 401 {
        return Err(parse_xsts_error(&body));
    }
    if status != 200 {
        return Err(AuthError::Http {
            what: "Xbox XSTS",
            status,
        });
    }
    let (xsts, uhs) = parse_xbox(&body, "Xbox XSTS")?;

    let (status, body) = send(
        client
            .post(MC_LOGIN_URL)
            .json(&json!({ "identityToken": identity_token(&uhs, &xsts) })),
        "Minecraft login",
    )
    .await?;
    if status != 200 {
        return Err(AuthError::Http {
            what: "Minecraft login",
            status,
        });
    }
    let v: Value = serde_json::from_str(&body).map_err(|_| AuthError::Malformed {
        what: "Minecraft login",
    })?;
    let access_token = v["access_token"]
        .as_str()
        .ok_or(AuthError::Malformed {
            what: "Minecraft login",
        })?
        .to_owned();
    let expires_in = v["expires_in"].as_u64().unwrap_or(86_400);

    let (status, body) = send(
        client.get(MC_ENTITLEMENTS_URL).bearer_auth(&access_token),
        "Minecraft entitlements",
    )
    .await?;
    if status != 200 {
        return Err(AuthError::Http {
            what: "Minecraft entitlements",
            status,
        });
    }
    if !owns_game(&body) {
        return Err(AuthError::NotOwned);
    }

    let (status, body) = send(
        client.get(MC_PROFILE_URL).bearer_auth(&access_token),
        "Minecraft profile",
    )
    .await?;
    if status != 200 && status != 404 {
        return Err(AuthError::Http {
            what: "Minecraft profile",
            status,
        });
    }
    let (uuid, name) = parse_profile(status, &body)?;

    let session = Session {
        access_token,
        uuid,
        name,
        expires_in,
    };
    // Best effort: only used to play offline later.
    if let Ok(e) = profile_entry() {
        let _ = e.set_password(&encode_profile(&session));
    }
    Ok(session)
}

/// Complete a device-code sign-in started with [`start_device_code`].
pub async fn finish_device_login(
    client: &Client,
    client_id: &str,
    code: &DeviceCode,
) -> Result<Session> {
    let ms = poll_device_code(client, client_id, code).await?;
    minecraft_session(client, &ms).await
}

/// Sign in without user interaction using the stored refresh token.
/// `SignInRequired` means there is none, or Microsoft no longer accepts it.
pub async fn silent_login(client: &Client, client_id: &str) -> Result<Session> {
    let refresh = load_refresh()?.ok_or(AuthError::SignInRequired)?;
    let ms = refresh_ms(client, client_id, &refresh).await?;
    minecraft_session(client, &ms).await
}

/// [`silent_login`], but when Microsoft can't be reached fall back to the profile saved at the
/// last sign-in so the game can still start (it just can't join servers).
pub async fn silent_or_offline(client: &Client, client_id: &str) -> Result<Session> {
    match silent_login(client, client_id).await {
        Err(AuthError::Network(e)) => profile_entry()
            .ok()
            .and_then(|p| p.get_password().ok())
            .and_then(|t| offline_from_cache(&t))
            .ok_or(AuthError::Network(e)),
        r => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_pending_slowdown_and_ready() {
        assert!(matches!(
            parse_token_response(r#"{"error":"authorization_pending"}"#),
            Ok(Poll::Pending)
        ));
        assert!(matches!(
            parse_token_response(r#"{"error":"slow_down"}"#),
            Ok(Poll::SlowDown)
        ));
        let ok = parse_token_response(
            r#"{"token_type":"Bearer","access_token":"a","refresh_token":"r","expires_in":3600}"#,
        );
        match ok {
            Ok(Poll::Ready(t)) => assert_eq!(
                (t.access_token.as_str(), t.refresh_token.as_str()),
                ("a", "r")
            ),
            _ => panic!("expected Ready"),
        }
    }

    #[test]
    fn token_errors_map_to_readable_variants() {
        let e = |b| parse_token_response(b).err().unwrap();
        assert!(matches!(
            e(r#"{"error":"authorization_declined"}"#),
            AuthError::Declined
        ));
        assert!(matches!(
            e(r#"{"error":"expired_token"}"#),
            AuthError::CodeExpired
        ));
        assert!(matches!(
            e(r#"{"error":"invalid_grant"}"#),
            AuthError::SignInRequired
        ));
        assert!(matches!(e("not json"), AuthError::Malformed { .. }));
        assert!(matches!(
            e(r#"{"access_token":"a"}"#),
            AuthError::Malformed { .. }
        ));
    }

    #[test]
    fn xsts_error_codes() {
        let code = |c: u64| format!(r#"{{"Identity":"0","XErr":{c},"Message":""}}"#);
        assert!(matches!(
            parse_xsts_error(&code(2148916233)),
            AuthError::NoXboxAccount
        ));
        assert!(matches!(
            parse_xsts_error(&code(2148916238)),
            AuthError::ChildAccount
        ));
        assert!(matches!(
            parse_xsts_error(&code(2148916235)),
            AuthError::RegionBlocked
        ));
        assert!(matches!(
            parse_xsts_error(&code(2148916227)),
            AuthError::XboxBanned
        ));
        assert!(matches!(
            parse_xsts_error(&code(2148916236)),
            AuthError::AdultVerification
        ));
        assert!(matches!(parse_xsts_error(&code(1)), AuthError::Xbox(1)));
        assert!(matches!(
            parse_xsts_error("<html>"),
            AuthError::Http { status: 401, .. }
        ));
    }

    #[test]
    fn xbox_body_yields_token_and_hash() {
        let body = r#"{"IssueInstant":"x","Token":"TOK","DisplayClaims":{"xui":[{"uhs":"HASH"}]}}"#;
        assert_eq!(
            parse_xbox(body, "t").unwrap(),
            ("TOK".into(), "HASH".into())
        );
        assert!(parse_xbox(r#"{"Token":"x"}"#, "t").is_err());
        assert_eq!(identity_token("H", "T"), "XBL3.0 x=H;T");
    }

    #[test]
    fn entitlements() {
        assert!(owns_game(
            r#"{"items":[{"name":"product_minecraft"},{"name":"game_minecraft"}]}"#
        ));
        assert!(owns_game(r#"{"items":[{"name":"game_minecraft"}]}"#));
        assert!(!owns_game(r#"{"items":[]}"#));
        assert!(!owns_game(r#"{"items":[{"name":"something_else"}]}"#));
        assert!(!owns_game("garbage"));
    }

    #[test]
    fn profile() {
        let ok = r#"{"id":"abc123","name":"Red","skins":[]}"#;
        assert_eq!(
            parse_profile(200, ok).unwrap(),
            ("abc123".into(), "Red".into())
        );
        assert!(matches!(
            parse_profile(404, "{}"),
            Err(AuthError::NoProfile)
        ));
        assert!(matches!(
            parse_profile(200, "{}"),
            Err(AuthError::Malformed { .. })
        ));
    }

    #[test]
    fn session_debug_never_shows_the_token() {
        let s = Session {
            access_token: "SECRET-TOKEN".into(),
            uuid: "u".into(),
            name: "n".into(),
            expires_in: 1,
        };
        let shown = format!("{s:?}");
        assert!(!shown.contains("SECRET-TOKEN") && shown.contains("<redacted>"));
    }

    #[test]
    fn saved_profile_becomes_an_offline_session() {
        let online = Session {
            access_token: "real".into(),
            uuid: "abc".into(),
            name: "Steve".into(),
            expires_in: 3600,
        };
        assert!(!online.is_offline());
        let off = offline_from_cache(&encode_profile(&online)).unwrap();
        assert_eq!((off.uuid.as_str(), off.name.as_str()), ("abc", "Steve"));
        assert!(off.is_offline());
        assert!(!format!("{off:?}").contains("real"));
    }

    #[test]
    fn a_damaged_profile_cache_is_ignored() {
        assert!(offline_from_cache("not json").is_none());
        assert!(offline_from_cache(r#"{"uuid":"a"}"#).is_none());
    }
}
