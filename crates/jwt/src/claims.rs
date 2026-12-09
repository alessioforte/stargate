use serde::{Deserialize, Serialize};
use std::{
    env,
    time::{SystemTime, UNIX_EPOCH},
};

/// Whole Unix seconds from the system clock; a clock before the epoch reads
/// as zero.
pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn issuer_from_env() -> String {
    env::var("JWT_ISSUER").unwrap_or_else(|_| {
        let port = env::var("PORT").unwrap_or_else(|_| "5050".to_string());
        format!("http://localhost:{port}")
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub iat: usize,  // issued at
    pub iss: String, // issuer
    pub exp: usize,  // expiration
    pub sub: String, // subject
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_id: Option<String>, // subject id
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>, // email
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>, // name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_verified: Option<bool>, // email_verified
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>, // nickname
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jti: Option<String>, // JWT ID
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aud: Option<String>, // audience
    #[serde(skip_serializing_if = "Option::is_none")]
    pub typ: Option<String>, // type
    #[serde(skip_serializing_if = "Option::is_none")]
    pub azp: Option<String>, // authorized party
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>, // session ID
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>, // scope
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>, // role
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>, // active organization
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_time: Option<usize>, // authentication time
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acr: Option<String>, // authentication context class
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amr: Option<Vec<String>>, // authentication methods
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>, // OIDC nonce
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_username: Option<String>, // OIDC preferred username
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>, // OIDC profile picture
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>, // OIDC locale
}

impl Default for Claims {
    fn default() -> Self {
        let now = now_secs() as usize;
        let iss = issuer_from_env();

        Claims {
            iss,
            iat: now,
            exp: now.saturating_add(3_600),
            sub: "".to_string(),
            email: None,
            sub_id: None,
            name: None,
            email_verified: None,
            nickname: None,
            jti: None,
            aud: None,
            typ: None,
            azp: None,
            sid: None,
            scope: None,
            role: None,
            org_id: None,
            auth_time: None,
            acr: None,
            amr: None,
            nonce: None,
            preferred_username: None,
            picture: None,
            locale: None,
        }
    }
}

impl Claims {
    pub fn iat(mut self, iat: usize) -> Self {
        self.iat = iat;
        self
    }

    pub fn exp(mut self, exp: usize) -> Self {
        self.exp = exp;
        self
    }

    pub fn iss(mut self, iss: String) -> Self {
        self.iss = iss;
        self
    }

    pub fn subject(mut self, sub: String) -> Self {
        self.sub = sub;
        self
    }

    pub fn sub_id(mut self, sub_id: String) -> Self {
        self.sub_id = Some(sub_id);
        self
    }

    pub fn email(mut self, email: String) -> Self {
        self.email = Some(email);
        self
    }

    pub fn name(mut self, name: String) -> Self {
        self.name = Some(name);
        self
    }

    pub fn email_verified(mut self, email_verified: bool) -> Self {
        self.email_verified = Some(email_verified);
        self
    }

    pub fn nickname(mut self, nickname: String) -> Self {
        self.nickname = Some(nickname);
        self
    }

    pub fn sid(mut self, sid: String) -> Self {
        self.sid = Some(sid);
        self
    }

    pub fn role(mut self, role: String) -> Self {
        self.role = Some(role);
        self
    }

    pub fn org_id(mut self, org_id: String) -> Self {
        self.org_id = Some(org_id);
        self
    }

    pub fn jti(mut self, jti: String) -> Self {
        self.jti = Some(jti);
        self
    }

    pub fn aud(mut self, aud: String) -> Self {
        self.aud = Some(aud);
        self
    }

    pub fn typ(mut self, typ: String) -> Self {
        self.typ = Some(typ);
        self
    }

    pub fn locale(mut self, locale: String) -> Self {
        self.locale = Some(locale);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::Claims;

    #[test]
    fn absent_optional_claims_are_omitted() {
        let value = serde_json::to_value(Claims::default()).expect("claims must serialize");
        let mut keys = value
            .as_object()
            .expect("claims must be a JSON object")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        keys.sort();
        assert_eq!(keys, ["exp", "iat", "iss", "sub"]);
    }
}
