//! Row types and the columns their queries read.
//!
//! A type read by its own queries lists its columns once, in `COLUMNS`, and
//! every query selects that list. PostgreSQL rejects a cached statement whose
//! result type changed, so a star projection would break the replicas already
//! running as soon as a migration adds a column.

mod listing;
pub use listing::{
    ApiKeyFilter, ApiKeyOwner, InvitationFilter, ListCursor, SearchPage, UserFilter,
};
mod store_cleanup;
pub use store_cleanup::{StoreCleanupAction, StoreCleanupBacklog, StoreCleanupRow};
mod admin_key;
mod admin_overview;
mod api_key;
mod audit;
mod config_document;
mod credential;
mod invitation;
mod oauth_client;
mod oauth_consent;
mod organization;
mod outbox_event;
mod outbox_recovery;
mod raw_audit;
mod service_account;
mod super_admin;
mod user;

pub use admin_key::*;
pub use admin_overview::*;
pub use api_key::*;
pub use audit::*;
pub use config_document::{
    ConfigDocument, ConfigKind, ConfigRevision, ConfigSaveOutcome, ConfigSource,
    ConfigVersionSummary, config_revision,
};
pub use credential::*;
pub use invitation::*;
pub use oauth_client::*;
pub use oauth_consent::*;
pub use organization::*;
pub use outbox_event::*;
pub use outbox_recovery::*;
pub use raw_audit::*;
pub use service_account::*;
pub use super_admin::*;
pub use user::*;
