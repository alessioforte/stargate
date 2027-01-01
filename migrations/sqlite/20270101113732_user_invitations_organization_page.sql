-- Keyset pagination of one organization's invitations, newest first. It also
-- serves the cascade that removes them with their organization.
CREATE INDEX "user_invitations_organization_page"
    ON "user_invitations" ("organization_id", "created_at" DESC, "id" DESC);
