use crate::err::{ErrorCode, ErrorResponse};

/// Checks an address before it is used as a mailbox: `smtp::is_valid_address`
/// parses the canonical form and applies the `users.email` column limit, so
/// every API ingress that creates or changes a user rejects an undeliverable
/// address with `400` before it reaches the repository. Social sign-in applies
/// the same rule through [`email_address_is_valid`] with its own refusal code.
pub(crate) fn ensure_email_address(email: &str) -> Result<(), ErrorResponse> {
    if email_address_is_valid(email) {
        Ok(())
    } else {
        Err(ErrorResponse::new(ErrorCode::RequestInvalid).with_param("field", "email"))
    }
}

/// Whether `smtp::is_valid_address` accepts the canonical form. The social
/// sign-in has its own refusal code, so it tests this directly instead of
/// reading the `request.invalid` answer.
pub(crate) fn email_address_is_valid(email: &str) -> bool {
    smtp::is_valid_address(&db::ent::canonical_email(email))
}

#[cfg(test)]
mod tests {
    use super::ensure_email_address;
    use crate::err::ErrorCode;

    #[test]
    fn rejects_an_address_that_is_not_deliverable() {
        for address in ["not-an-email", "", "ada@", "@example.com"] {
            let error = ensure_email_address(address).expect_err(address);
            assert_eq!(error.code, ErrorCode::RequestInvalid, "{address}");
            assert_eq!(error.params["field"], "email", "{address}");
        }
    }

    #[test]
    fn accepts_a_deliverable_address_before_canonicalizing() {
        assert!(ensure_email_address(" Ada@Example.com ").is_ok());
    }
}
