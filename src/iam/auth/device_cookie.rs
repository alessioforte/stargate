//! Device cookies: a browser that already completed a password login for an
//! account proves it on later attempts, so its failures do not spend the
//! counters shared by everyone behind one network (OWASP, "Slow Down Online
//! Guessing Attacks with Device Cookies").
//!
//! The cookie is a signed list of `{ user, device, generation }` entries, one
//! per account signed in from that browser. It is not a credential: the login
//! guard reads it, and only after the account's own password checks.

use super::jwt::jwt_config;
use super::login_generation::LoginGeneration;
use jwt::DeviceEntry;

/// Entries kept in one cookie; older accounts leave first. Eight entries stay
/// well below the 4 KiB a browser stores per cookie.
const MAX_DEVICES: usize = 8;

/// How long the cookie lives in the browser. It is the same value the token's
/// `exp` uses, so `Max-Age` and the signature never disagree: a month covers
/// routine returning users while bounding a browser that changes hands.
pub(crate) const TTL_SECS: i64 = jwt::DEVICE_COOKIE_TTL_SECS;

/// The entries a browser presented, plus the id this login charges.
#[derive(Debug)]
pub(crate) struct Devices {
    entries: Vec<DeviceEntry>,
    id: String,
    known: bool,
}

impl Devices {
    /// A cookie that does not verify, or an entry for another account or a
    /// superseded generation, leaves the normal limits in place: every case
    /// gets the same answer. The id is the browser's existing one for this
    /// account, or a fresh one.
    pub(crate) fn read(token: Option<&str>, user_id: &str, generation: &LoginGeneration) -> Self {
        let entries = token
            .and_then(|token| jwt_config().validate_device_cookie(token).ok())
            .map(|cookie| cookie.devices)
            .unwrap_or_default();
        let id = entries
            .iter()
            .rev()
            .find(|entry| {
                entry.user_id == user_id && generation.matches_token(entry.generation.as_deref())
            })
            .map(|entry| entry.device_id.clone());
        Self {
            known: id.is_some(),
            id: id.unwrap_or_else(|| ulid::Ulid::generate().to_string()),
            entries,
        }
    }

    /// Whether the browser proved this account with a usable entry. Only then
    /// do its attempts use the device bucket instead of the shared ones.
    pub(crate) fn known(&self) -> bool {
        self.known
    }

    /// The id of the bucket this browser's failures charge. It survives the
    /// logins that renew the cookie.
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    /// The renewed cookie for a completed login: the account's entry carries
    /// the current generation, and accounts that no longer fit leave the list.
    /// Signing never fails a login: the attempt only loses the exemption.
    pub(crate) fn renewed(&self, user_id: &str, generation: &LoginGeneration) -> Option<String> {
        let mut devices: Vec<DeviceEntry> = self
            .entries
            .iter()
            .filter(|existing| existing.user_id != user_id)
            .cloned()
            .collect();
        devices.push(DeviceEntry {
            user_id: user_id.to_string(),
            device_id: self.id.clone(),
            generation: generation.token(),
        });
        if devices.len() > MAX_DEVICES {
            devices.drain(..devices.len() - MAX_DEVICES);
        }
        match jwt_config().generate_device_cookie(devices) {
            Ok(token) => Some(token),
            Err(error) => {
                tracing::error!(%error, "failed to sign the device cookie");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iam::auth::jwt::jwt_config;

    fn cookie_entries(token: &str) -> Vec<DeviceEntry> {
        jwt_config().validate_device_cookie(token).unwrap().devices
    }

    #[test]
    fn a_renewed_cookie_keeps_the_device_and_the_current_generation() {
        let generation = LoginGeneration::synthetic(7);
        let first = Devices::read(None, "user-a", &generation);
        assert_eq!(first.entries.len(), 0);

        let token = first.renewed("user-a", &generation).unwrap();
        let entries = cookie_entries(&token);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].user_id, "user-a");
        assert_eq!(entries[0].device_id, first.id());
        assert_eq!(entries[0].generation, generation.token());

        // The next login of the same browser reuses the id, so its counter
        // does not reset.
        let renewed = Devices::read(Some(&token), "user-a", &generation);
        assert_eq!(renewed.id(), first.id());
    }

    #[test]
    fn other_accounts_and_superseded_generations_do_not_match() {
        let generation = LoginGeneration::synthetic(7);
        let token = Devices::read(None, "user-a", &generation)
            .renewed("user-a", &generation)
            .unwrap();
        let device_id = cookie_entries(&token)[0].device_id.clone();

        assert_ne!(
            Devices::read(Some(&token), "user-b", &generation).id(),
            device_id
        );
        assert_ne!(
            Devices::read(Some(&token), "user-a", &LoginGeneration::synthetic(9)).id(),
            device_id
        );
        assert_ne!(
            Devices::read(Some("not-a-token"), "user-a", &generation).id(),
            device_id
        );
    }

    #[test]
    fn one_entry_per_account_and_older_accounts_leave_the_cookie() {
        let generation = LoginGeneration::synthetic(1);
        let mut token = Devices::read(None, "user-0", &generation)
            .renewed("user-0", &generation)
            .unwrap();
        for index in 1..=MAX_DEVICES + 2 {
            let user = format!("user-{index}");
            token = Devices::read(Some(&token), &user, &generation)
                .renewed(&user, &generation)
                .unwrap();
        }
        let entries = cookie_entries(&token);
        assert_eq!(entries.len(), MAX_DEVICES);
        assert_eq!(entries.last().unwrap().user_id, "user-10");
        assert!(entries.iter().all(|entry| entry.user_id != "user-0"));
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry.user_id == "user-5")
                .count(),
            1
        );

        token = Devices::read(Some(&token), "user-5", &generation)
            .renewed("user-5", &generation)
            .unwrap();
        let entries = cookie_entries(&token);
        assert_eq!(entries.len(), MAX_DEVICES);
        assert_eq!(entries.last().unwrap().user_id, "user-5");
    }
}
