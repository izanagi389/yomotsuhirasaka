//! OIDC/SSO のテストで共通に使う、擬似IdPと、SSOの流れの部品。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Form, State};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{Value, json};
use sha2::Digest as _;

use super::server::*;

/// テスト用の固定の鍵（P-256）。このテストの擬似IdPだけが使う。
const IDP_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg4sFD3cZ/1XsSs/b0
JtKR3tUOsE5sdE7+vcqKCO4ovf+hRANCAAR9yGz3hV2rqakV4aEL102V2zk1rbRZ
XQ/mLPQyWS6mDrkblbzvv1R3uo49srF41kCSPxEG/Dihjie3//DOB9yR
-----END PRIVATE KEY-----
";
fn idp_key() -> EncodingKey {
    let b64: String = IDP_KEY
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .unwrap();
    EncodingKey::from_ec_der(&der)
}
pub const CLIENT_ID: &str = "yomi-client";
pub const CLIENT_SECRET: &str = "idp-client-secret-0123456789abcdef";

#[derive(Clone)]
pub struct Idp {
    pub issuer: String,
    /// 認可コード → (IDトークンのクレーム, `code_challenge`)
    codes: Arc<Mutex<HashMap<String, (Value, String)>>>,
    /// 書き込みのロックを取っている間、トークンの要求への応答を待たせる。
    pub hold_tokens: Arc<tokio::sync::RwLock<()>>,
}

impl Idp {
    /// 認可のURLから、IdPが戻すコードを作る。`claims` に `nonce` がなければ、URLの値を入れる。
    pub fn authorize(&self, authorization_url: &str, mut claims: Value) -> (String, String) {
        let url = url::Url::parse(authorization_url).unwrap();
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(q["client_id"], CLIENT_ID);
        assert_eq!(q["code_challenge_method"], "S256");
        assert!(q["scope"].split(' ').any(|s| s == "openid"));
        let obj = claims.as_object_mut().unwrap();
        obj.entry("iss").or_insert(json!(self.issuer));
        obj.entry("aud").or_insert(json!(CLIENT_ID));
        obj.entry("nonce").or_insert(json!(q["nonce"]));
        let now = chrono_now();
        obj.entry("iat").or_insert(json!(now));
        obj.entry("exp").or_insert(json!(now + 300));
        let code = format!("code-{}", uuid::Uuid::new_v4().simple());
        self.codes
            .lock()
            .unwrap()
            .insert(code.clone(), (claims, q["code_challenge"].clone()));
        (code, q["state"].clone())
    }
}

pub fn chrono_now() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    i64::try_from(secs).unwrap()
}

async fn token(
    State(idp): State<Idp>,
    Form(form): Form<HashMap<String, String>>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    let _ready = idp.hold_tokens.read().await;
    let Some((claims, challenge)) = idp.codes.lock().unwrap().remove(&form["code"]) else {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_grant"})),
        )
            .into_response();
    };
    // PKCE（S256）
    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
    let computed = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    if computed != challenge {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_grant"})),
        )
            .into_response();
    }
    let key = idp_key();
    let mut header = Header::new(Algorithm::ES256);
    header.kid = Some("k1".into());
    let id_token = jsonwebtoken::encode(&header, &claims, &key).unwrap();
    Json(json!({"access_token": "at", "token_type": "Bearer", "expires_in": 300, "id_token": id_token})).into_response()
}

pub async fn start_idp() -> Idp {
    start_idp_with(|_| {}).await
}

/// `adjust` で、IdPの設定（discovery）を書き換えて起動する。
pub async fn start_idp_with(adjust: impl FnOnce(&mut Value)) -> Idp {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let idp = Idp {
        issuer: issuer.clone(),
        codes: Arc::default(),
        hold_tokens: Arc::default(),
    };
    let key = idp_key();
    let mut jwk = jsonwebtoken::jwk::Jwk::from_encoding_key(&key, Algorithm::ES256).unwrap();
    jwk.common.key_id = Some("k1".into());
    let mut discovery = json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "jwks_uri": format!("{issuer}/jwks"),
        "response_types_supported": ["code"],
        "code_challenge_methods_supported": ["S256"],
    });
    adjust(&mut discovery);
    let jwks = json!({ "keys": [jwk] });
    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            axum::routing::get(move || async move { Json(discovery) }),
        )
        .route(
            "/jwks",
            axum::routing::get(move || async move { Json(jwks) }),
        )
        .route("/token", post(token))
        .with_state(idp.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    idp
}

pub fn cookie_value(res: &Resp, name: &str) -> Option<String> {
    res.set_cookies().into_iter().find_map(|c| {
        c.split(';')
            .next()?
            .strip_prefix(&format!("{name}="))
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    })
}

/// SSOを始め、IdPのクレームで戻る。戻り先の応答と、始めたときの短命のCookieを返す。
pub async fn run_flow(
    server: &Server,
    idp: &Idp,
    path: &str,
    body: &str,
    extra: &[(&str, &str)],
    claims: Value,
) -> Resp {
    let res = request(server, "POST", path, extra, Some(body)).await;
    assert_eq!(res.status, 200, "{}", res.body);
    let browser = cookie_value(&res, "__Host-yomi_oidc").expect("flow cookie");
    assert!(
        res.set_cookies()[0].contains("SameSite=Lax"),
        "{:?}",
        res.set_cookies()
    );
    let url = res.json_str("authorizationUrl").unwrap();
    let (code, state) = idp.authorize(&url, claims);
    callback(server, &browser, &state, &code).await
}

pub async fn callback(server: &Server, browser: &str, state: &str, code: &str) -> Resp {
    let path = format!("/api/admin/session/oidc/callback?code={code}&state={state}");
    let cookie = format!("__Host-yomi_oidc={browser}");
    request(server, "GET", &path, &[("Cookie", &cookie)], None).await
}

pub fn location(res: &Resp) -> &str {
    res.header("location").unwrap_or("")
}

/// 戻り先がセッションを発行したら、CSRFトークンを受け取ってログインの状態にする。
pub async fn complete(server: &Server, res: &Resp) -> Login {
    assert_eq!(res.status, 303, "{}", res.body);
    assert!(!location(res).contains("error="), "{}", location(res));
    let cookie = cookie_value(res, "__Host-yomi_session").expect("session cookie");
    let cookie_header = format!("__Host-yomi_session={cookie}");
    let done = request(
        server,
        "POST",
        "/api/admin/session/oidc/complete",
        &[("Cookie", &cookie_header)],
        None,
    )
    .await;
    assert_eq!(done.status, 200, "{}", done.body);
    // 一度だけ
    let again = request(
        server,
        "POST",
        "/api/admin/session/oidc/complete",
        &[("Cookie", &cookie_header)],
        None,
    )
    .await;
    assert_eq!(again.status, 409, "{}", again.body);
    Login {
        cookie,
        csrf: done.json_str("csrfToken").unwrap(),
    }
}

pub async fn user_exists(server: &Server, email: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM yomi.users WHERE email = $1)")
        .bind(email)
        .fetch_one(&server.pool)
        .await
        .unwrap()
}

pub const LOGIN: &str = "/api/admin/session/oidc/start";
