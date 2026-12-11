use crate::web::links::signup_url;
use jiff::SignedDuration;
use smtp::{Smtp, Template};
use tools::Locale;

/// How long an invitation and its link stay valid.
pub const INVITATION_TTL_SECS: i64 = 7 * 24 * 60 * 60;

pub fn expires_at(now: db::Timestamp) -> db::Timestamp {
    now + SignedDuration::from_secs(INVITATION_TTL_SECS)
}

/// The invitation link: the hosted signup page with the opaque token in the
/// query, as `/auth/signup?token=<43 characters>` by default.
pub fn link(token: &str) -> String {
    signup_url(token)
}

/// Send the invitation with its link. Unlike the generic signup flow, the
/// administrator waits for delivery so a failure is reported.
pub fn send_email(email: &str, token: &str, locale: Locale) -> anyhow::Result<()> {
    Smtp::new()
        .template(Template::SignupRequest)
        .locale(locale)
        .to(email.to_string())
        .link(link(token))
        .build()
        .and_then(|smtp| smtp.send())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{INVITATION_TTL_SECS, expires_at, link};
    use crate::iam::user::link_token;

    #[test]
    fn an_invitation_lasts_seven_days() {
        assert_eq!(INVITATION_TTL_SECS, 604_800);
        let now = db::Timestamp::now();
        assert_eq!(expires_at(now) - now, jiff::SignedDuration::from_hours(168));
    }

    #[test]
    fn the_link_is_the_signup_page_with_an_opaque_token() {
        let token = link_token::generate();
        let url = url::Url::parse(&link(&token)).expect("absolute link");
        assert!(url.path().ends_with("/auth/signup"), "{url}");
        let token = url
            .query_pairs()
            .find_map(|(name, value)| (name == "token").then(|| value.into_owned()))
            .expect("token query");
        assert_eq!(token.len(), 43);
    }
}
