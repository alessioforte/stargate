use super::*;

/// Safe invitation facts for audit snapshots: the token hash never enters an
/// event, and the profile names are left to the user event.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UserInvitationAuditSnapshot<'a> {
    email: &'a str,
    locale: &'a str,
    organization_id: Option<&'a str>,
    role: Option<&'a str>,
    client_id: Option<&'a str>,
    invited_by_type: &'a str,
    invited_by: &'a str,
    created_at: Timestamp,
    sent_at: Timestamp,
    expires_at: Timestamp,
}

impl<'a> From<&'a UserInvitation> for UserInvitationAuditSnapshot<'a> {
    fn from(invitation: &'a UserInvitation) -> Self {
        Self {
            email: &invitation.email,
            locale: &invitation.locale,
            organization_id: invitation.organization_id.as_deref(),
            role: invitation.role.as_deref(),
            client_id: invitation.client_id.as_deref(),
            invited_by_type: &invitation.invited_by_type,
            invited_by: &invitation.invited_by,
            created_at: invitation.created_at,
            sent_at: invitation.sent_at,
            expires_at: invitation.expires_at,
        }
    }
}

impl Service {
    pub(super) async fn revoke_invitation_for_user_creation(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        email: &str,
        context: &TrustedAuditContext,
        source: &str,
    ) -> Result<()> {
        if let Some(invitation) = self.invitation.delete_for_email(tx, email).await? {
            let event = build_outbox_event(
                context,
                Timestamp::now(),
                AuditResource::new("user_invitation", &invitation.id),
                "user_invitation.revoked",
                AuditOperation::Delete,
                Some(snapshot(UserInvitationAuditSnapshot::from(&invitation))?),
                None,
                serde_json::json!({ "source": source, "reason": "user_created" }),
            )?;
            self.outbox.insert(tx, &event).await?;
        }
        Ok(())
    }

    /// Lock an invitation for a change. With `organization_id`, an invitation
    /// of another organization, or of none, reads as missing.
    async fn lock_invitation(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        id: &str,
        organization_id: Option<&str>,
    ) -> Result<Option<UserInvitation>> {
        let invitation = self.invitation.get_by_id_for_update(tx, id).await?;
        Ok(invitation.filter(|invitation| {
            organization_id.is_none() || invitation.organization_id.as_deref() == organization_id
        }))
    }

    /// Insert an invitation and its `user_invitation.created` event in one
    /// transaction. An expired invitation for the same address is replaced.
    pub async fn create_user_invitation(
        &self,
        invitation: NewUserInvitation,
        context: TrustedAuditContext,
    ) -> Result<UserInvitation> {
        ensure_admin_control_plane(&context)?;
        let invited_by = context
            .actor()
            .id()
            .context("invitation author requires an authenticated admin id")?;
        let now = Timestamp::now();
        let invitation = UserInvitation {
            id: ulid::Ulid::generate().to_string(),
            email: canonical_email(&invitation.email),
            token_hash: invitation.token_hash,
            locale: invitation.locale,
            given_name: invitation.given_name,
            family_name: invitation.family_name,
            nickname: invitation.nickname,
            picture: invitation.picture,
            phone_number: invitation.phone_number,
            attrs: invitation.attrs,
            organization_id: invitation.organization_id,
            role: invitation.role,
            client_id: invitation.client_id,
            target_link_uri: invitation.target_link_uri,
            invited_by_type: context.actor().actor_type().to_string(),
            invited_by: invited_by.to_string(),
            created_at: now,
            sent_at: now,
            expires_at: invitation.expires_at,
        };

        let mut tx = self.pool.begin().await?;
        self.invitation
            .delete_expired_for_email(&mut tx, &invitation.email, now)
            .await?;
        let record = self.invitation.create(&mut tx, invitation).await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("user_invitation", &record.id),
            "user_invitation.created",
            AuditOperation::Create,
            None,
            Some(snapshot(UserInvitationAuditSnapshot::from(&record))?),
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;

        Ok(record)
    }

    /// Replace the link token and renew both deadlines. The previous link
    /// stops working because only the new hash is stored. `organization_id`
    /// limits the change to that organization's invitations.
    pub async fn resend_user_invitation(
        &self,
        id: &str,
        organization_id: Option<&str>,
        token_hash: &str,
        expires_at: Timestamp,
        context: TrustedAuditContext,
    ) -> Result<Option<UserInvitation>> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let Some(before) = self.lock_invitation(&mut tx, id, organization_id).await? else {
            return Ok(None);
        };
        let sent_at = Timestamp::now();
        let record = self
            .invitation
            .resend(&mut tx, id, token_hash, sent_at, expires_at)
            .await?
            .context("invitation disappeared while resending it")?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("user_invitation", &record.id),
            "user_invitation.resent",
            AuditOperation::Update,
            Some(snapshot(UserInvitationAuditSnapshot::from(&before))?),
            Some(snapshot(UserInvitationAuditSnapshot::from(&record))?),
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;

        Ok(Some(record))
    }

    /// Delete an invitation and record its removal. `organization_id` limits
    /// the change to that organization's invitations.
    pub async fn revoke_user_invitation(
        &self,
        id: &str,
        organization_id: Option<&str>,
        context: TrustedAuditContext,
    ) -> Result<bool> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let Some(before) = self.lock_invitation(&mut tx, id, organization_id).await? else {
            return Ok(false);
        };
        self.invitation.delete(&mut tx, id).await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("user_invitation", &before.id),
            "user_invitation.revoked",
            AuditOperation::Delete,
            Some(snapshot(UserInvitationAuditSnapshot::from(&before))?),
            None,
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;

        Ok(true)
    }

    /// Remove a freshly stored invitation whose email could not be delivered,
    /// closing its `created` event with `revoked` and the delivery reason.
    pub async fn discard_user_invitation(
        &self,
        id: &str,
        context: TrustedAuditContext,
    ) -> Result<()> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let Some(before) = self.invitation.get_by_id_for_update(&mut tx, id).await? else {
            return Ok(());
        };
        self.invitation.delete(&mut tx, id).await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("user_invitation", &before.id),
            "user_invitation.revoked",
            AuditOperation::Delete,
            Some(snapshot(UserInvitationAuditSnapshot::from(&before))?),
            None,
            serde_json::json!({ "source": "admin_api", "reason": "delivery_failed" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;

        Ok(())
    }

    /// Create the invited user, its credential and membership, and remove the
    /// invitation in one transaction. The row lock and the conditional delete
    /// keep two completions from both creating the account.
    pub async fn complete_user_invitation(
        &self,
        invitation_id: &str,
        token_hash: &str,
        profile: Profile,
        value: &str,
        context: TrustedAuditContext,
    ) -> Result<User> {
        let source = user_event_source(&context)?;
        let now = Timestamp::now();
        let mut tx = self.pool.begin().await?;
        let Some(invitation) = self
            .invitation
            .get_by_id_for_update(&mut tx, invitation_id)
            .await?
        else {
            return Err(InvitationCompletionError::NotFound.into());
        };
        // The completion token must name the link that is still current.
        if invitation.token_hash != token_hash {
            return Err(InvitationCompletionError::NotFound.into());
        }
        if invitation.expires_at <= now {
            return Err(InvitationCompletionError::Expired.into());
        }
        ensure!(
            canonical_email(&profile.email) == invitation.email,
            "invitation address does not match the completion profile"
        );

        let membership = match (&invitation.organization_id, &invitation.role) {
            (Some(organization_id), Some(role)) => Some(NewOrganizationMembership {
                organization_id: organization_id.clone(),
                role: role.clone(),
            }),
            _ => None,
        };
        if let Some(membership) = &membership
            && self
                .organization
                .get_by_id_for_update(&mut tx, &membership.organization_id)
                .await?
                .is_none()
        {
            return Err(InvitationCompletionError::OrganizationNotFound {
                id: membership.organization_id.clone(),
            }
            .into());
        }

        if self
            .invitation
            .delete_pending(&mut tx, invitation_id, now)
            .await?
            != 1
        {
            return Err(InvitationCompletionError::NotFound.into());
        }

        let user = User::new(profile.email, profile.nickname)
            .given_name(profile.given_name)
            .family_name(profile.family_name)
            .picture(profile.picture)
            .phone_number(profile.phone_number)
            .attrs(profile.attrs);
        let user_id = user.id.clone();
        let record = self.user.create(&mut tx, user).await?;
        self.credential
            .create(&mut tx, &user_id, CredentialType::Password, value)
            .await?;
        if let Some(membership) = &membership {
            self.organization
                .add_user(
                    &mut tx,
                    &user_id,
                    &membership.organization_id,
                    &membership.role,
                )
                .await?;
        }

        let operation_id = membership.as_ref().map(|_| AuditId::new());
        let metadata = match &membership {
            Some(membership) => serde_json::json!({
                "source": source,
                "organization_id": membership.organization_id,
            }),
            None => serde_json::json!({ "source": source }),
        };
        let user_event = build_outbox_event_for_operation(
            &context,
            Timestamp::now(),
            AuditResource::new("user", &record.id),
            "user.created",
            AuditOperation::Create,
            None,
            Some(snapshot(UserAuditSnapshot::from(&record))?),
            metadata,
            operation_id.as_ref(),
        )?;
        self.outbox.insert(&mut tx, &user_event).await?;

        if let Some(membership) = &membership {
            let membership_event = build_outbox_event_for_operation(
                &context,
                Timestamp::now(),
                AuditResource::new(
                    "organization_membership",
                    format!("{}:{user_id}", membership.organization_id),
                ),
                "organization.member_added",
                AuditOperation::Create,
                None,
                Some(snapshot(OrganizationMembershipAuditSnapshot {
                    organization_id: &membership.organization_id,
                    user_id: &record.id,
                    role: &membership.role,
                })?),
                serde_json::json!({ "source": source }),
                operation_id.as_ref(),
            )?;
            self.outbox.insert(&mut tx, &membership_event).await?;
        }

        let completed = build_outbox_event_for_operation(
            &context,
            Timestamp::now(),
            AuditResource::new("user_invitation", &invitation.id),
            "user_invitation.completed",
            AuditOperation::Delete,
            Some(snapshot(UserInvitationAuditSnapshot::from(&invitation))?),
            None,
            serde_json::json!({ "source": source, "user_id": record.id }),
            operation_id.as_ref(),
        )?;
        self.outbox.insert(&mut tx, &completed).await?;

        tx.commit().await?;
        Ok(record)
    }

    pub async fn page_user_invitations(
        &self,
        page: &crate::ent::SearchPage<'_>,
        filter: &crate::ent::InvitationFilter<'_>,
    ) -> Result<Vec<UserInvitation>> {
        self.invitation.page(&self.pool, page, filter).await
    }

    pub async fn get_user_invitation(&self, id: &str) -> Result<Option<UserInvitation>> {
        self.invitation.get_by_id(&self.pool, id).await
    }

    pub async fn get_user_invitation_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<UserInvitation>> {
        self.invitation
            .get_by_token_hash(&self.pool, token_hash)
            .await
    }
}
