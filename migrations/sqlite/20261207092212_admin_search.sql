CREATE INDEX idx_users_page ON users (created_at DESC, id DESC);

CREATE VIRTUAL TABLE users_search USING fts5(
    email, given_name, family_name, nickname, content='users', content_rowid='rowid', tokenize='trigram'
);
CREATE TRIGGER users_search_insert AFTER INSERT ON users BEGIN
    INSERT INTO users_search(rowid, email, given_name, family_name, nickname) VALUES (new.rowid, new.email, new.given_name, new.family_name, new.nickname);
END;
CREATE TRIGGER users_search_delete AFTER DELETE ON users BEGIN
    INSERT INTO users_search(users_search, rowid, email, given_name, family_name, nickname) VALUES ('delete', old.rowid, old.email, old.given_name, old.family_name, old.nickname);
END;
CREATE TRIGGER users_search_update AFTER UPDATE ON users BEGIN
    INSERT INTO users_search(users_search, rowid, email, given_name, family_name, nickname) VALUES ('delete', old.rowid, old.email, old.given_name, old.family_name, old.nickname);
    INSERT INTO users_search(rowid, email, given_name, family_name, nickname) VALUES (new.rowid, new.email, new.given_name, new.family_name, new.nickname);
END;
INSERT INTO users_search(users_search) VALUES ('rebuild');

CREATE INDEX idx_organizations_page ON organizations (created_at DESC, id DESC);

CREATE VIRTUAL TABLE organizations_search USING fts5(
    name, description, content='organizations', content_rowid='rowid', tokenize='trigram'
);
CREATE TRIGGER organizations_search_insert AFTER INSERT ON organizations BEGIN
    INSERT INTO organizations_search(rowid, name, description) VALUES (new.rowid, new.name, new.description);
END;
CREATE TRIGGER organizations_search_delete AFTER DELETE ON organizations BEGIN
    INSERT INTO organizations_search(organizations_search, rowid, name, description) VALUES ('delete', old.rowid, old.name, old.description);
END;
CREATE TRIGGER organizations_search_update AFTER UPDATE ON organizations BEGIN
    INSERT INTO organizations_search(organizations_search, rowid, name, description) VALUES ('delete', old.rowid, old.name, old.description);
    INSERT INTO organizations_search(rowid, name, description) VALUES (new.rowid, new.name, new.description);
END;
INSERT INTO organizations_search(organizations_search) VALUES ('rebuild');

CREATE INDEX idx_service_accounts_page ON service_accounts (created_at DESC, id DESC);

CREATE VIRTUAL TABLE service_accounts_search USING fts5(
    name, description, content='service_accounts', content_rowid='rowid', tokenize='trigram'
);
CREATE TRIGGER service_accounts_search_insert AFTER INSERT ON service_accounts BEGIN
    INSERT INTO service_accounts_search(rowid, name, description) VALUES (new.rowid, new.name, new.description);
END;
CREATE TRIGGER service_accounts_search_delete AFTER DELETE ON service_accounts BEGIN
    INSERT INTO service_accounts_search(service_accounts_search, rowid, name, description) VALUES ('delete', old.rowid, old.name, old.description);
END;
CREATE TRIGGER service_accounts_search_update AFTER UPDATE ON service_accounts BEGIN
    INSERT INTO service_accounts_search(service_accounts_search, rowid, name, description) VALUES ('delete', old.rowid, old.name, old.description);
    INSERT INTO service_accounts_search(rowid, name, description) VALUES (new.rowid, new.name, new.description);
END;
INSERT INTO service_accounts_search(service_accounts_search) VALUES ('rebuild');

CREATE INDEX idx_oauth_clients_page ON oauth_clients (created_at DESC, client_id DESC);

CREATE VIRTUAL TABLE oauth_clients_search USING fts5(
    client_id, name, description, content='oauth_clients', content_rowid='rowid', tokenize='trigram'
);
CREATE TRIGGER oauth_clients_search_insert AFTER INSERT ON oauth_clients BEGIN
    INSERT INTO oauth_clients_search(rowid, client_id, name, description) VALUES (new.rowid, new.client_id, new.name, new.description);
END;
CREATE TRIGGER oauth_clients_search_delete AFTER DELETE ON oauth_clients BEGIN
    INSERT INTO oauth_clients_search(oauth_clients_search, rowid, client_id, name, description) VALUES ('delete', old.rowid, old.client_id, old.name, old.description);
END;
CREATE TRIGGER oauth_clients_search_update AFTER UPDATE ON oauth_clients BEGIN
    INSERT INTO oauth_clients_search(oauth_clients_search, rowid, client_id, name, description) VALUES ('delete', old.rowid, old.client_id, old.name, old.description);
    INSERT INTO oauth_clients_search(rowid, client_id, name, description) VALUES (new.rowid, new.client_id, new.name, new.description);
END;
INSERT INTO oauth_clients_search(oauth_clients_search) VALUES ('rebuild');

CREATE INDEX idx_api_keys_page ON api_keys (created_at DESC, id DESC);

CREATE VIRTUAL TABLE api_keys_search USING fts5(
    label, content='api_keys', content_rowid='rowid', tokenize='trigram'
);
CREATE TRIGGER api_keys_search_insert AFTER INSERT ON api_keys BEGIN
    INSERT INTO api_keys_search(rowid, label) VALUES (new.rowid, new.label);
END;
CREATE TRIGGER api_keys_search_delete AFTER DELETE ON api_keys BEGIN
    INSERT INTO api_keys_search(api_keys_search, rowid, label) VALUES ('delete', old.rowid, old.label);
END;
CREATE TRIGGER api_keys_search_update AFTER UPDATE ON api_keys BEGIN
    INSERT INTO api_keys_search(api_keys_search, rowid, label) VALUES ('delete', old.rowid, old.label);
    INSERT INTO api_keys_search(rowid, label) VALUES (new.rowid, new.label);
END;
INSERT INTO api_keys_search(api_keys_search) VALUES ('rebuild');
