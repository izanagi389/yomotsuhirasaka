//! 管理API: 本人の多要素認証（TOTPと復旧コード）の設定。
//!
//! | メソッド | パス | 内容 |
//! |---|---|---|
//! | POST | /api/admin/me/mfa/totp | TOTPの設定を始める（秘密と otpauth のURLを返す） |
//! | POST | /api/admin/me/mfa/totp/confirm | コードを確かめて有効にする（復旧コードを返す。他のセッションは失効） |
//! | DELETE | /api/admin/me/mfa/totp | TOTPを止める（復旧コードも消す。他のセッションは失効） |
//! | POST | /api/admin/me/mfa/recovery-codes | 復旧コードを作り直す |
//! | GET | /api/admin/me/mfa/passkeys | 本人のパスキーの一覧 |
//! | POST | /api/admin/me/mfa/passkeys | パスキーの登録を始める（`navigator.credentials.create()` に渡す値を返す） |
//! | POST | /api/admin/me/mfa/passkeys/confirm | 登録を終える（最初の方法なら復旧コードを返す。他のセッションは失効） |
//! | DELETE | /api/admin/me/mfa/passkeys/{id} | パスキーを解除する（他のセッションは失効） |
//!
//! TOTPとパスキーは併用できる。どちらか1つでもあれば、多要素認証を設定していることになる。
//! 復旧コードは、最初の方法を設定したときに発行し、方法がすべてなくなったときに消す。
//!
//! どれも再認証が必要（多要素認証を設定した人は、多要素認証で再認証する）。
//! 設定の開始と確定は、全員への多要素認証の必須（Q197）で他の操作を止められている人もできる。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use super::AppState;
use super::admin_auth::notify;
use super::error::ApiError;
use super::extract::{
    AuthSession, AuthSessionForMfaSetup, JsonBody, refuse_organization_session,
    require_cookie_session,
};
use crate::audit::{self, action};
use crate::auth::{mfa, passkeys, session};
use crate::mail::notify::Event;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpSetup {
    /// 認証アプリに手で入力するための秘密（Base32）。この応答でだけ渡す。
    secret: String,
    /// 認証アプリに読み込ませるURL（QRコードは管理画面で作る）。
    otpauth_url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryCodes {
    /// 一度だけ表示する復旧コード。
    recovery_codes: Vec<String>,
}

fn already_enabled() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "mfa_already_enabled",
        "The authenticator app is already set up. Remove it first to set it up again.",
    )
}

fn not_enabled() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "mfa_not_enabled",
        "Multi-factor authentication is not enabled.",
    )
}

/// 多要素認証を変える前の確認。組織の入口のセッションでは、CMS側のパスキー・TOTP・復旧コードでの再認証を求める。
/// 多要素認証をまだ何も設定していない人は確かめる要素がないので断る（最初のパスキーは [`require_passkey_enrollment`]）
/// （13-security.md「組織のセッション」、INV-ORG-12）。
fn require_mfa_change(current: &session::Current) -> Result<(), ApiError> {
    if !current.mfa_enabled {
        refuse_organization_session(current)?;
    }
    if !current.may_change_mfa() {
        return Err(ApiError::reauth_required());
    }
    Ok(())
}

/// パスキーを登録する前の確認。
/// 組織の入口のセッションで最初のパスキーを登録できるのは、ほかにログインする手段がない人だけ。
/// ほかの手段がある人にも許すと、組織の管理者がIdPで本人のログインを偽って自分のパスキーを登録し、
/// 本人をほかの手段のログインからも締め出せる（13-security.md「組織のセッション」、INV-ORG-12）。
async fn require_passkey_enrollment(
    state: &AppState,
    current: &session::Current,
) -> Result<(), ApiError> {
    if current.entrance_organization_id.is_some()
        && !current.mfa_enabled
        && signs_in_outside_organizations(&state.pool, current.user_id).await?
    {
        refuse_organization_session(current)?;
    }
    require_own_passkey(current)?;
    if !current.may_enroll_passkey() {
        return Err(ApiError::reauth_required());
    }
    Ok(())
}

/// 既にパスキーを持っている人には、パスキーを足す・外す前に、パスキーで確かめさせる（2026-12-28、持ち主の判断）。
/// 盗んだTOTPや復旧コードで、自分のパスキーを足されないようにするため。足されると、後でSSO必須の例外に指定された
/// ときにも届いてしまう（13-security.md「SSO必須」、INV-ORG-14）。パスキーを失くした人は、多要素認証のリセットを頼む。
fn require_own_passkey(current: &session::Current) -> Result<(), ApiError> {
    if current.has_passkey && !current.passkey_confirmed {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "passkey_confirmation_required",
            "Confirm with one of your passkeys before you change your passkeys.",
        ));
    }
    Ok(())
}

/// 組織の入口のほかに、ログインする手段（パスワードか、インスタンスの入口でのひも付け）があるか。
async fn signs_in_outside_organizations(
    pool: &sqlx::PgPool,
    user_id: uuid::Uuid,
) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT u.password_hash IS NOT NULL
                OR EXISTS (SELECT 1 FROM yomi.external_identities x
                           WHERE x.user_id = u.id AND x.entrance_organization_id IS NULL)
         FROM yomi.users u WHERE u.id = $1",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?)
}

pub async fn begin_totp(
    State(state): State<AppState>,
    AuthSessionForMfaSetup(current): AuthSessionForMfaSetup,
) -> Result<Json<TotpSetup>, ApiError> {
    require_cookie_session(&current)?;
    require_mfa_change(&current)?;
    if mfa::totp_enabled(&state.pool, current.user_id).await? {
        return Err(already_enabled());
    }
    let enrollment = mfa::begin_enrollment(
        &state.pool,
        &state.keys,
        current.user_id,
        &current.email,
        &state.issuer,
    )
    .await?;
    Ok(Json(TotpSetup {
        secret: enrollment.secret_base32,
        otpauth_url: enrollment.otpauth_url,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmRequest {
    code: String,
}

/// 設定を確定する。多要素認証の変更なので、他のセッションをすべて失効させる（Q107）。
pub async fn confirm_totp(
    State(state): State<AppState>,
    AuthSessionForMfaSetup(current): AuthSessionForMfaSetup,
    JsonBody(req): JsonBody<ConfirmRequest>,
) -> Result<Json<RecoveryCodes>, ApiError> {
    require_cookie_session(&current)?;
    require_mfa_change(&current)?;
    if mfa::totp_enabled(&state.pool, current.user_id).await? {
        return Err(already_enabled());
    }
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let Some(codes) =
        mfa::confirm_enrollment(&mut tx, &state.keys, current.user_id, &req.code).await?
    else {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_mfa_code",
            "The verification code is incorrect, or setup was not started.",
        ));
    };
    session::revoke_others(&mut *tx, current.user_id, current.id).await?;
    notify(&state, &mut *tx, &current, Event::MfaEnabled).await?;
    audit::record(
        &mut *tx,
        None,
        Some(current.user_id),
        action::TOTP_ENABLED,
        &[current.user_id],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    // 今コードを確かめたので、このセッションは本人確認を済ませたものとする
    session::mark_reauthenticated(&state.pool, current.id, session::Method::Totp).await?;
    Ok(Json(RecoveryCodes {
        recovery_codes: codes,
    }))
}

/// TOTPを止める（パスキーが残っていれば、多要素認証は続く）。多要素認証の変更なので、他のセッションをすべて失効させる（Q107）。
pub async fn disable_totp(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
) -> Result<StatusCode, ApiError> {
    require_cookie_session(&current)?;
    require_mfa_change(&current)?;
    if !mfa::totp_enabled(&state.pool, current.user_id).await? {
        return Err(not_enabled());
    }
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let still = mfa::remove_totp(&mut tx, current.user_id).await?;
    session::revoke_others(&mut *tx, current.user_id, current.id).await?;
    let event = if still {
        Event::TotpRemoved
    } else {
        Event::MfaDisabled
    };
    notify(&state, &mut *tx, &current, event).await?;
    audit::record(
        &mut *tx,
        None,
        Some(current.user_id),
        action::TOTP_REMOVED,
        &[current.user_id],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn regenerate_recovery_codes(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
) -> Result<Json<RecoveryCodes>, ApiError> {
    require_cookie_session(&current)?;
    require_mfa_change(&current)?;
    if !current.mfa_enabled {
        return Err(not_enabled());
    }
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let codes = mfa::replace_recovery_codes(&mut tx, current.user_id).await?;
    notify(&state, &mut *tx, &current, Event::RecoveryCodesRegenerated).await?;
    audit::record(
        &mut *tx,
        None,
        Some(current.user_id),
        action::RECOVERY_CODES_REGENERATED,
        &[current.user_id],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(RecoveryCodes {
        recovery_codes: codes,
    }))
}

fn passkeys_unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "passkeys_unavailable",
        "Passkeys are not available on this server.",
    )
}

/// パスキーの名前の上限（文字数）。
const MAX_PASSKEY_NAME_CHARS: usize = 100;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BeginPasskey {
    /// 見分けるための名前（例: 「仕事のノートPC」）。
    name: String,
}

pub async fn list_passkeys(
    State(state): State<AppState>,
    AuthSessionForMfaSetup(current): AuthSessionForMfaSetup,
) -> Result<Json<Vec<passkeys::Summary>>, ApiError> {
    require_cookie_session(&current)?;
    Ok(Json(passkeys::list(&state.pool, current.user_id).await?))
}

/// パスキーの登録を始める。再認証が必要（パスキーのないSSOの管理者は、IdPでのログインの直後でもよい。Q131）。
pub async fn begin_passkey(
    State(state): State<AppState>,
    AuthSessionForMfaSetup(current): AuthSessionForMfaSetup,
    JsonBody(req): JsonBody<BeginPasskey>,
) -> Result<Json<webauthn_rs::prelude::CreationChallengeResponse>, ApiError> {
    require_cookie_session(&current)?;
    require_passkey_enrollment(&state, &current).await?;
    let name = req.name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_PASSKEY_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request(
            "`name` must be 1 to 100 characters without control characters.",
        ));
    }
    let rp = state.passkeys.as_ref().ok_or_else(passkeys_unavailable)?;
    match passkeys::begin_registration(
        &state.pool,
        rp,
        current.id,
        current.user_id,
        &current.email,
        name,
    )
    .await?
    {
        Ok(challenge) => Ok(Json(challenge)),
        Err(_) => Err(ApiError::new(
            StatusCode::CONFLICT,
            "too_many_passkeys",
            "Remove a passkey before adding another one.",
        )),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmPasskey {
    /// `navigator.credentials.create()` の結果。
    credential: Box<webauthn_rs::prelude::RegisterPublicKeyCredential>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyAdded {
    id: uuid::Uuid,
    /// 最初の多要素認証の方法だったときだけ、一度だけ表示する復旧コード。2つ目以降なら空。
    recovery_codes: Vec<String>,
}

/// パスキーの登録を終える。多要素認証の変更なので、他のセッションをすべて失効させる（Q107）。
pub async fn confirm_passkey(
    State(state): State<AppState>,
    AuthSessionForMfaSetup(current): AuthSessionForMfaSetup,
    JsonBody(req): JsonBody<ConfirmPasskey>,
) -> Result<(StatusCode, Json<PasskeyAdded>), ApiError> {
    require_cookie_session(&current)?;
    require_passkey_enrollment(&state, &current).await?;
    let rp = state.passkeys.as_ref().ok_or_else(passkeys_unavailable)?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let registered = match passkeys::finish_registration(
        &state.pool,
        &mut tx,
        rp,
        current.id,
        current.user_id,
        &req.credential,
    )
    .await?
    {
        Ok(r) => r,
        Err(passkeys::Refused::AlreadyRegistered) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "passkey_already_registered",
                "This passkey is already registered.",
            ));
        }
        Err(passkeys::Refused::TooMany) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "too_many_passkeys",
                "Remove a passkey before adding another one.",
            ));
        }
        Err(_) => {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_passkey",
                "The passkey could not be verified, or registration was not started.",
            ));
        }
    };
    session::revoke_others(&mut *tx, current.user_id, current.id).await?;
    // 同時の別の登録が先に終わっていれば、このセッションは失効している（前の確認をすり抜けて2つ目を足させない）
    if !session::lock_active(&mut *tx, current.id).await? {
        return Err(ApiError::unauthenticated());
    }
    notify(&state, &mut *tx, &current, Event::PasskeyAdded).await?;
    audit::record(
        &mut *tx,
        None,
        Some(current.user_id),
        action::PASSKEY_ADDED,
        &[current.user_id],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    // 今パスキーで本人を確かめたので、このセッションは本人確認を済ませたものとする
    session::mark_reauthenticated(&state.pool, current.id, session::Method::Passkey).await?;
    Ok((
        StatusCode::CREATED,
        Json(PasskeyAdded {
            id: registered.id,
            recovery_codes: registered.recovery_codes,
        }),
    ))
}

/// パスキーを解除する。多要素認証の変更なので、他のセッションをすべて失効させる（Q107）。
pub async fn remove_passkey(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    require_cookie_session(&current)?;
    require_own_passkey(&current)?;
    require_mfa_change(&current)?;
    let id = uuid::Uuid::parse_str(&id).map_err(|_| ApiError::not_found())?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    if !passkeys::remove(&mut tx, current.user_id, id).await? {
        return Err(ApiError::not_found());
    }
    let still = mfa::forget_recovery_codes_if_no_method(&mut tx, current.user_id).await?;
    session::revoke_others(&mut *tx, current.user_id, current.id).await?;
    let event = if still {
        Event::PasskeyRemoved
    } else {
        Event::MfaDisabled
    };
    notify(&state, &mut *tx, &current, event).await?;
    audit::record(
        &mut *tx,
        None,
        Some(current.user_id),
        action::PASSKEY_REMOVED,
        &[current.user_id],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}
