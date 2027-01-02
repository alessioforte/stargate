use serde::{Deserialize, Serialize};

/// Authorization request parameters. Everything is optional so that a
/// missing or malformed value can be reported to the client's redirect_uri
/// (OIDC Core 3.1.2.6) instead of failing before the client is known.
/// Unrecognized parameters (`display`, ...) are ignored as OIDC
/// Core requires.
#[derive(Clone, Debug, Default, Serialize, Deserialize, utoipa::IntoParams)]
pub struct AuthorizationRequest {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub scope: Option<String>,
    pub state: Option<String>,
    pub nonce: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub audience: Option<String>,
    pub prompt: Option<String>,
    pub max_age: Option<String>,
    pub login_hint: Option<String>,
    /// A previously issued ID token naming the expected user (may be expired).
    pub id_token_hint: Option<String>,
    /// Requested assurance levels, most preferred first (voluntary).
    pub acr_values: Option<String>,
    /// `query` (default) or `form_post`.
    pub response_mode: Option<String>,
    pub request: Option<String>,
    pub request_uri: Option<String>,
    /// Resumes a request parked while the user signed in.
    pub interaction: Option<String>,
    /// Preferred UI languages (OIDC Core 3.1.2.1), in preference order.
    #[serde(default, deserialize_with = "deserialize_ui_locales")]
    pub ui_locales: Option<String>,
    /// Hosted UI color scheme: `light` or `dark`.
    #[serde(default, deserialize_with = "deserialize_color_scheme")]
    pub color_scheme: Option<String>,
    /// Identifies one hosted UI flow across successive parked interactions.
    /// Always replaced on a new authorization request.
    #[serde(default)]
    #[param(ignore)]
    pub ui_flow: Option<String>,
}

fn deserialize_ui_locales<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    Ok(value.as_deref().and_then(ui_locale).map(str::to_string))
}

/// A bounded BCP 47 preference list; only a supported base language reaches
/// the hosted page. Unsupported or malformed hints do not fail authorization.
fn ui_locale(value: &str) -> Option<&'static str> {
    if value.len() > 256 {
        return None;
    }
    value.split(' ').find_map(|tag| {
        let mut parts = tag.split('-');
        let language = parts.next()?;
        if !parts.all(|part| {
            !part.is_empty() && part.len() <= 8 && part.bytes().all(|b| b.is_ascii_alphanumeric())
        }) {
            return None;
        }
        if language.eq_ignore_ascii_case("en") {
            Some("en")
        } else if language.eq_ignore_ascii_case("it") {
            Some("it")
        } else {
            None
        }
    })
}

fn deserialize_color_scheme<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|value| matches!(value.as_str(), "light" | "dark")))
}

impl AuthorizationRequest {
    pub fn client_id(&self) -> Option<&str> {
        self.client_id.as_deref()
    }

    pub fn redirect_uri(&self) -> Option<&str> {
        self.redirect_uri.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_hints_select_the_first_supported_language_and_an_exact_scheme() {
        for (requested, expected) in [
            ("fr-CA it-IT en", Some("it")),
            ("EN-gb it", Some("en")),
            ("de fr", None),
            ("it--IT en", Some("en")),
            ("it-<script>", None),
            ("it_ xx", None),
        ] {
            assert_eq!(ui_locale(requested), expected);
        }
        for scheme in ["light", "dark", "auto", "DARK", "<script>"] {
            let query: AuthorizationRequest = serde_json::from_value(serde_json::json!({
                "ui_locales": "fr it-IT en", "color_scheme": scheme,
            }))
            .unwrap();
            assert_eq!(query.ui_locales.as_deref(), Some("it"));
            assert_eq!(
                query.color_scheme.as_deref(),
                matches!(scheme, "light" | "dark").then_some(scheme)
            );
        }
    }

    #[test]
    fn hostile_ui_hints_are_discarded() {
        for value in [
            "it ".repeat(1000),
            "<script>alert(1)</script>".into(),
            "it\n\"dark".into(),
        ] {
            let query: AuthorizationRequest = serde_json::from_value(serde_json::json!({
                "ui_locales": value, "color_scheme": value,
            }))
            .unwrap();
            assert!(query.ui_locales.is_none());
            assert!(query.color_scheme.is_none());
        }
    }
}
