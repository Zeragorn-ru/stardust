use crate::{Store, StoreError};
use protocol::MaintenanceStatus;

const SETTING: &str = "server_maintenance";

impl Store {
    pub async fn maintenance_status(&self) -> Result<MaintenanceStatus, StoreError> {
        let Some(value) = self.get_setting(SETTING).await? else {
            return Ok(MaintenanceStatus::default());
        };
        serde_json::from_str(&value).map_err(|e| StoreError::Backend(e.to_string()))
    }

    /// Переключатель и комментарий меняются атомарно одной записью.
    pub async fn set_maintenance_status(&self, status: &MaintenanceStatus) -> Result<(), StoreError> {
        let value = serde_json::to_string(status).map_err(|e| StoreError::Backend(e.to_string()))?;
        self.set_setting(SETTING, &value).await
    }

    /// UUID администраторов с действующим доступом, в том числе для уже подключённых игроков.
    pub async fn maintenance_admin_uuids(&self) -> Result<Vec<String>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT uuid FROM accounts WHERE role = 'admin' \
             AND (NOT banned OR banned_until <= now())",
        )
        .fetch_all(&self.pool)
        .await?)
    }
}
