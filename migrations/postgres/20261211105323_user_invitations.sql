-- Admin invitations live in SQL so they survive a state-store outage, can be
-- listed and renewed, and keep their audit history after the row is gone.
-- The emailed link carries an opaque token; only its SHA-256 is stored.
CREATE TABLE "user_invitations" (
    "id" TEXT PRIMARY KEY,
    "email" VARCHAR(254) NOT NULL UNIQUE,
    "token_hash" TEXT NOT NULL UNIQUE,
    "locale" TEXT NOT NULL,
    "given_name" VARCHAR(50),
    "family_name" VARCHAR(50),
    "nickname" VARCHAR(254),
    "picture" TEXT,
    "phone_number" VARCHAR(20),
    "attrs" JSONB NOT NULL DEFAULT '{}'::jsonb,
    "organization_id" TEXT REFERENCES "organizations" ("id") ON DELETE CASCADE,
    "role" TEXT,
    "client_id" TEXT,
    "target_link_uri" TEXT,
    "invited_by_type" TEXT NOT NULL CHECK ("invited_by_type" IN ('admin', 'admin_key')),
    "invited_by" TEXT NOT NULL,
    "created_at" TIMESTAMPTZ NOT NULL,
    "sent_at" TIMESTAMPTZ NOT NULL,
    "expires_at" TIMESTAMPTZ NOT NULL,
    CHECK (("organization_id" IS NULL) = ("role" IS NULL)),
    CHECK ("target_link_uri" IS NULL OR "client_id" IS NOT NULL)
);

-- Keyset pagination of the admin list, newest first.
CREATE INDEX "user_invitations_page" ON "user_invitations" ("created_at" DESC, "id" DESC);
-- Status is derived from this deadline: pending while it is in the future.
CREATE INDEX "user_invitations_expires_at" ON "user_invitations" ("expires_at");
