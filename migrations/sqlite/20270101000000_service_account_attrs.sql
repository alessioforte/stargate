-- Service accounts store limit-selection attributes like users and
-- organizations; existing rows start with an empty object.
ALTER TABLE "service_accounts" ADD COLUMN "attrs" JSON NOT NULL DEFAULT '{}';
