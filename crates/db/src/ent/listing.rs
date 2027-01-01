use super::InvitationStatus;
use crate::Timestamp;
use serde::{Deserialize, Serialize};

/// Exclusive position in descending creation-time and primary-key order.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ListCursor {
    pub created_at: Timestamp,
    pub id: String,
}

#[derive(Default)]
pub struct SearchPage<'a> {
    pub query: Option<&'a str>,
    pub before: Option<&'a ListCursor>,
    pub limit: i64,
}

/// Restricts a user listing to the members of one organization.
#[derive(Default)]
pub struct UserFilter<'a> {
    pub organization_id: Option<&'a str>,
}

/// Narrows an invitation listing to one organization and one derived status.
#[derive(Default)]
pub struct InvitationFilter<'a> {
    pub organization_id: Option<&'a str>,
    pub status: Option<InvitationStatus>,
}

#[derive(Clone, Copy)]
pub enum ApiKeyOwner {
    User,
    ServiceAccount,
}

#[derive(Default)]
pub struct ApiKeyFilter<'a> {
    pub owner: Option<ApiKeyOwner>,
    pub user_id: Option<&'a str>,
    pub service_account_id: Option<&'a str>,
}
