use super::*;

impl Service {
    pub async fn page_users(
        &self,
        page: &crate::ent::SearchPage<'_>,
        filter: &crate::ent::UserFilter<'_>,
    ) -> Result<Vec<User>> {
        self.user.page(&self.pool, page, filter).await
    }
    pub async fn page_organizations(
        &self,
        page: &crate::ent::SearchPage<'_>,
    ) -> Result<Vec<Organization>> {
        self.organization.page(&self.pool, page).await
    }
    pub async fn page_service_accounts(
        &self,
        page: &crate::ent::SearchPage<'_>,
    ) -> Result<Vec<ServiceAccount>> {
        self.service_account.page(&self.pool, page).await
    }
    pub async fn page_oauth_clients(
        &self,
        page: &crate::ent::SearchPage<'_>,
    ) -> Result<Vec<OAuthClient>> {
        self.oauth_client.page(&self.pool, page).await
    }
    pub async fn page_api_keys(
        &self,
        page: &crate::ent::SearchPage<'_>,
        filter: &crate::ent::ApiKeyFilter<'_>,
    ) -> Result<Vec<ApiKey>> {
        self.api_key.page(&self.pool, page, filter).await
    }
}
