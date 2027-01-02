use crate::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(sqlx::FromRow, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceAccount {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub attrs: Value,
    pub org_id: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl ServiceAccount {
    pub(crate) const COLUMNS: &str = "id, name, description, attrs, org_id, created_at, updated_at";

    pub fn new(name: String, description: Option<String>, org_id: Option<String>) -> Self {
        let id = ulid::Ulid::generate().to_string();
        let now = Timestamp::now();
        ServiceAccount {
            id,
            name,
            description,
            attrs: Value::Object(serde_json::Map::new()),
            org_id,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn attrs(mut self, attrs: Value) -> Self {
        self.attrs = attrs;
        self
    }
}
