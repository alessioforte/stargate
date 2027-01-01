use serde_json::Value;
use std::collections::HashSet;

fn bool_attr(attrs: &Value, name: &str) -> bool {
    attrs.get(name).and_then(Value::as_bool) == Some(true)
}

/// First-party clients (`attrs.first_party = true`) skip the consent step and
/// are trusted for account access.
pub fn client_is_first_party(attrs: &Value) -> bool {
    bool_attr(attrs, "first_party")
}

/// Whether the client skips the consent page: `attrs.first_party` or
/// `attrs.skip_consent`. Only the former grants any other trust.
pub fn client_skips_consent(attrs: &Value) -> bool {
    client_is_first_party(attrs) || bool_attr(attrs, "skip_consent")
}

pub fn consent_covers(
    granted_scopes: &[String],
    granted_audiences: &[String],
    requested_scopes: &[String],
    requested_audience: Option<&str>,
) -> bool {
    let granted_scopes = granted_scopes
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    if !requested_scopes
        .iter()
        .all(|scope| granted_scopes.contains(scope.as_str()))
    {
        return false;
    }

    let Some(audience) = requested_audience else {
        return true;
    };

    granted_audiences.iter().any(|granted| granted == audience)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_party_is_an_explicit_attr() {
        assert!(client_is_first_party(
            &serde_json::json!({"first_party": true})
        ));
        assert!(!client_is_first_party(
            &serde_json::json!({"first_party": "true"})
        ));
        assert!(!client_is_first_party(&serde_json::json!({})));
    }

    #[test]
    fn skip_consent_and_first_party_both_skip_consent() {
        assert!(client_skips_consent(
            &serde_json::json!({"skip_consent": true})
        ));
        assert!(client_skips_consent(
            &serde_json::json!({"first_party": true})
        ));
        assert!(client_skips_consent(&serde_json::json!({
            "first_party": true,
            "skip_consent": false
        })));
        assert!(!client_skips_consent(
            &serde_json::json!({"skip_consent": "true"})
        ));
        assert!(!client_skips_consent(&serde_json::json!({})));
        assert!(!client_is_first_party(
            &serde_json::json!({"skip_consent": true})
        ));
    }

    #[test]
    fn consent_requires_all_requested_scopes_and_audience() {
        let granted_scopes = vec!["openid".to_string(), "email".to_string()];
        let granted_audiences = vec!["gateway".to_string()];

        assert!(consent_covers(
            &granted_scopes,
            &granted_audiences,
            &["openid".to_string()],
            Some("gateway")
        ));
        assert!(!consent_covers(
            &granted_scopes,
            &granted_audiences,
            &["profile".to_string()],
            Some("gateway")
        ));
    }
}
