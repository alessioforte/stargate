use super::*;

#[tokio::test]
#[cfg_attr(feature = "postgres", ignore = "requires disposable PostgreSQL")]
async fn organization_protection_follows_active_super_admin_membership() {
    #[cfg(feature = "sqlite")]
    let service = init("sqlite::memory:").await.unwrap();
    #[cfg(feature = "postgres")]
    let service = init(&std::env::var("TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    service.migrate().await.unwrap();

    let context = TrustedAuditContext::admin_control_plane(
        crate::ent::TrustedAdminActor::admin("01JZ000000000000000000000A"),
        crate::ent::TrustedAuditRequest::from_http(
            ulid::Ulid::generate().to_string(),
            None,
            None,
            None,
        ),
    );
    let suffix = ulid::Ulid::generate().to_string().to_lowercase();
    let org = service
        .create_organization(&suffix, None, None, context.clone())
        .await
        .unwrap();
    assert!(!service.organization_has_super_admin(&org.id).await.unwrap());
    assert!(
        !service
            .organization_has_super_admin("absent")
            .await
            .unwrap()
    );

    let user = service
        .create_super_admin_user(
            Profile::new(format!("{suffix}@example.test"), suffix),
            CredentialType::Password,
            "irrelevant",
            TrustedAuditContext::system_control_plane(),
        )
        .await
        .unwrap();
    assert!(!service.organization_has_super_admin(&org.id).await.unwrap());
    service
        .add_user_to_organization(
            &user.id,
            &org.id,
            "member",
            OrganizationMembershipMutation::Create,
            context.clone(),
        )
        .await
        .unwrap();
    assert!(service.organization_has_super_admin(&org.id).await.unwrap());

    sqlx::query("UPDATE super_admins SET active = FALSE WHERE user_id = $1")
        .bind(&user.id)
        .execute(&service.pool)
        .await
        .unwrap();
    assert!(!service.organization_has_super_admin(&org.id).await.unwrap());
    sqlx::query("UPDATE super_admins SET active = TRUE WHERE user_id = $1")
        .bind(&user.id)
        .execute(&service.pool)
        .await
        .unwrap();
    service
        .remove_user_from_organization(&user.id, &org.id, context)
        .await
        .unwrap();
    assert!(!service.organization_has_super_admin(&org.id).await.unwrap());
}
