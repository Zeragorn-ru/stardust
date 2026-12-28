//! Синхронизация карты и меток Xaero между устройствами.
//!
//! Манифест привязан к аккаунту, содержимое дедуплицируется по SHA-256.

use protocol::{valid_xaero_sync_path, XAERO_SYNC_MAX_FILE_BYTES};
use time::OffsetDateTime;

use crate::{normalize_uuid, Store, StoreError};

/// Реальная карта сервера — ~120 МБ и ~12 тыс. файлов. Квота считает
/// логический размер манифеста, включая несколько путей к одному блобу.
const MAX_FILES_PER_ACCOUNT: i64 = 20_000;
const MAX_BYTES_PER_ACCOUNT: i64 = 512 * 1024 * 1024;

// Пространство транзакционных advisory-блокировок Xaero. Разные пары целых
// для полного GC и блобов, чтобы они не конфликтовали между собой.
const GC_LOCK: i32 = 0x58414552;
const BLOB_LOCK: i32 = 0x58414553;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct XaeroSyncEntry {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    pub updated_at_unix: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum XaeroSyncPut {
    Stored,
    Conflict,
}

impl Store {
    pub async fn xaero_sync_manifest(
        &self,
        account_uuid: &str,
    ) -> Result<Vec<XaeroSyncEntry>, StoreError> {
        let rows: Vec<(String, String, i64, OffsetDateTime)> = sqlx::query_as(
            "SELECT path, sha256, size_bytes, updated_at
             FROM xaero_sync_files WHERE account_uuid = $1 ORDER BY path",
        )
        .bind(normalize_uuid(account_uuid))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(path, sha256, size, updated)| XaeroSyncEntry {
                path,
                sha256,
                size: size as u64,
                updated_at_unix: updated.unix_timestamp(),
            })
            .collect())
    }

    /// Проверка принадлежности и чтение в одном снимке БД: параллельное
    /// обновление манифеста или GC не разделит их на два разных состояния.
    pub async fn xaero_sync_account_blob(
        &self,
        account_uuid: &str,
        sha256: &str,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT b.bytes FROM xaero_sync_blobs b
             WHERE b.sha256 = $2 AND EXISTS (
                 SELECT 1 FROM xaero_sync_files f
                 WHERE f.account_uuid = $1 AND f.sha256 = b.sha256
             )",
        )
        .bind(normalize_uuid(account_uuid))
        .bind(sha256)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// CAS: `None` разрешает создать путь, `Some` — заменить только указанную
    /// версию. Идемпотентный повтор не меняет манифест или время обновления.
    /// Вызывающий код проверяет соответствие `sha256` содержимому `bytes`.
    pub async fn xaero_sync_put_file(
        &self,
        account_uuid: &str,
        path: &str,
        sha256: &str,
        expected: Option<&str>,
        bytes: &[u8],
    ) -> Result<XaeroSyncPut, StoreError> {
        if !valid_xaero_sync_path(path) {
            return Err(StoreError::Backend("недопустимый путь".into()));
        }
        if bytes.len() > XAERO_SYNC_MAX_FILE_BYTES {
            return Err(StoreError::Backend("файл слишком большой".into()));
        }
        if !is_sha256_hex(sha256) || expected.is_some_and(|hash| !is_sha256_hex(hash)) {
            return Err(StoreError::Backend("недопустимый sha256".into()));
        }
        let size = bytes.len() as i64;
        let account = normalize_uuid(account_uuid);
        let mut tx = self.pool.begin().await?;

        // Блокируем аккаунт до чтения пути: даже ещё отсутствующий путь и
        // общая квота защищены от параллельных PUT. KEY SHARE для обычных FK
        // (например, сессии) совместим; удаление аккаунта дожидается PUT.
        let exists: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM accounts WHERE uuid = $1 FOR NO KEY UPDATE")
                .bind(&account)
                .fetch_optional(&mut *tx)
                .await?;
        if exists.is_none() {
            return Err(StoreError::NotFound);
        }

        let (previous_sha, previous_size, file_count, used_bytes): (Option<String>, i64, i64, i64) =
            sqlx::query_as(
                "SELECT f.sha256, COALESCE(f.size_bytes, 0),
                        COALESCE(u.file_count, 0), COALESCE(u.used_bytes, 0)
                 FROM accounts a
                 LEFT JOIN xaero_sync_files f ON f.account_uuid = a.uuid AND f.path = $2
                 LEFT JOIN xaero_sync_usage u ON u.account_uuid = a.uuid
                 WHERE a.uuid = $1",
            )
            .bind(&account)
            .bind(path)
            .fetch_one(&mut *tx)
            .await?;
        let prev_sha = previous_sha.as_deref();
        if prev_sha == Some(sha256) {
            tx.commit().await?;
            return Ok(XaeroSyncPut::Stored);
        }
        if prev_sha != expected {
            tx.commit().await?;
            return Ok(XaeroSyncPut::Conflict);
        }

        let new_files = file_count + i64::from(previous_sha.is_none());
        let new_bytes = used_bytes + size - previous_size;
        if new_files > MAX_FILES_PER_ACCOUNT || new_bytes > MAX_BYTES_PER_ACCOUNT {
            return Err(StoreError::Quota);
        }

        // Полный GC исключает PUT, а дедуп и точечный GC разделяют блокировки
        // SHA между аккаунтами. Берём ключи в общем порядке по фактическим
        // lock ID (даже при коллизии hashtext), затем читаем в новом снимке.
        sqlx::query("SELECT pg_advisory_xact_lock_shared($1, 0)")
            .bind(GC_LOCK)
            .execute(&mut *tx)
            .await?;
        let blob_keys: Vec<i32> = sqlx::query_scalar(
            "SELECT DISTINCT hashtext(sha) FROM unnest(ARRAY[$1, $2]::text[]) AS t(sha)
             WHERE sha IS NOT NULL ORDER BY 1",
        )
        .bind(sha256)
        .bind(prev_sha)
        .fetch_all(&mut *tx)
        .await?;
        for key in blob_keys {
            sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
                .bind(BLOB_LOCK)
                .bind(key)
                .execute(&mut *tx)
                .await?;
        }

        sqlx::query(
            "INSERT INTO xaero_sync_blobs (sha256, bytes, size_bytes) VALUES ($1, $2, $3)
             ON CONFLICT (sha256) DO NOTHING",
        )
        .bind(sha256)
        .bind(bytes)
        .bind(size)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO xaero_sync_files (account_uuid, path, sha256, size_bytes, updated_at)
             VALUES ($1, $2, $3, $4, statement_timestamp())
             ON CONFLICT (account_uuid, path) DO UPDATE SET
                 sha256 = EXCLUDED.sha256, size_bytes = EXCLUDED.size_bytes,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(&account)
        .bind(path)
        .bind(sha256)
        .bind(size)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO xaero_sync_usage (account_uuid, file_count, used_bytes) VALUES ($1, $2, $3)
             ON CONFLICT (account_uuid) DO UPDATE SET
                 file_count = EXCLUDED.file_count, used_bytes = EXCLUDED.used_bytes",
        )
        .bind(&account)
        .bind(new_files)
        .bind(new_bytes)
        .execute(&mut *tx)
        .await?;

        if let Some(prev) = prev_sha {
            sqlx::query(
                "DELETE FROM xaero_sync_blobs b WHERE b.sha256 = $1
                 AND NOT EXISTS (SELECT 1 FROM xaero_sync_files f WHERE f.sha256 = b.sha256)",
            )
            .bind(prev)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(XaeroSyncPut::Stored)
    }

    /// Чистка блобов после каскадного удаления файлов аккаунта.
    pub async fn xaero_sync_gc(&self) -> Result<u64, StoreError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1, 0)")
            .bind(GC_LOCK)
            .execute(&mut *tx)
            .await?;
        // Отдельный запрос после захвата lock: снимок должен видеть PUT,
        // завершившиеся, пока GC ждал блокировку.
        let result = sqlx::query(
            "DELETE FROM xaero_sync_blobs b
             WHERE NOT EXISTS (SELECT 1 FROM xaero_sync_files f WHERE f.sha256 = b.sha256)",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected())
    }
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_validation() {
        assert!(is_sha256_hex(&"a".repeat(64)));
        assert!(!is_sha256_hex(&"a".repeat(63)));
        assert!(!is_sha256_hex(&"A".repeat(64)));
        assert!(!is_sha256_hex(&"g".repeat(64)));
        assert!(!is_sha256_hex(""));
    }

    // SQLx создаёт отдельную БД и применяет миграции. Для ручного запуска
    // нужен локальный DATABASE_URL с правом CREATE DATABASE (не прод).
    #[sqlx::test]
    #[ignore = "требуется локальный PostgreSQL"]
    async fn postgres_cas_quota_and_gc(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool).await.unwrap();
        for account in ["alice", "bob"] {
            sqlx::query("INSERT INTO accounts (uuid, username, username_lower, password_hash) VALUES ($1, $1, $1, '')")
                .bind(account)
                .execute(&store.pool)
                .await
                .unwrap();
        }
        let path = format!(
            "world-map/{}/null/mw$default/0_0.zip",
            protocol::XAERO_SERVER_WORLD_ID,
        );
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let c = "c".repeat(64);
        use XaeroSyncPut::{Conflict, Stored};

        let put = |account, next, expected, bytes| {
            store.xaero_sync_put_file(account, &path, next, expected, bytes)
        };
        assert_eq!(put("alice", &b, Some(&a), b"new").await.unwrap(), Conflict);
        assert_eq!(put("alice", &a, None, b"old").await.unwrap(), Stored);
        assert_eq!(
            store.xaero_sync_account_blob("bob", &a).await.unwrap(),
            None
        );
        assert_eq!(put("alice", &a, Some(&b), b"old").await.unwrap(), Stored);
        assert_eq!(put("alice", &b, None, b"new").await.unwrap(), Conflict);
        let (b_result, c_result, bob_result, gc) = tokio::join!(
            put("alice", &b, Some(&a), b"new"),
            put("alice", &c, Some(&a), b"newer"),
            put("bob", &a, None, b"old"),
            store.xaero_sync_gc(),
        );
        let (hash, size) = match (b_result.unwrap(), c_result.unwrap()) {
            (Stored, Conflict) => (&b, 3_i64),
            (Conflict, Stored) => (&c, 5_i64),
            other => panic!("CAS: {other:?}"),
        };
        assert_eq!(bob_result.unwrap(), Stored);
        gc.unwrap();
        assert_eq!(
            store.xaero_sync_account_blob("alice", &a).await.unwrap(),
            None
        );
        assert_eq!(
            store.xaero_sync_account_blob("bob", &a).await.unwrap(),
            Some(b"old".to_vec())
        );
        assert_eq!(
            store.xaero_sync_manifest("alice").await.unwrap()[0].sha256,
            *hash
        );
        let usage: (i64, i64) = sqlx::query_as(
            "SELECT file_count, used_bytes FROM xaero_sync_usage WHERE account_uuid = 'alice'",
        )
        .fetch_one(&store.pool)
        .await
        .unwrap();
        assert_eq!(usage, (1, size));
        sqlx::query("UPDATE xaero_sync_usage SET file_count = $1, used_bytes = $2 WHERE account_uuid = 'alice'")
            .bind(MAX_FILES_PER_ACCOUNT)
            .bind(MAX_BYTES_PER_ACCOUNT)
            .execute(&store.pool)
            .await
            .unwrap();
        let second_path = path.replace("0_0.zip", "0_1.zip");
        assert!(matches!(
            store
                .xaero_sync_put_file("alice", &second_path, &a, None, b"old")
                .await,
            Err(StoreError::Quota)
        ));
        assert!(matches!(
            put("alice", &a, Some(hash), b"too long").await,
            Err(StoreError::Quota)
        ));
        assert_eq!(
            put(
                "alice",
                hash,
                None,
                if hash == &b { b"new" } else { b"newer" }
            )
            .await
            .unwrap(),
            Stored
        );
        store.delete_account("bob").await.unwrap();
        let old_exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM xaero_sync_blobs WHERE sha256 = $1)")
                .bind(&a)
                .fetch_one(&store.pool)
                .await
                .unwrap();
        assert!(!old_exists);
        assert!(store
            .xaero_sync_account_blob("alice", hash)
            .await
            .unwrap()
            .is_some());
    }
}
