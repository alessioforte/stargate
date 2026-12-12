use crate::err::{ErrorCode, ErrorResponse};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use db::ent::{ListCursor, SearchPage};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchQuery {
    pub limit: Option<i64>,
    pub cursor: Option<String>,
    pub q: Option<String>,
}

impl SearchQuery {
    pub fn position(&self) -> Result<Option<ListCursor>, ErrorResponse> {
        validate_text(self.q.as_deref(), "q")?;
        self.cursor.as_deref().map(decode).transpose()
    }

    pub fn limit(&self) -> i64 {
        self.limit.unwrap_or(20).clamp(1, 100)
    }

    pub fn page<'a>(&'a self, before: Option<&'a ListCursor>) -> SearchPage<'a> {
        SearchPage {
            query: self.q.as_deref(),
            before,
            limit: self.limit() + 1,
        }
    }
}

pub(super) fn validate_text(value: Option<&str>, field: &str) -> Result<(), ErrorResponse> {
    if value.is_some_and(|value| value.contains('\0')) {
        return Err(ErrorResponse::new(ErrorCode::RequestInvalid).with_param("field", field));
    }
    Ok(())
}

/// A present identifier filter must name something: an empty value can never
/// match a row, so it is rejected like a NUL character instead of returning an
/// empty page.
pub(super) fn validate_id(value: Option<&str>, field: &str) -> Result<(), ErrorResponse> {
    if value.is_some_and(|value| value.is_empty()) {
        return Err(ErrorResponse::new(ErrorCode::RequestInvalid).with_param("field", field));
    }
    validate_text(value, field)
}

fn decode(value: &str) -> Result<ListCursor, ErrorResponse> {
    let invalid = || ErrorResponse::new(ErrorCode::RequestInvalid).with_param("field", "cursor");
    if value.len() > 1024 {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| invalid())?;
    let cursor: ListCursor = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if cursor.id.is_empty() || cursor.id.len() > 255 || cursor.id.contains('\0') {
        return Err(invalid());
    }
    Ok(cursor)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CursorResponse<T> {
    pub data: Vec<T>,
    pub limit: i64,
    pub next_cursor: Option<String>,
}

impl<T> CursorResponse<T> {
    pub fn new(mut data: Vec<T>, limit: i64, position: impl FnOnce(&T) -> ListCursor) -> Self {
        let next_cursor = if data.len() > limit as usize {
            data.truncate(limit as usize);
            data.last().map(|last| {
                URL_SAFE_NO_PAD.encode(serde_json::to_vec(&position(last)).expect("list cursor"))
            })
        } else {
            None
        };
        Self {
            data,
            limit,
            next_cursor,
        }
    }

    /// Turn the page into its response shape after the cursor position was
    /// taken from the database rows.
    pub fn map<U>(self, mut convert: impl FnMut(&T) -> U) -> CursorResponse<U> {
        CursorResponse {
            data: self.data.iter().map(&mut convert).collect(),
            limit: self.limit,
            next_cursor: self.next_cursor,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_reject_malformed_positions_and_offset_queries() {
        for value in ["", "%%%", "e30", &"a".repeat(1025)] {
            assert!(decode(value).is_err());
        }
        assert!(serde_json::from_value::<SearchQuery>(serde_json::json!({"offset": 20})).is_err());
        let cursor = ListCursor {
            created_at: db::Timestamp::now(),
            id: "nul\0id".into(),
        };
        let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&cursor).unwrap());
        assert!(decode(&encoded).is_err());
    }

    #[test]
    fn query_values_reject_nul_before_reaching_either_database() {
        let query = SearchQuery {
            limit: None,
            cursor: None,
            q: Some("nul\0query".into()),
        };
        assert!(query.position().is_err());
        for field in ["userId", "serviceAccountId"] {
            assert!(validate_text(Some("nul\0id"), field).is_err());
        }
        assert!(validate_text(Some("literal_%\\\"Ω"), "q").is_ok());
        assert!(validate_id(Some(""), "organizationId").is_err());
        assert!(validate_id(Some("nul\0id"), "organizationId").is_err());
        assert!(validate_id(Some("01JZ0000000000000000000001"), "organizationId").is_ok());
        assert!(validate_id(None, "organizationId").is_ok());
    }

    #[test]
    fn overfetch_marks_only_pages_with_more_rows() {
        let now = db::Timestamp::now();
        let response = CursorResponse::new(vec!["c", "b", "a"], 2, |id| ListCursor {
            id: id.to_string(),
            created_at: now,
        });
        assert_eq!(response.data, ["c", "b"]);
        let position = decode(response.next_cursor.as_deref().unwrap()).unwrap();
        assert_eq!(position.id, "b");
        assert_eq!(position.created_at, now);
        assert!(
            CursorResponse::new(vec!["a"], 2, |_| unreachable!())
                .next_cursor
                .is_none()
        );
    }
}
