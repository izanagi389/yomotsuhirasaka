//! HTTPの受け付け: ルーティング、共通の応答ヘッダー、アプリの状態。

pub mod account_mail;
pub mod admin_allocation;
pub mod admin_answer_settings;
pub mod admin_answer_test;
pub mod admin_api_keys;
pub mod admin_assist;
pub mod admin_audit;
pub mod admin_audit_sinks;
pub mod admin_auth;
pub mod admin_budgets;
pub mod admin_corrections;
pub mod admin_embedding_switch;
pub mod admin_entries;
pub mod admin_hook_secrets;
pub mod admin_import;
pub mod admin_invitations;
pub mod admin_link_checks;
pub mod admin_locks;
pub mod admin_media;
pub mod admin_mfa;
pub mod admin_notifications;
pub mod admin_oidc;
pub mod admin_organization_caps;
pub mod admin_organization_llm;
pub mod admin_organization_members;
pub mod admin_organization_oidc;
pub mod admin_organization_templates;
pub mod admin_organizations;
pub mod admin_previews;
pub mod admin_publishing;
pub mod admin_question_log;
pub mod admin_related;
pub mod admin_resets;
pub mod admin_restore;
pub mod admin_reviews;
pub mod admin_scheduling;
pub mod admin_settings;
pub mod admin_sso_exemptions;
pub mod admin_sso_required;
pub mod admin_templates;
pub mod admin_todo;
pub mod admin_tokens;
pub mod admin_translations;
pub mod admin_ui;
pub mod admin_unpublish_schedule;
pub mod admin_webhooks;
pub mod admin_workspace_llm;
pub mod admin_workspaces;
mod body_deadline;
pub mod delivery;
mod entry_write;
pub mod error;
pub mod extract;
mod mcp;
pub mod media_serve;
pub mod realtime;
pub mod serve;
mod signing_keys;

use std::ops::Deref;
use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderName, HeaderValue, header};
use axum::response::Response;
use axum::routing::{delete, get, patch, post, put};
use sqlx::PgPool;

use crate::config::Config;
use crate::db::Ident;
use crate::keys::KeyRing;
use crate::organization_slots::{OrganizationSlot, OrganizationSlots, Tenant};
use crate::slots::{KeyedSlot, KeyedSlots};
use error::ApiError;

/// リクエストの処理で共有する状態。
#[derive(Clone)]
pub struct AppState(Arc<Inner>);

/// 配信のクエリの実行枠（インスタンス全体と、組織・ワークスペースごと）。
pub struct QuerySlots {
    pub shared: OrganizationSlots,
    per_workspace:
        std::sync::Mutex<std::collections::HashMap<uuid::Uuid, Arc<tokio::sync::Semaphore>>>,
}

impl QuerySlots {
    fn new(total: u32) -> Self {
        Self {
            shared: OrganizationSlots::new(total as usize),
            per_workspace: std::sync::Mutex::default(),
        }
    }

    /// ワークスペースの実行枠。数はワークスペースの数までしか増えない。
    pub fn for_workspace(&self, ws: uuid::Uuid, limit: u32) -> Arc<tokio::sync::Semaphore> {
        let mut map = self
            .per_workspace
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.entry(ws)
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(limit as usize)))
            .clone()
    }
}

/// 取ったクエリの実行枠。捨てれば返る。
pub struct QuerySlot {
    _workspace: tokio::sync::OwnedSemaphorePermit,
    _shared: OrganizationSlot,
}

/// クエリの実行枠が空くのを待つ時間の上限。
const QUERY_SLOT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// リクエスト全体の上限（13-security.md「入口の上限」）。
/// - 処理時間: 本文の読み込みを含めて打ち切る。応答を返した後のストリーム（回答、WebSocket）は含まない
/// - 同時の数: 超えたら待たせずに断る（遅い接続でメモリを持たれ続けないように）
#[derive(Clone)]
struct RequestLimits {
    slots: Arc<tokio::sync::Semaphore>,
    timeout: std::time::Duration,
}

/// 処理時間の上限をかけない経路（デプロイと取り込みは長くかかり、途中で切ると移行が中断する）。
/// 本文を受け取る時間にだけ上限をかけ、1人が同時に行える数を [`LONG_REQUESTS_PER_USER`] までにする。
fn long_running(path: &str) -> bool {
    path.starts_with("/api/admin/templates/")
        || path.ends_with("/deploy")
        || path.ends_with("/imports")
        || path.ends_with("/template")
}

async fn limit_requests(
    axum::extract::State(limits): axum::extract::State<RequestLimits>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse as _;
    let Ok(_permit) = limits.slots.try_acquire() else {
        return error::ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "server_busy",
            "The server is handling too many requests.",
        )
        .into_response();
    };
    let response = if long_running(request.uri().path()) {
        let (request, expired) = body_deadline::limit(request, limits.timeout);
        let response = next.run(request).await;
        (!expired.load(std::sync::atomic::Ordering::Relaxed)).then_some(response)
    } else {
        tokio::time::timeout(limits.timeout, next.run(request))
            .await
            .ok()
    };
    response.unwrap_or_else(|| {
        error::ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "request_timeout",
            "The request took too long.",
        )
        .into_response()
    })
}

pub struct Inner {
    /// 普段用の接続のプール。
    pub pool: PgPool,
    /// 移行・ロールの作成用の接続（1本）。ワークスペースのスキーマとロールの作成にだけ使う（Q173, Q179）。
    pub migration: PgPool,
    /// 普段用の接続のロール（ワークスペースのロールへの切り替えの権限を付ける相手）。
    pub app_role: Ident,
    pub config: Config,
    /// 公開URLのオリジン（`https://host[:port]`）。`Origin` ヘッダーの確認に使う。
    pub public_origin: String,
    /// 認証アプリに表示する発行者の名前（公開URLのホスト名）。
    pub issuer: String,
    /// 回数の制限（配信API・回答・管理API・接続元ごと。正本はDB）。
    pub rate_limiter: crate::rate_limit::RateLimiter,
    /// 配信のクエリの実行枠。
    pub query_slots: QuerySlots,
    /// 同時に進める回答の枠。
    pub answer_slots: crate::answer::slots::AnswerSlots,
    /// 暗号化の鍵（TOTPの秘密などの保存に使う）。
    pub keys: KeyRing,
    /// 国を調べるデータ（設定したときだけ。Q175）。
    pub geoip: Option<crate::geoip::GeoIp>,
    /// 配信APIのスキーマ（テンプレートの版ごと）。
    pub graphql: crate::delivery::schema::Cache,
    /// サイト内検索の検索語の埋め込みのキャッシュ（10分。`search::query`）。
    pub search_cache: crate::search::query::Cache,
    /// パスキーの照合の設定（公開URLから作る。作れなければ起動時の検査で止める）。
    pub passkeys: Option<webauthn_rs::prelude::Webauthn>,
    /// 外部へのHTTPの送信の共通の仕組み（作れなければ起動時の検査で止める。作れないまま動いた場合は送らない）。
    pub egress: Option<crate::egress::Egress>,
    /// 組み込みJSの実行（URL生成関数など。Q89）。
    pub scripts: crate::script::Engine,
    /// 管理画面（設定したときだけ。読み込めなければ起動時の検査で止める）。
    pub admin_ui: Option<admin_ui::AdminUi>,
    /// 外部のOIDC/SSO（設定したときだけ）。
    pub oidc: Option<Arc<crate::auth::oidc::Oidc>>,
    /// 管理画面への即時の知らせ（WebSocket、計画の10番）。
    pub events: realtime::Events,
    /// トランザクションを持ったままフックを動かす処理の枠（[`AppState::hook_slot`]）。
    pub hook_slots: OrganizationSlots,
    /// 時間のかかる操作（デプロイ、取り込み、テンプレートの切り替え）の、利用者ごとの枠。
    long_requests: KeyedSlots<LongRequestKey>,
    /// 取り込みを処理している組織。
    imports: KeyedSlots<uuid::Uuid>,
    /// デプロイの順番。
    pub deploy_queue: crate::schema::deploy_queue::DeployQueue,
    /// メディアの同時配信の枠。
    pub media_serves: crate::media::slots::ServeSlots,
    /// 同時に行う画像の変換の枠（INV-MED-08）。
    pub media_transforms: Arc<tokio::sync::Semaphore>,
    /// 続いている画像の変換。
    pub running_transforms: crate::media::running::RunningTransforms,
    /// メディアのファイルの保存先。
    pub media_storage: crate::media::storage::Storage,
}

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

/// DBの接続（普段の処理用と、移行・ロールの作成用）と、普段の処理用のロール。
pub struct Database {
    pub pool: PgPool,
    pub migration: PgPool,
    pub app_role: Ident,
}

/// トランザクションを持ったままフックを動かす処理の枠の数。フックの `yomi.content.get` は2本目の接続を使うので、
/// 接続のプールを埋め尽くして互いに待ち続けないよう、接続を取る前に数を絞る（プールは16本）。
const HOOK_SLOTS: usize = 4;
/// 時間のかかる操作の枠を分けるキー: 組織の入口のセッションならその組織と、利用者。
/// 入口のセッションは分けて数える（ある組織のログインの仕組みから、同じ人のほかのセッションを止めさせない。`extract` の回数と同じ）。
type LongRequestKey = (Option<uuid::Uuid>, uuid::Uuid);
/// 時間のかかる操作の枠（[`AppState::long_request`]）。
pub type LongRequestSlot = KeyedSlot<LongRequestKey>;
/// 1人が同時に行える、時間のかかる操作の数（2026-12-27、持ち主の判断）。
const LONG_REQUESTS_PER_USER: usize = 4;
/// 上の数を超えたときに、やり直すまで待ってもらう時間（秒）。
const LONG_REQUEST_RETRY_SECONDS: u64 = 10;
/// 枠を待つ時間の上限。
const HOOK_SLOT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

impl AppState {
    /// 1回を数える。上限を超えていれば、次に試せるまでの秒数を返す（呼ぶ側が、何の上限かに合わせて 429 にする）。
    /// 数えられないときは 503（`ApiError::rate_limit_unavailable`）。
    pub async fn count_request(
        &self,
        subject: crate::rate_limit::Subject,
        limit: u32,
    ) -> Result<Result<(), u64>, error::ApiError> {
        self.rate_limiter
            .check(subject, limit)
            .await
            .map_err(|e| error::ApiError::rate_limit_unavailable(&e))
    }

    /// 接続元ごとの、ログインなど本人確認の試行の回数を数える（Q105）。
    pub async fn limit_login_attempts(&self, ip: std::net::IpAddr) -> Result<(), error::ApiError> {
        self.count_request(
            crate::rate_limit::Subject::LoginIp(ip),
            self.config.limits.login_attempts_per_ip_per_minute,
        )
        .await?
        .map_err(error::ApiError::rate_limited)
    }

    /// 時間のかかる操作の枠を取る。権限を確かめた後、本文を受け取る前に取り、終わるまで持つ。
    fn long_request(
        &self,
        current: &crate::auth::session::Current,
    ) -> Result<LongRequestSlot, ApiError> {
        let key = (current.entrance_organization_id, current.user_id);
        self.long_requests.try_acquire(key).ok_or_else(|| {
            ApiError::too_many(
                "too_many_long_requests",
                "Too many deployments, imports or template switches are in progress for this user. Try again shortly.",
                LONG_REQUEST_RETRY_SECONDS,
            )
        })
    }

    /// 組織の取り込みの番を取る。取り込みは時間の上限がなく、フックの枠を長く持つので、1つの組織で同時に1件までにする
    /// （2026-12-27、持ち主の判断）。
    async fn import_turn(&self, ws: uuid::Uuid) -> Result<KeyedSlot<uuid::Uuid>, ApiError> {
        let tenant = self.tenant(ws).await?;
        self.imports
            .try_acquire(tenant.organization_id)
            .ok_or_else(|| {
                ApiError::too_many(
                    "import_busy",
                    "Another import for the same organization is in progress. Try again shortly.",
                    LONG_REQUEST_RETRY_SECONDS,
                )
            })
    }

    /// ワークスペースの組織（枠を分けるため）。
    pub async fn tenant(&self, ws: uuid::Uuid) -> Result<Tenant, ApiError> {
        crate::workspace_db::lookup(&self.pool, ws)
            .await?
            .and_then(|db| db.tenant)
            .ok_or_else(ApiError::not_found)
    }

    /// クエリの実行枠を取る。少しの間だけ待ち、空かなければ `None`。
    pub(crate) async fn query_slot(
        &self,
        db: &crate::workspace_db::WorkspaceDb,
    ) -> Option<QuerySlot> {
        let per_workspace = self.query_slots.for_workspace(
            db.workspace_id,
            self.config.delivery.max_concurrent_queries_per_workspace,
        );
        let acquire = async {
            Some(QuerySlot {
                _workspace: per_workspace.acquire_owned().await.ok()?,
                _shared: self.query_slots.shared.acquire(db.tenant).await.ok()?,
            })
        };
        tokio::time::timeout(QUERY_SLOT_WAIT, acquire).await.ok()?
    }

    /// フックを動かす処理の枠を取る（トランザクションを始める前に呼ぶ）。空かなければ `server_busy` にする。
    pub async fn hook_slot(&self, ws: uuid::Uuid) -> Result<OrganizationSlot, error::ApiError> {
        let tenant = self.tenant(ws).await?;
        match tokio::time::timeout(HOOK_SLOT_WAIT, self.hook_slots.acquire(tenant)).await {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(_)) => Err(error::ApiError::internal()),
            Err(_) => Err(error::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "server_busy",
                "The server is handling too many requests.",
            )),
        }
    }

    pub fn new(
        database: Database,
        config: Config,
        keys: KeyRing,
        media_storage: crate::media::storage::Storage,
        egress: Option<crate::egress::Egress>,
        scripts: crate::script::Engine,
    ) -> Self {
        let Database {
            pool,
            migration,
            app_role,
        } = database;
        let public_origin = origin_of(&config.public_url);
        let issuer = public_origin
            .split_once("://")
            .map_or(public_origin.as_str(), |(_, host)| host)
            .to_owned();
        let media_serves = crate::media::slots::ServeSlots::new(&config.media);
        let rate_limiter = crate::rate_limit::RateLimiter::new(pool.clone());
        let query_slots = QuerySlots::new(config.delivery.max_concurrent_queries);
        let answer_slots = crate::answer::slots::AnswerSlots::new(&config.answer);
        // 起動時の設定の検査で、読み込めることは確かめてある。ここで失敗したら国を調べずに続ける
        let geoip = config
            .login_history
            .geoip_database
            .as_deref()
            .and_then(|path| {
                crate::geoip::GeoIp::open(path)
                    .inspect_err(|e| tracing::error!("GeoIP database is not available: {e:#}"))
                    .ok()
            });
        let passkeys = crate::auth::passkeys::relying_party(&config.public_url, &issuer)
            .inspect_err(|e| tracing::error!("passkeys are not available: {e:#}"))
            .ok();
        let admin_ui = config.admin.dist_dir.as_deref().and_then(|dir| {
            admin_ui::AdminUi::load(dir, config.media.public_base_url.as_deref())
                .inspect_err(|e| tracing::error!("admin UI is not available: {e:#}"))
                .ok()
        });
        let oidc = config
            .auth
            .oidc
            .clone()
            .map(|c| Arc::new(crate::auth::oidc::Oidc::new(c, &config.public_url)));
        Self(Arc::new(Inner {
            events: realtime::Events::default(),
            hook_slots: OrganizationSlots::new(HOOK_SLOTS),
            long_requests: KeyedSlots::new(LONG_REQUESTS_PER_USER),
            imports: KeyedSlots::new(1),
            deploy_queue: crate::schema::deploy_queue::DeployQueue::default(),
            media_serves,
            media_transforms: Arc::new(tokio::sync::Semaphore::new(
                config.media.max_concurrent_transforms as usize,
            )),
            running_transforms: crate::media::running::RunningTransforms::default(),
            media_storage,
            scripts,
            oidc,
            admin_ui,
            egress,
            pool,
            migration,
            app_role,
            config,
            public_origin,
            issuer,
            rate_limiter,
            query_slots,
            answer_slots,
            keys,
            geoip,
            passkeys,
            graphql: crate::delivery::schema::Cache::default(),
            search_cache: crate::search::query::Cache::default(),
        }))
    }
}

/// URLのオリジン（スキーム・ホスト・ポート）。末尾のスラッシュやパスは除く。
fn origin_of(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("https", url));
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    format!(
        "{}://{}",
        scheme.to_ascii_lowercase(),
        authority.to_ascii_lowercase()
    )
}

/// すべての応答に付けるセキュリティヘッダー（Q114）。
/// 管理APIはHTMLを返さないので、CSPはすべてを禁じる。管理画面（SPA）は配信のときに自分のCSPを付ける。
const SECURITY_HEADERS: &[(&str, &str)] = &[
    (
        "content-security-policy",
        "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    ),
    (
        "strict-transport-security",
        "max-age=63072000; includeSubDomains",
    ),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("referrer-policy", "no-referrer"),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
    ("cache-control", "no-store"),
];

async fn security_headers(mut res: Response) -> Response {
    let headers = res.headers_mut();
    for (name, value) in SECURITY_HEADERS {
        let name = HeaderName::from_static(name);
        if !headers.contains_key(&name) {
            headers.insert(name, HeaderValue::from_static(value));
        }
    }
    // CORSは許さない（Q110）。どこかで付けられても消す
    headers.remove(header::ACCESS_CONTROL_ALLOW_ORIGIN);
    headers.remove(header::ACCESS_CONTROL_ALLOW_CREDENTIALS);
    res
}

/// URLのクエリに配信APIのキーや個人トークンらしい値があれば、処理せずに拒否する（INV-AUTH-11）。
/// ヘッダーにも正しく付いていても拒否する（URLに載った時点で、ログなどに漏れたものとして扱う）。
async fn reject_credentials_in_url(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if req
        .uri()
        .query()
        .is_some_and(crate::auth::personal_tokens::credential_in_query)
    {
        return axum::response::IntoResponse::into_response(ApiError::new(
            axum::http::StatusCode::UNAUTHORIZED,
            "credential_in_url",
            "Send keys and tokens in the Authorization header, not in the URL. Revoke the one you sent.",
        ));
    }
    next.run(req).await
}

async fn not_found() -> ApiError {
    ApiError::not_found()
}

/// 回数制限で断った応答（429）を、管理者への通知の急増の検知に数える（計画の15番）。
async fn count_rate_limited(
    axum::extract::State(trusted): axum::extract::State<std::sync::Arc<Vec<std::net::IpAddr>>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let ip = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| extract::client_ip(c.0.ip(), req.headers(), &trusted));
    let res = next.run(req).await;
    if res.status() == axum::http::StatusCode::TOO_MANY_REQUESTS {
        crate::alerts::note(crate::alerts::Kind::RateLimited, ip, None);
    }
    res
}

pub fn router(state: AppState) -> Router {
    let trusted = std::sync::Arc::new(state.config.trusted_proxies.clone());
    let limits = RequestLimits {
        slots: Arc::new(tokio::sync::Semaphore::new(
            state.config.limits.max_concurrent_requests as usize,
        )),
        timeout: std::time::Duration::from_secs(state.config.limits.request_timeout_seconds),
    };
    let admin = Router::new()
        .route(
            "/session",
            post(admin_auth::login).delete(admin_auth::logout),
        )
        .route("/session/mfa", post(admin_auth::login_mfa))
        .route(
            "/session/mfa/passkey",
            post(admin_auth::begin_login_passkey),
        )
        .route("/session/reauth", post(admin_auth::reauth))
        .route("/session/reauth/oidc", post(admin_oidc::start_reauth))
        .route("/session/oidc", get(admin_oidc::info))
        .route("/session/oidc/start", post(admin_oidc::start_login))
        .route("/session/oidc/callback", get(admin_oidc::callback))
        .route(
            "/session/oidc/organizations/{org}/callback",
            get(admin_oidc::organization_callback),
        )
        .route("/session/oidc/complete", post(admin_oidc::complete))
        .route("/me/identities/oidc/start", post(admin_oidc::start_link))
        .route(
            "/session/reauth/passkey",
            post(admin_auth::begin_reauth_passkey),
        )
        .route(
            "/me/mfa/passkeys",
            get(admin_mfa::list_passkeys).post(admin_mfa::begin_passkey),
        )
        .route("/me/mfa/passkeys/confirm", post(admin_mfa::confirm_passkey))
        .route("/me/mfa/passkeys/{id}", delete(admin_mfa::remove_passkey))
        .route("/me", get(admin_auth::me).patch(admin_auth::update_me))
        .route("/me/password", post(admin_auth::change_password))
        .route("/me/sessions", get(admin_auth::list_sessions))
        .route("/me/sessions/{id}", delete(admin_auth::revoke_session))
        .route("/me/login-history", get(admin_auth::login_history))
        .route("/me/identities", get(admin_auth::list_identities))
        .route(
            "/me/organizations",
            get(admin_organizations::my_organizations),
        )
        .route("/me/identities/{id}", delete(admin_oidc::unlink))
        .route(
            "/me/mfa/totp",
            post(admin_mfa::begin_totp).delete(admin_mfa::disable_totp),
        )
        .route("/me/mfa/totp/confirm", post(admin_mfa::confirm_totp))
        .route(
            "/me/mfa/recovery-codes",
            post(admin_mfa::regenerate_recovery_codes),
        )
        .route("/users", get(admin_workspaces::list_users))
        .route(
            "/users/{user}/organizations",
            get(admin_organizations::user_organizations),
        )
        .route(
            "/organizations",
            get(admin_organizations::list_organizations)
                .post(admin_organizations::create_organization),
        )
        .route(
            "/organizations/{org}",
            get(admin_organizations::get_organization)
                .patch(admin_organizations::update_organization)
                .delete(admin_organizations::delete_organization),
        )
        .route(
            "/organizations/{org}/usage",
            get(admin_organization_caps::get_usage),
        )
        .route(
            "/organizations/{org}/llm",
            get(admin_organization_llm::get)
                .put(admin_organization_llm::put)
                .delete(admin_organization_llm::delete),
        )
        .route(
            "/organizations/{org}/oidc",
            get(admin_organization_oidc::get)
                .put(admin_organization_oidc::put)
                .delete(admin_organization_oidc::delete),
        )
        .route(
            "/organizations/{org}/sso-required",
            get(admin_sso_required::get).put(admin_sso_required::put),
        )
        .route(
            "/organizations/{org}/sso-exemptions",
            get(admin_sso_exemptions::list),
        )
        .route(
            "/organizations/{org}/sso-exemptions/{user}",
            put(admin_sso_exemptions::put).delete(admin_sso_exemptions::remove),
        )
        .route(
            "/organizations/{org}/jit-domains",
            post(admin_organization_oidc::assign_domain),
        )
        .route(
            "/organizations/{org}/jit-domains/{domain}",
            delete(admin_organization_oidc::unassign_domain),
        )
        .route(
            "/organizations/{org}/llm/workspace-overrides",
            put(admin_organization_llm::put_workspace_overrides),
        )
        .route(
            "/organizations/{org}/llm/embedding-switch",
            get(admin_organization_llm::get_embedding_switch)
                .post(admin_organization_llm::start_embedding_switch),
        )
        .route(
            "/organizations/{org}/workspaces",
            get(admin_organizations::list_workspaces),
        )
        .route(
            "/organizations/{org}/members",
            get(admin_organizations::list_members),
        )
        .route(
            "/organizations/{org}/invitations",
            get(admin_organizations::list_invitations).post(admin_organizations::invite),
        )
        .route(
            "/organizations/{org}/invitations/{id}",
            delete(admin_organizations::revoke_invitation),
        )
        .route(
            "/organizations/{org}/admins/{user}",
            put(admin_organizations::grant_admin).delete(admin_organizations::revoke_admin),
        )
        .route(
            "/organizations/{org}/members/{user}",
            delete(admin_organization_members::remove_member),
        )
        .route(
            "/organizations/{org}/members/{user}/password-reset",
            post(admin_resets::issue_password_reset_in_organization),
        )
        .route(
            "/organizations/{org}/members/{user}/mfa-reset",
            post(admin_resets::issue_mfa_reset_in_organization),
        )
        .route(
            "/organizations/{org}/workspaces/{ws}/members/me",
            put(admin_organization_members::assign_own_role),
        )
        .route(
            "/organizations/{org}/audit-log",
            get(admin_audit::organization),
        )
        .route(
            "/organizations/{org}/audit-log/export",
            get(admin_audit::organization_export),
        )
        .route(
            "/organizations/{org}/audit-sinks",
            get(admin_audit_sinks::organization_list).post(admin_audit_sinks::organization_create),
        )
        .route(
            "/organizations/{org}/audit-sinks/{id}",
            delete(admin_audit_sinks::organization_delete),
        )
        .route(
            "/organizations/{org}/audit-sinks/{id}/resume",
            post(admin_audit_sinks::organization_resume),
        )
        .route(
            "/organizations/{org}/notifications",
            get(admin_notifications::organization),
        )
        .route(
            "/organizations/{org}/notifications/{id}/read",
            post(admin_notifications::read_organization),
        )
        .route(
            "/workspaces",
            get(admin_workspaces::list_workspaces).post(admin_workspaces::create_workspace),
        )
        .route(
            "/workspaces/{ws}",
            get(admin_workspaces::get_workspace).delete(admin_workspaces::delete_workspace),
        )
        .route(
            "/workspaces/{ws}/settings",
            patch(admin_settings::patch_settings),
        )
        .route("/ws", get(realtime::connect))
        .route(
            "/workspaces/{ws}/entries/{id}/edit-lock",
            get(admin_locks::get_lock).post(admin_locks::acquire),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/edit-lock/take-over",
            post(admin_locks::take_over),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/edit-lock/{lock}/heartbeat",
            post(admin_locks::heartbeat),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/edit-lock/{lock}",
            delete(admin_locks::release),
        )
        .route("/workspaces/{ws}/schema", get(admin_templates::schema_info))
        .route(
            "/workspaces/{ws}/template",
            post(admin_templates::switch_template),
        )
        .route(
            "/workspaces/{ws}/template/export",
            post(admin_templates::switch_template_export),
        )
        .route(
            "/workspaces/{ws}/template-options",
            get(admin_templates::template_options),
        )
        .route("/templates", get(admin_templates::list_templates))
        .route(
            "/workspaces/{ws}/hook-secrets",
            get(admin_hook_secrets::list),
        )
        .route(
            "/workspaces/{ws}/hook-secrets/{name}",
            put(admin_hook_secrets::save).delete(admin_hook_secrets::delete),
        )
        .route(
            "/workspaces/{ws}/entries",
            get(admin_entries::list).post(admin_entries::create),
        )
        .route(
            "/workspaces/{ws}/entries/{id}",
            get(admin_entries::get).delete(admin_publishing::delete),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/draft",
            put(admin_entries::save_draft),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/publish",
            post(admin_publishing::publish),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/publish-check",
            get(admin_publishing::publish_check),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/assist/conflicts",
            get(admin_assist::get_conflicts).post(admin_assist::start_conflicts),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/assist/stale",
            get(admin_assist::get_stale).post(admin_assist::start_stale),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/assist/structure",
            get(admin_assist::get_structure).post(admin_assist::start_structure),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/assist/proofread",
            get(admin_assist::get_proofread).post(admin_assist::start_proofread),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/assist/summary",
            get(admin_assist::get_summary).post(admin_assist::start_summary),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/assist/title",
            get(admin_assist::get_title).post(admin_assist::start_title),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/assist/alt-text/{media}",
            get(admin_assist::get_alt_text).post(admin_assist::start_alt_text),
        )
        .route(
            "/workspaces/{ws}/question-log/candidates/{id}/outline",
            get(admin_assist::get_outline).post(admin_assist::start_outline),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/unpublish",
            post(admin_publishing::unpublish),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/restore",
            post(admin_restore::restore),
        )
        .route("/workspaces/{ws}/deleted-entries", get(admin_restore::list))
        .route(
            "/workspaces/{ws}/deleted-entries/settings",
            get(admin_restore::get_settings).put(admin_restore::put_settings),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/related",
            get(admin_related::get).put(admin_related::put),
        )
        .route(
            "/workspaces/{ws}/related/recompute",
            post(admin_related::recompute),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/publish-settings",
            get(admin_publishing::get_settings).patch(admin_publishing::change_settings),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/versions",
            get(admin_publishing::versions),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/versions/{vid}",
            get(admin_publishing::version),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/versions/{vid}/erase-candidates",
            get(admin_publishing::erase_candidates),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/versions/{vid}/erase",
            post(admin_publishing::erase),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/translations",
            post(admin_translations::create),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/translation",
            get(admin_translations::info),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/translation/source-diff",
            get(admin_translations::source_diff),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/translation/reflected",
            post(admin_translations::mark_reflected),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/translation/source",
            put(admin_translations::set_source),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/url-history",
            get(admin_publishing::url_history),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/versions/{vid}/correction-note",
            put(admin_corrections::put_note),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/versions/{vid}/correction-note/history",
            get(admin_corrections::note_history),
        )
        .route(
            "/workspaces/{ws}/correction-templates",
            get(admin_corrections::get_templates).put(admin_corrections::put_templates),
        )
        .route(
            "/workspaces/{ws}/corrections/unwritten",
            get(admin_corrections::unwritten),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/freshness",
            get(admin_corrections::get_freshness),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/verify",
            post(admin_corrections::verify),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/review",
            put(admin_corrections::put_review),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/review-request",
            get(admin_reviews::get_review)
                .post(admin_reviews::create_review)
                .patch(admin_reviews::change_reviewer),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/review-request/reject",
            post(admin_reviews::reject),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/review-request/withdraw",
            post(admin_reviews::withdraw),
        )
        .route("/workspaces/{ws}/reviewers", get(admin_reviews::reviewers))
        .route(
            "/workspaces/{ws}/entries/{id}/schedule",
            get(admin_scheduling::get_schedule)
                .put(admin_scheduling::put_schedule)
                .delete(admin_scheduling::delete_schedule),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/unpublish-schedule",
            put(admin_unpublish_schedule::put).delete(admin_unpublish_schedule::delete),
        )
        .route("/workspaces/{ws}/schedules", get(admin_scheduling::lists))
        .route("/workspaces/{ws}/todo", get(admin_todo::todo))
        .route(
            "/workspaces/{ws}/link-checks",
            get(admin_link_checks::overview),
        )
        .route(
            "/workspaces/{ws}/link-checks/settings",
            put(admin_link_checks::put_settings),
        )
        .route(
            "/workspaces/{ws}/link-checks/run",
            post(admin_link_checks::run),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/link-checks",
            get(admin_link_checks::entry),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/link-checks/confirm",
            post(admin_link_checks::confirm),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/link-checks/exclusion",
            put(admin_link_checks::exclusion),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/preview-tokens",
            post(admin_previews::issue),
        )
        .route(
            "/workspaces/{ws}/entries/{id}/preview-tokens/{token}",
            delete(admin_previews::revoke),
        )
        .route(
            "/workspaces/{ws}/review-requests",
            get(admin_reviews::lists),
        )
        .route(
            "/workspaces/{ws}/reviews/expired",
            get(admin_corrections::expired),
        )
        .route(
            "/templates/{name}/deploy",
            post(admin_templates::deploy_template),
        )
        .route(
            "/bundled-templates",
            get(admin_templates::bundled_templates),
        )
        .route(
            "/bundled-templates/{name}/deploy",
            post(admin_templates::deploy_bundled_template),
        )
        .route(
            "/organizations/{org}/templates/{name}/deploy",
            post(admin_organization_templates::deploy),
        )
        .route(
            "/organizations/{org}/templates",
            get(admin_organization_templates::list),
        )
        .route(
            "/organizations/{org}/bundled-templates",
            get(admin_organization_templates::bundled),
        )
        .route(
            "/organizations/{org}/bundled-templates/{name}/deploy",
            post(admin_organization_templates::deploy_bundled),
        )
        .route(
            "/workspaces/{ws}/members",
            get(admin_workspaces::list_members),
        )
        .route(
            "/workspaces/{ws}/members/{user}",
            get(admin_workspaces::get_member)
                .patch(admin_workspaces::change_member_role)
                .delete(admin_workspaces::remove_member),
        )
        .route(
            "/workspaces/{ws}/invitations",
            get(admin_invitations::list).post(admin_invitations::invite),
        )
        .route(
            "/workspaces/{ws}/invitations/{id}",
            delete(admin_invitations::revoke),
        )
        .route(
            "/invitations/accept",
            post(admin_invitations::accept_as_new),
        )
        .route(
            "/me/invitations/accept",
            post(admin_invitations::accept_as_member),
        )
        .route(
            "/password-resets",
            post(admin_resets::request_password_reset),
        )
        .route(
            "/password-resets/complete",
            post(admin_resets::complete_password_reset),
        )
        .route(
            "/mfa-resets/complete",
            post(admin_resets::complete_mfa_reset),
        )
        .route(
            "/workspaces/{ws}/members/{user}/password-reset",
            post(admin_resets::issue_password_reset_in_workspace),
        )
        .route(
            "/workspaces/{ws}/members/{user}/mfa-reset",
            post(admin_resets::issue_mfa_reset_in_workspace),
        )
        .route(
            "/users/{user}/password-reset",
            post(admin_resets::issue_password_reset),
        )
        .route(
            "/users/{user}/mfa-reset",
            post(admin_resets::issue_mfa_reset),
        )
        .route(
            "/me/tokens",
            get(admin_tokens::list).post(admin_tokens::create),
        )
        .route("/me/tokens/{id}", delete(admin_tokens::revoke))
        .route(
            "/workspaces/{ws}/api-keys",
            get(admin_api_keys::list).post(admin_api_keys::create),
        )
        .route(
            "/workspaces/{ws}/api-keys/{id}",
            delete(admin_api_keys::revoke),
        )
        .route("/audit-log", get(admin_audit::instance))
        .route("/audit-log/export", get(admin_audit::instance_export))
        .route("/notifications", get(admin_notifications::instance))
        .route(
            "/notifications/{id}/read",
            post(admin_notifications::read_instance),
        )
        .route(
            "/workspaces/{ws}/notifications/{id}/read",
            post(admin_notifications::read_workspace),
        )
        .route(
            "/workspaces/{ws}/imports",
            // まとめて送るので、本文の上限を大きくする（画像は別にアップロードする）
            post(admin_import::import)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route("/workspaces/{ws}/audit-log", get(admin_audit::workspace))
        .route(
            "/workspaces/{ws}/audit-log/export",
            get(admin_audit::workspace_export),
        )
        .route(
            "/workspaces/{ws}/audit-sinks",
            get(admin_audit_sinks::list).post(admin_audit_sinks::create),
        )
        .route(
            "/workspaces/{ws}/audit-sinks/{id}",
            delete(admin_audit_sinks::delete),
        )
        .route(
            "/workspaces/{ws}/audit-sinks/{id}/resume",
            post(admin_audit_sinks::resume),
        )
        .route(
            "/workspaces/{ws}/webhooks",
            get(admin_webhooks::list).post(admin_webhooks::create),
        )
        .route(
            "/workspaces/{ws}/webhooks/{id}",
            delete(admin_webhooks::delete),
        )
        .route(
            "/workspaces/{ws}/webhooks/{id}/test",
            post(admin_webhooks::test),
        )
        .route(
            "/workspaces/{ws}/webhooks/{id}/rotate-secret",
            post(admin_webhooks::rotate_secret),
        )
        .route(
            "/workspaces/{ws}/webhooks/{id}/deliveries",
            get(admin_webhooks::deliveries),
        )
        .route(
            "/workspaces/{ws}/media",
            get(admin_media::list).post(admin_media::upload).layer(
                axum::extract::DefaultBodyLimit::max(
                    usize::try_from(state.config.media.max_file_bytes).unwrap_or(usize::MAX),
                ),
            ),
        )
        .route(
            "/workspaces/{ws}/media/{id}",
            get(admin_media::get).delete(admin_media::delete),
        )
        .route(
            "/workspaces/{ws}/limits",
            get(admin_media::get_limits).put(admin_media::set_limits),
        )
        .route("/embedding-switch", get(admin_embedding_switch::get))
        .route(
            "/embedding-switch/start",
            post(admin_embedding_switch::start),
        )
        .route(
            "/workspaces/{ws}/budgets/embedding",
            get(admin_budgets::get_embedding).put(admin_budgets::set_embedding),
        )
        .route(
            "/workspaces/{ws}/budgets/answer",
            get(admin_budgets::get_answer).put(admin_budgets::set_answer),
        )
        .route(
            "/workspaces/{ws}/budgets/assist",
            get(admin_budgets::get_assist).put(admin_budgets::set_assist),
        )
        .route(
            "/workspaces/{ws}/assist-settings",
            get(admin_assist::get_settings).put(admin_assist::put_settings),
        )
        .route(
            "/workspaces/{ws}/answer-test",
            post(admin_answer_test::post),
        )
        .route(
            "/workspaces/{ws}/answer-settings",
            get(admin_answer_settings::get).put(admin_answer_settings::put),
        )
        .route(
            "/workspaces/{ws}/llm",
            get(admin_workspace_llm::get)
                .put(admin_workspace_llm::put)
                .delete(admin_workspace_llm::delete),
        )
        .route(
            "/workspaces/{ws}/llm/embedding-switch",
            post(admin_workspace_llm::start_embedding_switch),
        )
        .route(
            "/workspaces/{ws}/question-log/settings",
            get(admin_question_log::get_settings).put(admin_question_log::put_settings),
        )
        .route(
            "/workspaces/{ws}/question-log",
            get(admin_question_log::view),
        )
        .route(
            "/workspaces/{ws}/question-log/candidates/{id}",
            delete(admin_question_log::delete_candidate),
        )
        .route(
            "/workspaces/{ws}/question-log/candidates/delete",
            post(admin_question_log::delete_candidates),
        )
        .route(
            "/workspaces/{ws}/question-log/reembedding",
            post(admin_question_log::start_reembedding),
        )
        .fallback(not_found);
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/media/{ws}/{file}", get(media_serve::serve))
        .route("/ws/{ws}/graphql", get(delivery::get).post(delivery::post))
        .route("/ws/{ws}/graphql/queries", post(delivery::register))
        .route("/ws/{ws}/preview", get(delivery::preview_info))
        .route("/ws/{ws}/mcp", post(mcp::post))
        .route(
            "/.well-known/yomi-signing-keys/{ws}",
            get(signing_keys::well_known),
        )
        .nest("/api/admin", admin)
        .route("/admin", get(admin_ui::root_redirect))
        .route("/admin/", get(admin_ui::index))
        .route("/admin/{*rel}", get(admin_ui::serve))
        .fallback(not_found)
        .with_state(state)
        .layer(axum::middleware::from_fn_with_state(limits, limit_requests))
        .layer(axum::middleware::from_fn_with_state(
            trusted,
            count_rate_limited,
        ))
        .layer(axum::middleware::from_fn(reject_credentials_in_url))
        .layer(axum::middleware::map_response(security_headers))
        // 断ったリクエストも数えるよう、いちばん外側で数える
        .layer(axum::middleware::from_fn(crate::metrics::track_requests))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins() {
        assert_eq!(
            origin_of("https://YOMI.example.com/"),
            "https://yomi.example.com"
        );
        assert_eq!(
            origin_of("https://yomi.example.com:8443/admin?x"),
            "https://yomi.example.com:8443"
        );
    }
}
