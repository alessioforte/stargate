use crate::Timestamp;
use serde_json::Value;
use std::fmt;

/// An admin invitation, before it is stored: the caller supplies the profile
/// and continuation, the service supplies the id, the author and the times.
#[derive(Debug, Clone)]
pub struct NewUserInvitation {
    pub email: String,
    /// SHA-256 of the opaque token in the emailed link; the token itself is
    /// never stored.
    pub token_hash: String,
    pub locale: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub nickname: Option<String>,
    pub picture: Option<String>,
    pub phone_number: Option<String>,
    pub attrs: Value,
    pub organization_id: Option<String>,
    pub role: Option<String>,
    pub client_id: Option<String>,
    pub target_link_uri: Option<String>,
    pub expires_at: Timestamp,
}

/// A stored invitation. The status is derived from `expires_at`, so an
/// expired row stays available until an administrator revokes it or the
/// invited person completes the signup.
#[derive(sqlx::FromRow, Debug, Clone)]
pub struct UserInvitation {
    pub id: String,
    pub email: String,
    pub token_hash: String,
    pub locale: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub nickname: Option<String>,
    pub picture: Option<String>,
    pub phone_number: Option<String>,
    pub attrs: Value,
    pub organization_id: Option<String>,
    pub role: Option<String>,
    pub client_id: Option<String>,
    pub target_link_uri: Option<String>,
    pub invited_by_type: String,
    pub invited_by: String,
    pub created_at: Timestamp,
    pub sent_at: Timestamp,
    pub expires_at: Timestamp,
}

impl UserInvitation {
    pub(crate) const COLUMNS: &str = "\
        id, email, token_hash, locale, given_name, family_name, nickname, picture, phone_number, \
        attrs, organization_id, role, client_id, target_link_uri, invited_by_type, invited_by, \
        created_at, sent_at, expires_at";

    pub fn status(&self, now: Timestamp) -> InvitationStatus {
        if self.expires_at > now {
            InvitationStatus::Pending
        } else {
            InvitationStatus::Expired
        }
    }
}

/// The status an administrator sees: derived from the deadline, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationStatus {
    Pending,
    Expired,
}

impl InvitationStatus {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "expired" => Some(Self::Expired),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Expired => "expired",
        }
    }
}

/// Why an invitation could not be completed inside its transaction. The
/// handler turns these into specific client errors; every other failure stays
/// an internal error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvitationCompletionError {
    NotFound,
    Expired,
    OrganizationNotFound { id: String },
}

impl fmt::Display for InvitationCompletionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => formatter.write_str("invitation not found"),
            Self::Expired => formatter.write_str("invitation expired"),
            Self::OrganizationNotFound { id } => {
                write!(formatter, "invitation organization {id} not found")
            }
        }
    }
}

impl std::error::Error for InvitationCompletionError {}
