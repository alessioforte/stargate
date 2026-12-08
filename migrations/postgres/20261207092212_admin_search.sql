CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;

CREATE INDEX idx_users_page ON users (created_at DESC, id DESC);

CREATE INDEX idx_users_email_search ON users USING gin (email public.gin_trgm_ops);

CREATE INDEX idx_users_given_name_search ON users USING gin (given_name public.gin_trgm_ops);

CREATE INDEX idx_users_family_name_search ON users USING gin (family_name public.gin_trgm_ops);

CREATE INDEX idx_users_nickname_search ON users USING gin (nickname public.gin_trgm_ops);

CREATE INDEX idx_organizations_page ON organizations (created_at DESC, id DESC);

CREATE INDEX idx_organizations_name_search ON organizations USING gin (name public.gin_trgm_ops);

CREATE INDEX idx_organizations_description_search ON organizations USING gin (description public.gin_trgm_ops);

CREATE INDEX idx_service_accounts_page ON service_accounts (created_at DESC, id DESC);

CREATE INDEX idx_service_accounts_name_search ON service_accounts USING gin (name public.gin_trgm_ops);

CREATE INDEX idx_service_accounts_description_search ON service_accounts USING gin (description public.gin_trgm_ops);

CREATE INDEX idx_oauth_clients_page ON oauth_clients (created_at DESC, client_id DESC);

CREATE INDEX idx_oauth_clients_client_id_search ON oauth_clients USING gin (client_id public.gin_trgm_ops);

CREATE INDEX idx_oauth_clients_name_search ON oauth_clients USING gin (name public.gin_trgm_ops);

CREATE INDEX idx_oauth_clients_description_search ON oauth_clients USING gin (description public.gin_trgm_ops);

CREATE INDEX idx_api_keys_page ON api_keys (created_at DESC, id DESC);

CREATE INDEX idx_api_keys_label_search ON api_keys USING gin (label public.gin_trgm_ops);
