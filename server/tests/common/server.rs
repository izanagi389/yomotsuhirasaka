//! 結合テストの部品: テスト用のサーバーの起動と、最小限のHTTP/1.1のクライアント（依存を増やさないため）。

use std::fmt::Write as _;
use std::net::SocketAddr;

use sqlx::PgPool;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use totp_rs::{Builder, Secret};
use uuid::Uuid;
use yomi_server::auth::{password, users};
use yomi_server::config::{self, AuthConfig, Config, DatabaseConfig, LimitsConfig, SessionConfig};
use yomi_server::{db, http, keys};

pub const PASSWORD: &str = "correct horse battery staple";

pub fn config(app: &DatabaseConfig, migration: &DatabaseConfig) -> Config {
    Config {
        production: true,
        dev_mode: false,
        public_url: "https://yomi.example.test".to_owned(),
        listen: "127.0.0.1:0".to_owned(),
        log_level: "info".to_owned(),
        encryption_key_file: None,
        database: app.clone(),
        migration_database: migration.clone(),
        // テストからは X-Forwarded-For で接続元を変える
        trusted_proxies: vec!["127.0.0.1".parse().unwrap()],
        session: SessionConfig::default(),
        limits: LimitsConfig {
            login_attempts_per_ip_per_minute: 1000,
            ..Default::default()
        },
        // 多くのテストは多要素認証のない利用者で操作するので、全員への必須は無効にする（有効な場合は admin_mfa.rs で確かめる）
        default_locale: yomi_server::locale::Locale::En,
        auth: AuthConfig {
            mfa_required_for_everyone: false,
            breached_passwords: None,
            oidc: None,
        },
        smtp: None,
        login_history: config::LoginHistoryConfig::default(),
        media: config::MediaConfig::at(
            std::env::temp_dir().join(format!("yomi-test-media-{}", uuid::Uuid::new_v4().simple())),
        ),
        delivery: config::DeliveryConfig::default(),
        answer: config::AnswerConfig::default(),
        egress: config::EgressConfig::default(),
        link_check: config::LinkCheckConfig::default(),
        llm: None,
        admin: config::AdminConfig::default(),
        scripts: config::ScriptsConfig::default(),
        audit_export: config::AuditExportConfig::default(),
        audit: config::AuditConfig::default(),
        alerts: config::AlertsConfig::default(),
        jobs: config::JobsConfig::default(),
        metrics: config::MetricsConfig::default(),
        search: config::SearchConfig::default(),
    }
}

pub struct Server {
    pub addr: SocketAddr,
    pub pool: PgPool,
    /// ジョブを手で1つずつ実行するための状態（テストでは常駐の処理を動かさない）。
    pub state: http::AppState,
}

/// 組み込みJSの実行。子のプロセスには、テストと一緒にビルドした `yomi-server` を使う。
pub fn script_engine(limits: yomi_server::script::Limits) -> yomi_server::script::Engine {
    yomi_server::script::Engine::new(limits, env!("CARGO_BIN_EXE_yomi-server").into())
}

pub async fn start(config: Config) -> Server {
    let migration = db::migration_pool(&config.migration_database)
        .await
        .unwrap();
    let pool = db::app_pool(&config.database).await.unwrap();
    let app_role = db::current_role(&pool).await.unwrap();
    yomi_server::prepare::database(&migration, &app_role, &config)
        .await
        .unwrap();
    let default_org: Uuid =
        sqlx::query_scalar("SELECT id FROM yomi.organizations WHERE is_default")
            .fetch_one(&migration)
            .await
            .unwrap();
    seed_template(&migration, default_org).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // 鍵のファイルを指定していればそれを使う（鍵の入れ替えのテスト）。なければその場で作る
    let ring = match &config.encryption_key_file {
        Some(path) => keys::KeyRing::load(path).unwrap(),
        None => keys::KeyRing::parse(&keys::generate_key_file()).unwrap(),
    };
    let egress =
        yomi_server::egress::Egress::new(&config.egress, &config.link_check.internal_destinations)
            .ok();
    let media_storage =
        yomi_server::media::storage::Storage::from_config(&config.media, egress.as_ref()).unwrap();
    let scripts = script_engine(config.scripts.limits());
    let state = http::AppState::new(
        http::Database {
            pool: pool.clone(),
            migration,
            app_role,
        },
        config,
        ring,
        media_storage,
        egress,
        scripts,
    );
    let app = http::router(state.clone());
    tokio::spawn(async move {
        http::serve::run(
            listener,
            app,
            std::future::pending(),
            http::serve::HEADER_READ_TIMEOUT,
        )
        .await
        .unwrap();
    });
    Server { addr, pool, state }
}

pub async fn create_user(pool: &PgPool, email: &str, admin: bool) {
    let hash = password::hash(PASSWORD.to_owned()).await.unwrap();
    users::create(pool, email, &hash, admin).await.unwrap();
}

#[derive(Debug)]
pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Resp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn set_cookies(&self) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, v)| v.as_str())
            .collect()
    }
    /// JSONの本文から、文字列の値を1つ取り出す（テスト用の簡易な読み取り）。
    pub fn json_str(&self, key: &str) -> Option<String> {
        let needle = format!("\"{key}\":\"");
        let start = self.body.find(&needle)? + needle.len();
        let end = self.body[start..].find('"')? + start;
        Some(self.body[start..end].to_owned())
    }
}

/// 最小限のHTTP/1.1のクライアント（依存を増やさないため）。
pub async fn request(
    server: &Server,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Resp {
    let mut stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let mut req =
        format!("{method} {path} HTTP/1.1\r\nHost: yomi.example.test\r\nConnection: close\r\n");
    for (k, v) in headers {
        let _ = write!(req, "{k}: {v}\r\n");
    }
    if let Some(b) = body {
        let _ = write!(
            req,
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}",
            b.len()
        );
    } else {
        req.push_str("Content-Length: 0\r\n\r\n");
    }
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8(raw).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_owned()))
        .collect();
    assert!(
        !headers
            .iter()
            .any(|(k, v)| k == "transfer-encoding" && v.contains("chunked")),
        "the test client does not decode chunked bodies"
    );
    Resp {
        status,
        headers,
        body: body.to_owned(),
    }
}

/// ログインして得たもの。
#[derive(Clone)]
pub struct Login {
    pub cookie: String,
    pub csrf: String,
}

impl Login {
    pub fn cookie_header(&self) -> String {
        format!("__Host-yomi_session={}", self.cookie)
    }
}

pub async fn login_raw(server: &Server, email: &str, password: &str, ip: &str) -> Resp {
    let body = format!("{{\"email\":\"{email}\",\"password\":\"{password}\"}}");
    request(
        server,
        "POST",
        "/api/admin/session",
        &[("X-Forwarded-For", ip)],
        Some(&body),
    )
    .await
}

pub async fn login(server: &Server, email: &str, password: &str) -> Login {
    let res = login_raw(server, email, password, "198.18.0.1").await;
    assert_eq!(res.status, 200, "{}", res.body);
    let cookie = res.set_cookies()[0]
        .split(';')
        .next()
        .unwrap()
        .strip_prefix("__Host-yomi_session=")
        .unwrap()
        .to_owned();
    Login {
        cookie,
        csrf: res.json_str("csrfToken").unwrap(),
    }
}

pub async fn get(server: &Server, path: &str, s: &Login) -> Resp {
    request(server, "GET", path, &[("Cookie", &s.cookie_header())], None).await
}

pub async fn send(
    server: &Server,
    method: &str,
    path: &str,
    s: &Login,
    body: Option<&str>,
) -> Resp {
    request(
        server,
        method,
        path,
        &[("Cookie", &s.cookie_header()), ("X-CSRF-Token", &s.csrf)],
        body,
    )
    .await
}

pub fn assert_security_headers(res: &Resp) {
    let csp = res.header("content-security-policy").expect("CSP");
    assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
    assert!(
        !csp.contains("unsafe-inline") && !csp.contains("unsafe-eval"),
        "{csp}"
    );
    assert!(
        res.header("strict-transport-security")
            .unwrap()
            .contains("max-age=")
    );
    assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(res.header("cache-control"), Some("no-store"));
    assert_eq!(res.header("access-control-allow-origin"), None);
}

/// 秘密（Base32）から、今の時間の区切りから `offset` だけずらした区切りのコードを作る。
pub fn code(secret: &str, offset: i64) -> String {
    let totp = Builder::new()
        .with_secret(Secret::try_from_base32(secret).unwrap())
        .build()
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let step = (now / 30).checked_add_signed(offset).unwrap();
    totp.generate(step * 30).to_string()
}

/// 使用済みのコードの記録を消す（同じ区切りのコードを、別の確認で使えるようにするため）。
pub async fn forget_used_steps(pool: &PgPool, email: &str) {
    sqlx::query("UPDATE yomi.users SET totp_last_step = NULL WHERE email = $1")
        .bind(email)
        .execute(pool)
        .await
        .unwrap();
}

/// ログインの1段目。多要素認証が必要なら、途中のセッションのCookieを返す。
pub async fn password_step(server: &Server, email: &str, password: &str) -> (Resp, Option<String>) {
    let res = login_raw(server, email, password, "198.18.10.1").await;
    let cookie = res.set_cookies().first().map(|c| {
        c.split(';')
            .next()
            .unwrap()
            .strip_prefix("__Host-yomi_session=")
            .unwrap()
            .to_owned()
    });
    (res, cookie)
}

pub async fn mfa_step(server: &Server, pending: &str, body: &str) -> Resp {
    request(
        server,
        "POST",
        "/api/admin/session/mfa",
        &[
            ("Cookie", &format!("__Host-yomi_session={pending}")),
            ("X-Forwarded-For", "198.18.10.2"),
        ],
        Some(body),
    )
    .await
}

pub fn session_from(res: &Resp) -> Login {
    assert_eq!(res.status, 200, "{}", res.body);
    let cookie = res.set_cookies()[0]
        .split(';')
        .next()
        .unwrap()
        .strip_prefix("__Host-yomi_session=")
        .unwrap()
        .to_owned();
    Login {
        cookie,
        csrf: res.json_str("csrfToken").unwrap(),
    }
}

/// TOTPを設定し、(秘密, 復旧コードの本文) を返す。
pub async fn enroll(server: &Server, s: &Login) -> (String, String) {
    let setup = send(server, "POST", "/api/admin/me/mfa/totp", s, None).await;
    assert_eq!(setup.status, 200, "{}", setup.body);
    let secret = setup.json_str("secret").unwrap();
    let confirm = send(
        server,
        "POST",
        "/api/admin/me/mfa/totp/confirm",
        s,
        Some(&format!("{{\"code\":\"{}\"}}", code(&secret, 0))),
    )
    .await;
    assert_eq!(confirm.status, 200, "{}", confirm.body);
    (secret, confirm.body)
}

/// 多要素認証を設定した人がログインし直す（パスワードとTOTPのコード）。
pub async fn login_with_totp(server: &Server, email: &str, secret: &str) -> Login {
    let (_, pending) = password_step(server, email, PASSWORD).await;
    forget_used_steps(&server.pool, email).await;
    let body = format!("{{\"totpCode\":\"{}\"}}", code(secret, 0));
    let res = mfa_step(server, &pending.unwrap(), &body).await;
    assert_eq!(res.status, 200, "{}", res.body);
    session_from(&res)
}

pub fn recovery_codes(body: &str) -> Vec<String> {
    let list = body.split('[').nth(1).unwrap().split(']').next().unwrap();
    list.split(',')
        .map(|c| c.trim().trim_matches('"').to_owned())
        .collect()
}

/// 利用者のすべてのセッションの「最後の本人確認」を1時間前にする（再認証の有効時間を過ぎた状態を、待たずに作る）。
pub async fn expire_reauth(pool: &PgPool, email: &str) {
    sqlx::query(
        "UPDATE yomi.sessions SET authenticated_at = now() - interval '1 hour'
         WHERE user_id = (SELECT id FROM yomi.users WHERE email = $1)",
    )
    .bind(email)
    .execute(pool)
    .await
    .unwrap();
}

/// バイト列の応答（画像の取得など）。
pub struct RawResp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl RawResp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// バイト列を本文にして送り、バイト列で受け取る（メディアのアップロードと取得）。
pub async fn request_bytes(
    server: &Server,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &[u8])>,
) -> RawResp {
    let mut stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let mut req =
        format!("{method} {path} HTTP/1.1\r\nHost: yomi.example.test\r\nConnection: close\r\n");
    for (k, v) in headers {
        let _ = write!(req, "{k}: {v}\r\n");
    }
    let payload: &[u8] = if let Some((content_type, b)) = body {
        let _ = write!(
            req,
            "Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
            b.len()
        );
        b
    } else {
        req.push_str("Content-Length: 0\r\n\r\n");
        &[]
    };
    stream.write_all(req.as_bytes()).await.unwrap();
    // 大きすぎる本文は、サーバーが途中で接続を閉じることがある
    let _ = stream.write_all(payload).await;
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw).await;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_owned()))
        .collect();
    RawResp {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

/// メディアをアップロードする。
pub async fn upload(
    server: &Server,
    path: &str,
    s: &Login,
    content_type: &str,
    bytes: &[u8],
) -> Resp {
    let res = request_bytes(
        server,
        "POST",
        path,
        &[("Cookie", &s.cookie_header()), ("X-CSRF-Token", &s.csrf)],
        Some((content_type, bytes)),
    )
    .await;
    Resp {
        status: res.status,
        headers: res.headers,
        body: String::from_utf8_lossy(&res.body).into_owned(),
    }
}

/// テストで作るワークスペースのために、組織に目印のテンプレートを1つ置く。
/// 組織にデプロイ済みのテンプレートがないとワークスペースを作れない（`no_template`、2026-12-11）ので、
/// デプロイを確かめないテストのための準備。名前の違うワークスペースには適用されない。
pub async fn seed_template(migration: &sqlx::PgPool, organization_id: Uuid) {
    sqlx::query(
        "INSERT INTO yomi.templates (organization_id, name, manifest)
         VALUES ($1, 'test-seed', $2::jsonb) ON CONFLICT DO NOTHING",
    )
    .bind(organization_id)
    .bind(super::content::blog_manifest())
    .execute(migration)
    .await
    .unwrap();
}
