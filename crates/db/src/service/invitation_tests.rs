use super::*;
use crate::ent::{
    InvitationCompletionError, InvitationFilter, InvitationStatus, ListCursor, NewUserInvitation,
    OutboxEventFilter, SearchPage, TrustedAdminActor, TrustedAuditRequest,
};
use serde_json::Value;

async fn database() -> Service {
    #[cfg(feature = "sqlite")]
    let service = init("sqlite::memory:").await.unwrap();
    #[cfg(feature = "postgres")]
    let service = init(&std::env::var("TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    service.migrate().await.unwrap();
    service
}

fn admin_context(request_id: &str) -> TrustedAuditContext {
    TrustedAuditContext::admin_control_plane(
        TrustedAdminActor::admin("01JZ000000000000000000000A"),
        TrustedAuditRequest::from_http(request_id, None, None, None),
    )
}

fn anonymous_context(request_id: &str) -> TrustedAuditContext {
    TrustedAuditContext::application(
        crate::ent::TrustedAuditActor::anonymous(),
        TrustedAuditRequest::from_http(request_id, None, None, None),
    )
}

fn future(minutes: i64) -> Timestamp {
    Timestamp::now() + jiff::SignedDuration::from_secs(minutes * 60)
}

fn past(minutes: i64) -> Timestamp {
    Timestamp::now() - jiff::SignedDuration::from_secs(minutes * 60)
}

async fn invitation(
    service: &Service,
    email: &str,
    token_hash: &str,
    expires_at: Timestamp,
    request_id: &str,
) -> UserInvitation {
    service
        .create_user_invitation(
            NewUserInvitation {
                email: email.to_string(),
                token_hash: token_hash.to_string(),
                locale: "en".to_string(),
                given_name: None,
                family_name: None,
                nickname: None,
                picture: None,
                phone_number: None,
                attrs: serde_json::json!({}),
                organization_id: None,
                role: None,
                client_id: None,
                target_link_uri: None,
                expires_at,
            },
            admin_context(request_id),
        )
        .await
        .expect("create invitation")
}

async fn events(service: &Service, request_id: &str) -> Vec<Value> {
    service
        .query_outbox_events(&OutboxEventFilter::default(), 1000, 0)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|row| {
            let event: Value = serde_json::from_str(&row.payload).ok()?;
            (event["request"]["request_id"] == request_id).then_some(event)
        })
        .collect()
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a disposable PostgreSQL database"
)]
async fn an_expired_invitation_is_replaced_but_a_pending_one_conflicts() {
    let service = database().await;
    let suffix = ulid::Ulid::generate().to_string().to_lowercase();
    let email = format!("replace-{suffix}@example.com");
    let request_id = suffix.clone();
    let created = invitation(&service, &email, "hash-one", future(60), &request_id).await;
    assert_eq!(created.status(Timestamp::now()), InvitationStatus::Pending);
    assert_eq!(created.invited_by_type, "admin");
    assert_eq!(created.invited_by, "01JZ000000000000000000000A");
    assert_eq!(created.email, email);

    let conflict = service
        .create_user_invitation(
            NewUserInvitation {
                email: email.clone(),
                token_hash: "hash-two".to_string(),
                locale: "it".to_string(),
                given_name: None,
                family_name: None,
                nickname: None,
                picture: None,
                phone_number: None,
                attrs: serde_json::json!({}),
                organization_id: None,
                role: None,
                client_id: None,
                target_link_uri: None,
                expires_at: future(120),
            },
            admin_context(&request_id),
        )
        .await;
    assert!(conflict.is_err(), "a pending invitation is not replaced");

    sqlx::query("UPDATE user_invitations SET expires_at = $1 WHERE id = $2")
        .bind(past(1))
        .bind(&created.id)
        .execute(&service.pool)
        .await
        .unwrap();
    let replacement = invitation(&service, &email, "hash-three", future(120), &request_id).await;
    assert_ne!(replacement.id, created.id);
    assert_eq!(
        replacement.status(Timestamp::now()),
        InvitationStatus::Pending
    );
    assert!(
        service
            .get_user_invitation(&created.id)
            .await
            .unwrap()
            .is_none(),
        "the expired row is replaced"
    );
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a disposable PostgreSQL database"
)]
async fn resending_rotates_the_token_and_extends_both_deadlines() {
    let service = database().await;
    let suffix = ulid::Ulid::generate().to_string().to_lowercase();
    let email = format!("resend-{suffix}@example.com");
    let request_id = suffix.clone();
    let created = invitation(&service, &email, "old-hash", future(60), &request_id).await;
    // Creation and resend can share a millisecond, so age the first delivery.
    sqlx::query("UPDATE user_invitations SET sent_at = $2 WHERE id = $1")
        .bind(&created.id)
        .bind(past(1))
        .execute(&service.pool)
        .await
        .unwrap();
    let created = service
        .get_user_invitation(&created.id)
        .await
        .unwrap()
        .expect("aged invitation");

    let renewed = service
        .resend_user_invitation(
            &created.id,
            None,
            "new-hash",
            future(7 * 24 * 60),
            admin_context(&request_id),
        )
        .await
        .unwrap()
        .expect("invitation resent");
    assert_eq!(renewed.token_hash, "new-hash");
    assert!(renewed.sent_at > created.sent_at);
    assert!(renewed.expires_at > created.expires_at);
    assert!(
        service
            .get_user_invitation_by_token_hash("old-hash")
            .await
            .unwrap()
            .is_none(),
        "the previous link stops working"
    );
    assert_eq!(
        service
            .get_user_invitation_by_token_hash("new-hash")
            .await
            .unwrap()
            .expect("new link")
            .id,
        created.id
    );

    let actions = events(&service, &request_id).await;
    assert!(
        actions
            .iter()
            .any(|event| event["action"] == "user_invitation.created")
    );
    assert!(
        actions
            .iter()
            .any(|event| event["action"] == "user_invitation.resent")
    );
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a disposable PostgreSQL database"
)]
async fn revoking_removes_the_row_and_records_its_event() {
    let service = database().await;
    let suffix = ulid::Ulid::generate().to_string().to_lowercase();
    let email = format!("revoke-{suffix}@example.com");
    let request_id = suffix.clone();
    let created = invitation(&service, &email, "revoke-hash", future(60), &request_id).await;

    assert!(
        service
            .revoke_user_invitation(&created.id, None, admin_context(&request_id))
            .await
            .unwrap()
    );
    assert!(
        service
            .get_user_invitation(&created.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !service
            .revoke_user_invitation(&created.id, None, admin_context(&request_id))
            .await
            .unwrap(),
        "an unknown invitation cannot be revoked twice"
    );

    let actions = events(&service, &request_id).await;
    assert!(actions.iter().any(|event| {
        event["action"] == "user_invitation.revoked"
            && event["resource"]["id"].as_str() == Some(created.id.as_str())
    }));
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a disposable PostgreSQL database"
)]
async fn social_account_creation_revokes_the_invitation_with_its_own_audit_context() {
    let service = database().await;
    for provider in ["google", "github"] {
        let account_id = ulid::Ulid::generate().to_string().to_lowercase();
        let actor_id = format!("{provider}:{account_id}");
        let email = format!("{provider}-{account_id}@example.com");
        let request_id = ulid::Ulid::generate().to_string();
        let invited = invitation(&service, &email, &account_id, future(60), &request_id).await;
        let context = TrustedAuditContext::application(
            crate::ent::TrustedAuditActor::external_identity(&actor_id),
            TrustedAuditRequest::from_http(&request_id, None, None, None),
        );

        service
            .create_user(
                Profile::new(email.clone(), email),
                CredentialType::Oauth,
                &actor_id,
                None,
                context,
            )
            .await
            .expect("create social user");

        assert!(
            service
                .get_user_invitation(&invited.id)
                .await
                .unwrap()
                .is_none()
        );
        let rows = events(&service, &request_id).await;
        let revoked = rows
            .iter()
            .find(|event| event["action"] == "user_invitation.revoked")
            .expect("social account creation revokes the invitation");
        assert_eq!(revoked["resource"]["id"], invited.id);
        assert_eq!(revoked["metadata"]["reason"], "user_created");
        assert_eq!(revoked["metadata"]["source"], provider);
        assert_eq!(revoked["scope"]["kind"], "application");
        assert_eq!(revoked["actor"]["type"], "external_identity");
        assert_eq!(revoked["actor"]["id"], actor_id);
    }
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a disposable PostgreSQL database"
)]
async fn failed_account_creation_rolls_back_the_invitation_revocation() {
    let service = database().await;
    let suffix = ulid::Ulid::generate().to_string().to_lowercase();
    let email = format!("rollback-{suffix}@example.com");
    let request_id = ulid::Ulid::generate().to_string();
    let invited = invitation(&service, &email, &suffix, future(60), &request_id).await;

    let result = service
        .create_user(
            Profile::new(email.clone(), "another@example.com".to_string()),
            CredentialType::Password,
            "unused-password-hash",
            None,
            admin_context(&request_id),
        )
        .await;

    assert!(result.is_err());
    assert!(service.get_user_by_email(&email).await.unwrap().is_none());
    assert!(
        service
            .get_user_invitation(&invited.id)
            .await
            .unwrap()
            .is_some()
    );
    let rows = events(&service, &request_id).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["action"], "user_invitation.created");
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a disposable PostgreSQL database"
)]
async fn completing_creates_the_user_and_removes_the_invitation_in_one_transaction() {
    let service = database().await;
    let suffix = ulid::Ulid::generate().to_string().to_lowercase();
    let email = format!("complete-{suffix}@example.com");
    let request_id = suffix.clone();
    let organization = service
        .create_organization("Complete test", None, None, admin_context(&request_id))
        .await
        .unwrap();
    let token_hash = format!("complete-hash-{suffix}");
    let created = service
        .create_user_invitation(
            NewUserInvitation {
                email: email.clone(),
                token_hash: token_hash.clone(),
                locale: "en".to_string(),
                given_name: None,
                family_name: None,
                nickname: None,
                picture: None,
                phone_number: None,
                attrs: serde_json::json!({}),
                organization_id: Some(organization.id.clone()),
                role: Some("admin".to_string()),
                client_id: None,
                target_link_uri: None,
                expires_at: future(60),
            },
            admin_context(&request_id),
        )
        .await
        .unwrap();

    let user = service
        .complete_user_invitation(
            &created.id,
            &token_hash,
            Profile::new(email.clone(), email.clone()),
            "password-hash",
            anonymous_context(&request_id),
        )
        .await
        .unwrap();
    assert_eq!(user.email, email);
    assert!(
        service
            .get_user_invitation(&created.id)
            .await
            .unwrap()
            .is_none()
    );
    let membership = service
        .get_user_organization(&user.id, &organization.id)
        .await
        .unwrap()
        .expect("membership");
    assert_eq!(membership.role, "admin");

    let actions: Vec<String> = events(&service, &request_id)
        .await
        .into_iter()
        .filter_map(|event| event["action"].as_str().map(str::to_string))
        .collect();
    for action in [
        "user.created",
        "organization.member_added",
        "user_invitation.completed",
    ] {
        assert!(actions.iter().any(|value| value == action), "{action}");
    }

    let missing = service
        .complete_user_invitation(
            &created.id,
            &token_hash,
            Profile::new(
                format!("missing-{suffix}@example.com"),
                "missing".to_string(),
            ),
            "password-hash",
            anonymous_context(&request_id),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        missing.downcast_ref::<InvitationCompletionError>(),
        Some(InvitationCompletionError::NotFound)
    ));
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a disposable PostgreSQL database"
)]
async fn a_completion_naming_a_replaced_link_is_refused() {
    let service = database().await;
    let suffix = ulid::Ulid::generate().to_string().to_lowercase();
    let email = format!("replaced-{suffix}@example.com");
    let request_id = suffix.clone();
    let created = invitation(
        &service,
        &email,
        "refused-old-hash",
        future(60),
        &request_id,
    )
    .await;
    service
        .resend_user_invitation(
            &created.id,
            None,
            "refused-new-hash",
            future(120),
            admin_context(&request_id),
        )
        .await
        .unwrap()
        .expect("invitation resent");

    let stale = service
        .complete_user_invitation(
            &created.id,
            "refused-old-hash",
            Profile::new(email.clone(), email.clone()),
            "password-hash",
            anonymous_context(&request_id),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        stale.downcast_ref::<InvitationCompletionError>(),
        Some(InvitationCompletionError::NotFound)
    ));
    assert!(
        service
            .get_user_invitation(&created.id)
            .await
            .unwrap()
            .is_some(),
        "a refused completion keeps the invitation"
    );
    assert!(service.get_user_by_email(&email).await.unwrap().is_none());

    service
        .complete_user_invitation(
            &created.id,
            "refused-new-hash",
            Profile::new(email.clone(), email.clone()),
            "password-hash",
            anonymous_context(&request_id),
        )
        .await
        .expect("the current link completes");
    assert!(service.get_user_by_email(&email).await.unwrap().is_some());
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a disposable PostgreSQL database"
)]
async fn discarding_an_undelivered_invitation_closes_its_created_event() {
    let service = database().await;
    let suffix = ulid::Ulid::generate().to_string().to_lowercase();
    let email = format!("discard-{suffix}@example.com");
    let request_id = suffix.clone();
    let created = invitation(&service, &email, "discard-hash", future(60), &request_id).await;

    service
        .discard_user_invitation(&created.id, admin_context(&request_id))
        .await
        .unwrap();
    service
        .discard_user_invitation(&created.id, admin_context(&request_id))
        .await
        .unwrap();

    assert!(
        service
            .get_user_invitation(&created.id)
            .await
            .unwrap()
            .is_none()
    );
    let events = events(&service, &request_id).await;
    let revoked: Vec<&Value> = events
        .iter()
        .filter(|event| event["action"] == "user_invitation.revoked")
        .collect();
    assert_eq!(revoked.len(), 1, "an absent invitation records nothing");
    assert_eq!(revoked[0]["resource"]["id"], created.id.as_str());
    assert_eq!(revoked[0]["metadata"]["reason"], "delivery_failed");
    assert!(
        events
            .iter()
            .any(|event| event["action"] == "user_invitation.created")
    );
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a disposable PostgreSQL database"
)]
async fn the_page_filters_the_derived_status_and_keysets_by_creation() {
    let service = database().await;
    let suffix = ulid::Ulid::generate().to_string().to_lowercase();
    let prefix = format!("page-{suffix}");
    let request_id = suffix.clone();
    invitation(
        &service,
        &format!("{prefix}-pending@example.com"),
        &format!("pending-hash-{suffix}"),
        future(60),
        &request_id,
    )
    .await;
    invitation(
        &service,
        &format!("{prefix}-expired@example.com"),
        &format!("expired-hash-{suffix}"),
        past(1),
        &request_id,
    )
    .await;
    invitation(
        &service,
        &format!("{prefix}-newest@example.com"),
        &format!("newest-hash-{suffix}"),
        future(60),
        &request_id,
    )
    .await;

    let search = SearchPage {
        query: Some(&prefix),
        before: None,
        limit: 10,
    };
    let pending = service
        .page_user_invitations(
            &search,
            &InvitationFilter {
                status: Some(InvitationStatus::Pending),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(pending.len(), 2);
    assert!(
        pending
            .iter()
            .all(|row| row.status(Timestamp::now()) == InvitationStatus::Pending)
    );
    let expired = service
        .page_user_invitations(
            &search,
            &InvitationFilter {
                status: Some(InvitationStatus::Expired),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].email, format!("{prefix}-expired@example.com"));

    let first = service
        .page_user_invitations(
            &SearchPage {
                query: Some(&prefix),
                before: None,
                limit: 2,
            },
            &InvitationFilter::default(),
        )
        .await
        .unwrap();
    assert_eq!(first.len(), 2);
    let last = first.last().unwrap();
    let second = service
        .page_user_invitations(
            &SearchPage {
                query: Some(&prefix),
                before: Some(&ListCursor {
                    created_at: last.created_at,
                    id: last.id.clone(),
                }),
                limit: 2,
            },
            &InvitationFilter::default(),
        )
        .await
        .unwrap();
    assert_eq!(second.len(), 1);
    let mut emails: Vec<&str> = first
        .iter()
        .chain(second.iter())
        .map(|row| row.email.as_str())
        .collect();
    emails.sort_unstable();
    let mut expected = vec![
        format!("{prefix}-pending@example.com"),
        format!("{prefix}-expired@example.com"),
        format!("{prefix}-newest@example.com"),
    ];
    expected.sort();
    assert_eq!(emails, expected);
}

/// Create an invitation to an organization, or to none.
async fn organization_invitation(
    service: &Service,
    email: &str,
    organization: Option<&Organization>,
    expires_at: Timestamp,
    request_id: &str,
) -> UserInvitation {
    service
        .create_user_invitation(
            NewUserInvitation {
                email: email.to_string(),
                token_hash: format!("hash-{email}"),
                locale: "en".to_string(),
                given_name: None,
                family_name: None,
                nickname: None,
                picture: None,
                phone_number: None,
                attrs: serde_json::json!({}),
                organization_id: organization.map(|organization| organization.id.clone()),
                role: organization.map(|_| "member".to_string()),
                client_id: None,
                target_link_uri: None,
                expires_at,
            },
            admin_context(request_id),
        )
        .await
        .expect("create invitation")
}

async fn organization(service: &Service, name: &str, request_id: &str) -> Organization {
    service
        .create_organization(name, None, None, admin_context(request_id))
        .await
        .expect("create organization")
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a disposable PostgreSQL database"
)]
async fn the_organization_filter_combines_with_search_status_and_cursor() {
    let service = database().await;
    let suffix = ulid::Ulid::generate().to_string().to_lowercase();
    let own = organization(&service, &format!("own-{suffix}"), &suffix).await;
    let other = organization(&service, &format!("other-{suffix}"), &suffix).await;

    // Every combination of organization, search term and status, three times.
    let mut rows = Vec::new();
    for index in 0..3 {
        for (owner, organization) in [("own", Some(&own)), ("other", Some(&other)), ("none", None)]
        {
            for term in ["needle", "plain"] {
                for (status, expires_at) in [("pending", future(60)), ("expired", past(1))] {
                    let email = format!("{term}-{status}-{owner}-{index}-{suffix}@example.com");
                    rows.push(
                        organization_invitation(
                            &service,
                            &email,
                            organization,
                            expires_at,
                            &suffix,
                        )
                        .await,
                    );
                }
            }
        }
    }
    // One creation time for all of them: only the ID keeps the pages apart.
    sqlx::query("UPDATE user_invitations SET created_at = $1 WHERE email LIKE $2")
        .bind(past(30))
        .bind(format!("%{suffix}@example.com"))
        .execute(&service.pool)
        .await
        .unwrap();
    rows.sort_by(|left, right| right.id.cmp(&left.id));

    for query in [None, Some("needle")] {
        for status in [
            None,
            Some(InvitationStatus::Pending),
            Some(InvitationStatus::Expired),
        ] {
            let expected: Vec<&str> = rows
                .iter()
                .filter(|row| row.organization_id.as_deref() == Some(own.id.as_str()))
                .filter(|row| query.is_none_or(|query| row.email.contains(query)))
                .filter(|row| status.is_none_or(|status| row.status(Timestamp::now()) == status))
                .map(|row| row.id.as_str())
                .collect();
            let filter = InvitationFilter {
                organization_id: Some(&own.id),
                status,
            };

            let mut walked = Vec::new();
            let mut before = None;
            loop {
                let page = service
                    .page_user_invitations(
                        &SearchPage {
                            query,
                            before: before.as_ref(),
                            limit: 2,
                        },
                        &filter,
                    )
                    .await
                    .unwrap();
                let Some(last) = page.last() else { break };
                before = Some(ListCursor {
                    created_at: last.created_at,
                    id: last.id.clone(),
                });
                walked.extend(page.into_iter().map(|row| row.id));
                assert!(
                    walked.len() <= expected.len(),
                    "the cursor repeated a row for {query:?} {status:?}"
                );
            }
            assert_eq!(walked, expected, "{query:?} {status:?}");
        }
    }

    let unknown = service
        .page_user_invitations(
            &SearchPage {
                limit: 10,
                ..Default::default()
            },
            &InvitationFilter {
                organization_id: Some(&format!("missing-{suffix}")),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(unknown.is_empty());
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a disposable PostgreSQL database"
)]
async fn a_change_scoped_to_an_organization_reaches_only_its_invitations() {
    let service = database().await;
    let suffix = ulid::Ulid::generate().to_string().to_lowercase();
    let own = organization(&service, &format!("own-{suffix}"), &suffix).await;
    let other = organization(&service, &format!("other-{suffix}"), &suffix).await;
    let missing = format!("missing-{suffix}");
    let invited = organization_invitation(
        &service,
        &format!("own-{suffix}@example.com"),
        Some(&own),
        future(60),
        &suffix,
    )
    .await;
    let unaffiliated = organization_invitation(
        &service,
        &format!("none-{suffix}@example.com"),
        None,
        future(60),
        &suffix,
    )
    .await;
    let recorded = events(&service, &suffix).await.len();

    for (invitation, organization_id) in [
        (&invited, other.id.as_str()),
        (&invited, missing.as_str()),
        (&unaffiliated, own.id.as_str()),
    ] {
        let resent = service
            .resend_user_invitation(
                &invitation.id,
                Some(organization_id),
                &format!("replaced-{suffix}"),
                future(120),
                admin_context(&suffix),
            )
            .await
            .unwrap();
        assert!(resent.is_none());
        let revoked = service
            .revoke_user_invitation(
                &invitation.id,
                Some(organization_id),
                admin_context(&suffix),
            )
            .await
            .unwrap();
        assert!(!revoked);

        let stored = service
            .get_user_invitation(&invitation.id)
            .await
            .unwrap()
            .expect("the invitation stays");
        assert_eq!(stored.token_hash, invitation.token_hash);
        assert_eq!(stored.sent_at, invitation.sent_at);
        assert_eq!(stored.expires_at, invitation.expires_at);
    }
    assert_eq!(events(&service, &suffix).await.len(), recorded);

    let resent = service
        .resend_user_invitation(
            &invited.id,
            Some(&own.id),
            &format!("replaced-{suffix}"),
            future(120),
            admin_context(&suffix),
        )
        .await
        .unwrap()
        .expect("the organization owns this invitation");
    assert_eq!(resent.token_hash, format!("replaced-{suffix}"));
    assert!(
        service
            .revoke_user_invitation(&invited.id, Some(&own.id), admin_context(&suffix))
            .await
            .unwrap()
    );
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_organization_invitations_read_their_index_in_order() {
    let service = database().await;
    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "EXPLAIN QUERY PLAN SELECT {} FROM user_invitations WHERE organization_id = $1 AND (created_at, id) < ($2, $3) ORDER BY created_at DESC, id DESC LIMIT 20",
        UserInvitation::COLUMNS
    )))
    .bind("organization")
    .bind(Timestamp::now())
    .bind("position")
    .fetch_all(&service.pool)
    .await
    .unwrap();
    assert!(
        plan.iter()
            .any(|row| row.3.contains("user_invitations_organization_page")),
        "{plan:?}"
    );
    assert!(
        !plan.iter().any(|row| row.3.contains("TEMP B-TREE")),
        "{plan:?}"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn postgres_organization_invitations_read_their_index_in_order() {
    let service = database().await;
    let mut tx = service.pool.begin().await.unwrap();
    // Tiny fixtures favor scans. This checks index eligibility, without
    // pretending that a forced plan is a latency measurement.
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("SET LOCAL enable_sort = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    let plan: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "EXPLAIN SELECT {} FROM user_invitations WHERE organization_id = $1 AND (created_at, id) < ($2, $3) ORDER BY created_at DESC, id DESC LIMIT 20",
        UserInvitation::COLUMNS
    )))
    .bind("organization")
    .bind(Timestamp::now())
    .bind("position")
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert!(
        plan.iter()
            .any(|row| row.0.contains("user_invitations_organization_page")),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|row| row.0.contains("Sort")), "{plan:?}");
}
