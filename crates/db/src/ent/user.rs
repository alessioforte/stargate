use crate::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Longest address the schema stores (`VARCHAR(254)`). RFC 5321 §4.5.3.1.3
/// limits a forward-path to 256 octets including the angle brackets, leaving
/// 254 for the address itself.
pub const MAX_EMAIL_LEN: usize = 254;

/// Longest nickname the schema stores (`VARCHAR(254)`). The default nickname
/// is the email, so it needs the same room.
pub const MAX_NICKNAME_LEN: usize = 254;

/// The stored and compared form of an email address. One mailbox is one
/// account, whatever casing is used at signup, login, or recovery.
pub fn canonical_email(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// Whether the canonical address fits the column. SQLite ignores `VARCHAR`
/// lengths, so every backend checks this before writing.
pub fn email_fits_column(raw: &str) -> bool {
    canonical_email(raw).len() <= MAX_EMAIL_LEN
}

/// The stored and compared form of a nickname: handles match
/// case-insensitively, so `Admin` and `admin` are one handle.
pub fn canonical_nickname(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// Nicknames and emails share the login field, so a nickname may look like an
/// email address only when it is the account's own address: no account can
/// take another person's email as its handle.
pub fn nickname_is_valid(nickname: &str, email: &str) -> bool {
    let nickname = canonical_nickname(nickname);
    !nickname.is_empty()
        && nickname.len() <= MAX_NICKNAME_LEN
        && (!nickname.contains('@') || nickname == canonical_email(email))
}

/// Whether a display name (`given_name` or `family_name`) may be stored:
/// control characters would break mail headers, log lines, and rendered
/// names, U+2028/U+2029 render as line breaks, and the invisible characters
/// that reorder or hide text would let a name display as something else. The
/// joiners (U+200C, U+200D) and the direction marks (U+200E, U+200F, U+061C)
/// are part of real scripts (Persian, Indic, emoji, right-to-left text) and
/// stay allowed.
pub fn display_name_is_valid(name: &str) -> bool {
    !name.chars().any(is_forbidden_name_char)
}

/// The name without the characters [`display_name_is_valid`] rejects, or
/// `None` when nothing is left.
pub fn clean_display_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .chars()
        .filter(|ch| !is_forbidden_name_char(*ch))
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn is_forbidden_name_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{200B}'
                | '\u{2060}'
                | '\u{FEFF}'
        )
}

#[derive(sqlx::FromRow, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    pub email: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub nickname: String,
    pub picture: Option<String>,
    pub phone_number: Option<String>,
    pub attrs: Value,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl User {
    pub(crate) const COLUMNS: &str = "\
        id, email, given_name, family_name, nickname, picture, phone_number, attrs, created_at, \
        updated_at";

    pub fn new(email: String, nickname: String) -> Self {
        let id = ulid::Ulid::generate().to_string();
        let now = Timestamp::now();
        User {
            id,
            email,
            given_name: None,
            family_name: None,
            nickname,
            picture: None,
            phone_number: None,
            attrs: Value::Object(serde_json::Map::new()),
            created_at: now,
            updated_at: now,
        }
    }

    pub fn given_name(mut self, given_name: Option<String>) -> Self {
        self.given_name = given_name;
        self
    }

    pub fn family_name(mut self, family_name: Option<String>) -> Self {
        self.family_name = family_name;
        self
    }

    pub fn email(mut self, email: String) -> Self {
        self.email = email;
        self
    }

    pub fn nickname(mut self, nickname: String) -> Self {
        self.nickname = nickname;
        self
    }

    pub fn picture(mut self, picture: Option<String>) -> Self {
        self.picture = picture;
        self
    }

    pub fn phone_number(mut self, phone_number: Option<String>) -> Self {
        self.phone_number = phone_number;
        self
    }

    pub fn attrs(mut self, attrs: Value) -> Self {
        self.attrs = attrs;
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub email: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub nickname: String,
    pub picture: Option<String>,
    pub phone_number: Option<String>,
    pub attrs: Value,
}

impl Profile {
    pub fn new(email: String, nickname: String) -> Self {
        Profile {
            email,
            given_name: None,
            family_name: None,
            nickname,
            picture: None,
            phone_number: None,
            attrs: Value::Object(serde_json::Map::new()),
        }
    }

    pub fn given_name(mut self, given_name: Option<String>) -> Self {
        self.given_name = given_name;
        self
    }

    pub fn family_name(mut self, family_name: Option<String>) -> Self {
        self.family_name = family_name;
        self
    }

    pub fn nickname(mut self, nickname: String) -> Self {
        self.nickname = nickname;
        self
    }

    pub fn picture(mut self, picture: Option<String>) -> Self {
        self.picture = picture;
        self
    }

    pub fn phone_number(mut self, phone_number: Option<String>) -> Self {
        self.phone_number = phone_number;
        self
    }

    pub fn attrs(mut self, attrs: Value) -> Self {
        self.attrs = attrs;
        self
    }
}

#[cfg(test)]
mod identity_tests {
    use super::{
        MAX_EMAIL_LEN, MAX_NICKNAME_LEN, canonical_nickname, clean_display_name,
        display_name_is_valid, email_fits_column, nickname_is_valid,
    };

    #[test]
    fn an_address_fits_the_column_up_to_254_octets() {
        assert!(email_fits_column("ada@example.com"));
        assert!(email_fits_column(&format!(
            "{}@{}",
            "a".repeat(64),
            "b".repeat(MAX_EMAIL_LEN - 64 - 1)
        )));
        assert!(!email_fits_column(&format!(
            "{}@{}",
            "a".repeat(64),
            "b".repeat(MAX_EMAIL_LEN - 64)
        )));
    }

    #[test]
    fn a_nickname_fits_the_column_up_to_254_octets() {
        let at_limit = "n".repeat(MAX_NICKNAME_LEN);
        assert!(nickname_is_valid(&at_limit, "ada@example.com"));
        assert!(!nickname_is_valid(
            &"n".repeat(MAX_NICKNAME_LEN + 1),
            "ada@example.com"
        ));
    }

    #[test]
    fn nicknames_are_case_insensitive_and_cannot_claim_another_address() {
        assert_eq!(canonical_nickname("  Admin "), "admin");
        assert!(nickname_is_valid("Alice", "alice@example.com"));
        assert!(nickname_is_valid("Alice@Example.com", "alice@example.com"));
        assert!(!nickname_is_valid(
            "victim@example.com",
            "mallory@example.com"
        ));
        assert!(!nickname_is_valid("   ", "alice@example.com"));
    }

    #[test]
    fn display_names_reject_control_characters_and_line_separators() {
        for name in [
            "Ada\rLovelace",
            "Ada\nLovelace",
            "Ada\u{2028}Lovelace",
            "Ada\u{2029}Lovelace",
        ] {
            assert!(!display_name_is_valid(name), "{name:?}");
        }
        for name in ["Ada Lovelace", "Gracía", "O'Brien-Smith", ""] {
            assert!(display_name_is_valid(name), "{name:?}");
        }
    }

    /// The invisible characters that reorder or hide rendered text. They are
    /// the bidirectional embeddings and overrides (U+202A–U+202E), the
    /// bidirectional isolates (U+2066–U+2069), the zero-width space, the word
    /// joiner, and the byte-order mark.
    const INVISIBLE_ORDER_CHARS: [char; 12] = [
        '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200B}', '\u{2060}', '\u{FEFF}',
    ];

    #[test]
    fn display_names_reject_invisible_order_characters() {
        for ch in INVISIBLE_ORDER_CHARS {
            let name = format!("Ada{ch}Lovelace");
            assert!(!display_name_is_valid(&name), "{ch:?}");
            assert_eq!(clean_display_name(&name).as_deref(), Some("AdaLovelace"));
        }
    }

    #[test]
    fn display_names_keep_joiners_and_direction_marks() {
        for ch in ['\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{061C}'] {
            let name = format!("Ada{ch}Lovelace");
            assert!(display_name_is_valid(&name), "{ch:?}");
            assert_eq!(clean_display_name(&name).as_deref(), Some(name.as_str()));
        }
    }

    #[test]
    fn cleaning_a_display_name_removes_the_forbidden_characters() {
        assert_eq!(
            clean_display_name("Ada\r\nLovelace").as_deref(),
            Some("AdaLovelace")
        );
        assert_eq!(
            clean_display_name("Ada\u{2028}Lovelace").as_deref(),
            Some("AdaLovelace")
        );
        assert_eq!(clean_display_name("\r\n\u{2029}"), None);
        assert_eq!(clean_display_name("Ada").as_deref(), Some("Ada"));
    }
}
