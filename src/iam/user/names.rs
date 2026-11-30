use crate::err::{ErrorCode, ErrorResponse};

/// Checks `given_name` and `family_name` before they reach the repository, so
/// the API answers `400 request.invalid` instead of surfacing the storage
/// invariant as a server error.
pub(crate) fn ensure_names_valid(
    given_name: Option<&str>,
    family_name: Option<&str>,
) -> Result<(), ErrorResponse> {
    if given_name.is_some_and(|name| !db::ent::display_name_is_valid(name)) {
        return Err(ErrorResponse::new(ErrorCode::RequestInvalid).with_param("field", "givenName"));
    }
    if family_name.is_some_and(|name| !db::ent::display_name_is_valid(name)) {
        return Err(ErrorResponse::new(ErrorCode::RequestInvalid).with_param("field", "familyName"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::ensure_names_valid;
    use crate::err::ErrorCode;

    #[test]
    fn rejects_control_characters_and_line_separators() {
        for name in ["Ada\rLovelace", "Ada\nLovelace", "Ada\u{2028}Lovelace"] {
            let error = ensure_names_valid(Some(name), None).expect_err(name);
            assert_eq!(error.code, ErrorCode::RequestInvalid);
            assert_eq!(error.params["field"], "givenName");

            let error = ensure_names_valid(None, Some(name)).expect_err(name);
            assert_eq!(error.params["field"], "familyName");
        }
    }

    #[test]
    fn accepts_absent_and_ordinary_names() {
        assert!(ensure_names_valid(None, None).is_ok());
        assert!(ensure_names_valid(Some("Ada"), Some("Lovelace")).is_ok());
        assert!(ensure_names_valid(Some(""), Some("")).is_ok());
    }
}
