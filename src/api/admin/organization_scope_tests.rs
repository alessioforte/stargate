//! The admin routes that read or change the invitations and members of one
//! organization, through the mounted router.
use super::*;
use authorization::Permission;
use axum::body::Body;
use http::StatusCode;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn answer(request: Request) -> (StatusCode, Value) {
    let response = router().oneshot(request).await.unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// No database is open here: a filter that reached it would panic.
#[tokio::test]
async fn invalid_filters_are_refused_before_the_database() {
    for (permission, uri, field) in [
        (
            Permission::UsersRead,
            "/admin/users/invitations?organizationId=",
            "organizationId",
        ),
        (
            Permission::UsersRead,
            "/admin/users/invitations?organizationId=a%00b",
            "organizationId",
        ),
        (
            Permission::UsersRead,
            "/admin/users/invitations?organizationId=a&q=%00",
            "q",
        ),
        (
            Permission::MembershipsRead,
            "/admin/users/organizations/a?q=ada%00",
            "q",
        ),
    ] {
        let mut request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        request
            .extensions_mut()
            .insert(AdminAuthorization::admin_key(
                AdminPrincipal::AdminKey {
                    key_id: "01JZ000000000000000000000K".to_string(),
                },
                [permission].into(),
            ));
        let (status, body) = answer(request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert_eq!(body["code"], "request.invalid", "{uri}");
        assert_eq!(body["params"], json!({ "field": field }), "{uri}");
    }
}

#[cfg(all(feature = "sqlite", feature = "memory"))]
mod scoped {
    use super::*;
    use crate::data::db::{self as data, with_test_database};
    use crate::iam::user::invitation;
    use db::ent::{
        CredentialType, NewOrganizationMembership, NewUserInvitation, Organization,
        OutboxEventFilter, Profile, TrustedAdminActor, TrustedAuditContext, TrustedAuditRequest,
        UserInvitation,
    };
    use http::Method;

    const LIST: &str = "/admin/users/invitations";

    fn context() -> TrustedAuditContext {
        TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
        )
    }

    /// Send a request with a new admin key that holds only `permission`.
    async fn send(permission: Permission, method: Method, uri: &str) -> (StatusCode, Value) {
        let secret = pw::generate_admin_key();
        data::create_admin_key(
            &pw::hash_api_key(&secret),
            None,
            vec![permission.as_str().to_string()],
            None,
            context(),
        )
        .await
        .unwrap();
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("x-api-key", secret)
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(std::sync::Arc::new(crate::gate::test_support::gate(
                gate::cfg::Config::default(),
            )));
        answer(request).await
    }

    async fn organization(name: &str) -> Organization {
        data::create_organization(name, None, None, context())
            .await
            .unwrap()
    }

    async fn invite(
        email: &str,
        organization: Option<&Organization>,
        expires_at: db::Timestamp,
    ) -> UserInvitation {
        data::create_user_invitation(
            NewUserInvitation {
                email: email.to_string(),
                token_hash: format!("hash-{email}"),
                locale: "en".to_string(),
                given_name: None,
                family_name: None,
                nickname: None,
                picture: None,
                phone_number: None,
                attrs: json!({}),
                organization_id: organization.map(|organization| organization.id.clone()),
                role: organization.map(|_| "member".to_string()),
                client_id: None,
                target_link_uri: None,
                expires_at,
            },
            context(),
        )
        .await
        .unwrap()
    }

    fn pending() -> db::Timestamp {
        invitation::expires_at(db::Timestamp::now())
    }

    fn scoped_uri(organization_id: &str, invitation_id: &str) -> String {
        format!("/admin/users/organizations/{organization_id}/invitations/{invitation_id}")
    }

    fn column<'a>(body: &'a Value, name: &str) -> Vec<&'a str> {
        let rows = body["data"].as_array().expect("data");
        rows.iter().map(|row| row[name].as_str().unwrap()).collect()
    }

    /// Rows created within one clock tick have no predictable order.
    fn sorted<'a>(values: &[&'a str]) -> Vec<&'a str> {
        let mut values = values.to_vec();
        values.sort_unstable();
        values
    }

    async fn invitation_events() -> Vec<String> {
        data::query_outbox_events(&OutboxEventFilter::default(), 100, 0)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|row| serde_json::from_str::<Value>(&row.payload).ok())
            .filter_map(|event| event["action"].as_str().map(str::to_string))
            .filter(|action| action.starts_with("user_invitation."))
            .collect()
    }

    #[tokio::test]
    async fn the_invitation_list_narrows_to_one_organization() {
        with_test_database(async {
            let own = organization("own").await;
            let other = organization("other").await;
            let expired = db::Timestamp::now() - jiff::SignedDuration::from_secs(60);
            for (email, organization, expires_at) in [
                ("ada@own.test", Some(&own), pending()),
                ("grace@own.test", Some(&own), pending()),
                ("ada.old@own.test", Some(&own), expired),
                ("ada@other.test", Some(&other), pending()),
                ("ada@none.test", None, pending()),
            ] {
                invite(email, organization, expires_at).await;
            }

            let get = |query: String| async move {
                let uri = format!("{LIST}?{query}");
                let (status, body) = send(Permission::UsersRead, Method::GET, &uri).await;
                assert_eq!(status, StatusCode::OK, "{uri}: {body}");
                body
            };
            let scope = format!("organizationId={}", own.id);
            for (filters, expected) in [
                (
                    "",
                    vec!["ada.old@own.test", "grace@own.test", "ada@own.test"],
                ),
                ("&q=ada", vec!["ada.old@own.test", "ada@own.test"]),
                ("&q=ada&status=pending", vec!["ada@own.test"]),
                ("&status=expired", vec!["ada.old@own.test"]),
            ] {
                let body = get(format!("{scope}{filters}")).await;
                let listed = column(&body, "email");
                assert_eq!(sorted(&listed), sorted(&expected), "{filters}");

                let mut walked: Vec<String> = Vec::new();
                let mut query = format!("{scope}{filters}&limit=1");
                loop {
                    let body = get(query).await;
                    walked.extend(column(&body, "email").into_iter().map(str::to_string));
                    let Some(cursor) = body["nextCursor"].as_str() else {
                        break;
                    };
                    query = format!("{scope}{filters}&limit=1&cursor={cursor}");
                }
                assert_eq!(walked, listed, "{filters}");
            }

            let body = get("organizationId=unknown".to_string()).await;
            assert_eq!(body, json!({ "data": [], "limit": 20, "nextCursor": null }));
            assert_eq!(
                get(String::new()).await["data"].as_array().unwrap().len(),
                5
            );
        })
        .await;
    }

    const CHILD: &str = "STARGATE_TEST_ORGANIZATION_INVITATIONS";

    /// The child drives the routes; the parent receives its emails and checks
    /// that only the accepted resend sent one.
    #[tokio::test]
    async fn changes_reach_only_the_invitations_of_their_organization() {
        if std::env::var_os(CHILD).is_some() {
            with_test_database(change_invitations()).await;
            return;
        }

        let smtp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = smtp.local_addr().unwrap().port();
        let (sender, mut inbox) = tokio::sync::mpsc::channel(16);
        tokio::spawn(crate::api::test_inbox::receive(smtp, sender));
        let output = tokio::task::spawn_blocking(move || {
            crate::conf::child_test::run(
                "api::admin::organization_scope_tests::scoped::changes_reach_only_the_invitations_of_their_organization",
                |command| {
                    command
                        .env(CHILD, "1")
                        .env("SMTP_HOST", "127.0.0.1")
                        .env("SMTP_PORT", port.to_string())
                        .env("SMTP_TLS", "none");
                },
            )
        })
        .await
        .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        let message = inbox.try_recv().expect("the accepted resend sent an email");
        assert!(message.contains("To: own@example.test"), "{message}");
        assert!(inbox.try_recv().is_err(), "a refused resend sent an email");
    }

    async fn change_invitations() {
        std::fs::create_dir_all(".stargate/transactional").unwrap();
        std::fs::write(".stargate/transactional/signup-request.en.html", "{{link}}").unwrap();
        std::fs::write(
            ".stargate/transactional/subjects.json",
            r#"{"en":{"signup-request":"Invitation"}}"#,
        )
        .unwrap();

        let own = organization("own").await;
        let other = organization("other").await;
        let invited = invite("own@example.test", Some(&own), pending()).await;
        let unaffiliated = invite("none@example.test", None, pending()).await;
        let recorded = invitation_events().await;

        // An unknown invitation sets the answer every refusal must repeat.
        for (organization_id, invitation_id) in [
            (own.id.as_str(), "01JZ000000000000000000000X"),
            (other.id.as_str(), invited.id.as_str()),
            ("unknown", invited.id.as_str()),
            (own.id.as_str(), unaffiliated.id.as_str()),
        ] {
            let uri = scoped_uri(organization_id, invitation_id);
            for (method, uri) in [
                (Method::DELETE, uri.clone()),
                (Method::POST, format!("{uri}/resend")),
            ] {
                let (status, body) = send(Permission::UsersInvite, method.clone(), &uri).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {body}");
                let missing = ErrorResponse::new(ErrorCode::SignupInvitationNotFound)
                    .with_param("id", invitation_id);
                assert_eq!(
                    body,
                    serde_json::to_value(&missing).unwrap(),
                    "{method} {uri}"
                );
            }
        }
        for invitation in [&invited, &unaffiliated] {
            let stored = data::get_user_invitation(&invitation.id)
                .await
                .unwrap()
                .expect("a refused change keeps the invitation");
            assert_eq!(stored.token_hash, invitation.token_hash);
            assert_eq!(stored.expires_at, invitation.expires_at);
        }
        assert_eq!(invitation_events().await, recorded);

        let uri = scoped_uri(&own.id, &invited.id);
        for permission in [Permission::UsersRead, Permission::MembershipsRead] {
            let (status, _) = send(permission, Method::DELETE, &uri).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            let (status, _) = send(permission, Method::POST, &format!("{uri}/resend")).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }

        let (status, body) = send(
            Permission::UsersInvite,
            Method::POST,
            &format!("{uri}/resend"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["id"], invited.id);
        assert_eq!(body["organizationId"], own.id);
        assert_eq!(body["status"], "pending");
        let renewed = data::get_user_invitation(&invited.id)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(renewed.token_hash, invited.token_hash);

        let (status, body) = send(Permission::UsersInvite, Method::DELETE, &uri).await;
        assert_eq!((status, body), (StatusCode::NO_CONTENT, Value::Null));
        assert!(
            data::get_user_invitation(&invited.id)
                .await
                .unwrap()
                .is_none()
        );
        let mut events = invitation_events().await;
        events.sort();
        assert_eq!(
            events,
            [
                "user_invitation.created",
                "user_invitation.created",
                "user_invitation.resent",
                "user_invitation.revoked",
            ]
        );
    }

    #[tokio::test]
    async fn the_unscoped_revocation_still_reaches_every_organization() {
        with_test_database(async {
            let own = organization("own").await;
            let invited = invite("own@example.test", Some(&own), pending()).await;
            let uri = format!("{LIST}/{}", invited.id);
            let (status, _) = send(Permission::UsersInvite, Method::DELETE, &uri).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        })
        .await;
    }

    #[tokio::test]
    async fn members_are_searched_within_their_organization() {
        with_test_database(async {
            let own = organization("own").await;
            let other = organization("other").await;
            for (nickname, given_name, organization, role) in [
                ("ada", "Ada 100%", &own, "owner"),
                ("grace_h", "Grace", &own, "member"),
                ("adele", "Adele", &own, "admin"),
                ("adam", "Adam", &other, "member"),
            ] {
                data::create_user(
                    Profile::new(format!("{nickname}@example.test"), nickname.to_string())
                        .given_name(Some(given_name.to_string())),
                    CredentialType::Password,
                    "hash",
                    Some(NewOrganizationMembership {
                        organization_id: organization.id.clone(),
                        role: role.to_string(),
                    }),
                    context(),
                )
                .await
                .unwrap();
            }

            let members = format!("/admin/users/organizations/{}", own.id);
            for (query, expected) in [
                ("", vec!["adele", "grace_h", "ada"]),
                ("q=", vec!["adele", "grace_h", "ada"]),
                ("q=%20%20", vec!["adele", "grace_h", "ada"]),
                ("q=ad", vec!["adele", "ada"]),
                ("q=ADA", vec!["ada"]),
                ("q=%25", vec!["ada"]),
                ("q=_", vec!["grace_h"]),
                ("q=ada%20100", vec!["ada"]),
                ("q=adam", vec![]),
                // Parameters the route does not know stay ignored.
                ("q=ad&status=pending&cursor=x", vec!["adele", "ada"]),
            ] {
                let uri = format!("{members}?{query}");
                let (status, body) = send(Permission::MembershipsRead, Method::GET, &uri).await;
                assert_eq!(status, StatusCode::OK, "{uri}: {body}");
                assert_eq!(
                    sorted(&column(&body, "nickname")),
                    sorted(&expected),
                    "{uri}"
                );
                assert_eq!(body["total"], expected.len(), "{uri}");
            }

            let uri = format!("{members}?q=ada&limit=1");
            let (_, body) = send(Permission::MembershipsRead, Method::GET, &uri).await;
            assert_eq!(column(&body, "role"), ["owner"]);
            assert!(body["data"][0]["memberSince"].is_string());

            // The total counts every match, also past the last page.
            let uri = format!("{members}?q=ad&limit=1&offset=2");
            let (_, body) = send(Permission::MembershipsRead, Method::GET, &uri).await;
            assert_eq!(
                body,
                json!({ "data": [], "total": 2, "limit": 1, "offset": 2 })
            );

            let (status, _) = send(Permission::UsersRead, Method::GET, &members).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        })
        .await;
    }
}
