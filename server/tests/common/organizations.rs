//! 組織のテストで共通に使う部品（組織の作成、所属、ワークスペースの作成）。

use uuid::Uuid;

use super::server::*;

pub async fn user(server: &Server, email: &str, server_admin: bool, mfa: bool) -> (Uuid, Login) {
    create_user(&server.pool, email, server_admin).await;
    let s = login(server, email, PASSWORD).await;
    if mfa {
        enroll(server, &s).await;
    }
    let id: Uuid = sqlx::query_scalar("SELECT id FROM yomi.users WHERE email = $1")
        .bind(email)
        .fetch_one(&server.pool)
        .await
        .unwrap();
    (id, s)
}

pub async fn create_org(server: &Server, root: &Login, slug: &str, caps: &str) -> Uuid {
    let res = send(
        server,
        "POST",
        "/api/admin/organizations",
        root,
        Some(&format!(
            "{{\"slug\":\"{slug}\",\"name\":\"Org {slug}\",\"caps\":{caps}}}"
        )),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.body);
    let id: Uuid = res.json_str("id").unwrap().parse().unwrap();
    seed_template(&server.state.migration, id).await;
    id
}

/// 招待のリンクのトークン。組織の接続先があれば、後ろに `&org=<短い名前>` が付く。
pub fn invitation_token(url: &str) -> String {
    let (_, fragment) = url.split_once("#token=").unwrap();
    fragment.split('&').next().unwrap().to_owned()
}

/// 組織に招待し、新しい利用者として承諾させ、TOTPを設定してログインした状態にする。
pub async fn join_org(server: &Server, root: &Login, org: Uuid, email: &str) -> (Uuid, Login) {
    let res = send(
        server,
        "POST",
        &format!("/api/admin/organizations/{org}/invitations"),
        root,
        Some(&format!("{{\"email\":\"{email}\"}}")),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.body);
    let url = res.json_str("inviteUrl").unwrap();
    let token = invitation_token(&url);
    let res = request(
        server,
        "POST",
        "/api/admin/invitations/accept",
        &[("X-Forwarded-For", "198.18.30.1")],
        Some(&format!(
            "{{\"token\":\"{token}\",\"newPassword\":\"{PASSWORD}\"}}"
        )),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.body);
    assert_eq!(res.json_str("organizationId"), Some(org.to_string()));
    let id: Uuid = res.json_str("userId").unwrap().parse().unwrap();
    let s = login(server, email, PASSWORD).await;
    enroll(server, &s).await;
    (id, s)
}

pub async fn create_ws_in(server: &Server, s: &Login, org: Uuid, name: &str) -> Resp {
    send(
        server,
        "POST",
        "/api/admin/workspaces",
        s,
        Some(&format!(
            "{{\"name\":\"{name}\",\"organizationId\":\"{org}\"}}"
        )),
    )
    .await
}
