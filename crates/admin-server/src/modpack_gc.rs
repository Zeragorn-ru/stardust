use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::Shared;

const INTERVAL: Duration = Duration::from_secs(60 * 60);
const MIN_AGE: Duration = Duration::from_secs(24 * 60 * 60);

pub fn spawn(state: Shared) {
    // SIGHUP запускает разовый проход без отсрочки для свежих файлов.
    // Обработчик регистрируется до запуска HTTP-сервера.
    #[cfg(unix)]
    let mut manual = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .expect("обработчик SIGHUP для очистки хранилища");

    tokio::spawn(async move {
        let start = tokio::time::Instant::now() + INTERVAL;
        let mut tick = tokio::time::interval_at(start, INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            #[cfg(unix)]
            let min_age = tokio::select! {
                _ = tick.tick() => MIN_AGE,
                _ = manual.recv() => Duration::ZERO,
            };
            #[cfg(not(unix))]
            let min_age = {
                tick.tick().await;
                MIN_AGE
            };
            let result = async {
                let _guard = state.modpack_gc_lock.write().await;
                let keys = state.store.referenced_build_storage_keys().await?;
                let result = sweep(&state.modpack_dir, keys.into_iter().collect(), min_age).await?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(result)
            }
            .await;
            match result {
                Ok((files, bytes)) if files > 0 || min_age.is_zero() => {
                    tracing::info!(files, bytes, "[modpack-gc] очистка завершена");
                }
                Ok(_) => {}
                Err(error) => tracing::warn!("[modpack-gc] очистка не завершена: {error}"),
            }
        }
    });
}

fn is_blob_name(name: &str) -> bool {
    name.len() == 40
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

async fn sweep(
    dir: &Path,
    referenced: HashSet<String>,
    min_age: Duration,
) -> io::Result<(u64, u64)> {
    let mut entries = tokio::fs::read_dir(dir).await?;
    let now = SystemTime::now();
    let (mut files, mut bytes) = (0, 0);
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !is_blob_name(name) || referenced.contains(name) || !entry.file_type().await?.is_file() {
            continue;
        }
        let meta = entry.metadata().await?;
        if !min_age.is_zero() && now.duration_since(meta.modified()?).unwrap_or_default() < min_age
        {
            continue;
        }
        match tokio::fs::remove_file(entry.path()).await {
            Ok(()) => {
                files += 1;
                bytes += meta.len();
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!("[modpack-gc] не удалось удалить {name}: {e}"),
        }
    }
    Ok((files, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sweep_keeps_referenced_fresh_and_non_blob_files() {
        let dir = tempfile::tempdir().unwrap();
        let live = "a".repeat(40);
        let orphan = "b".repeat(40);
        for name in [&live, &orphan, "known_hosts.json"] {
            std::fs::write(dir.path().join(name), b"abc").unwrap();
        }
        let folder = dir.path().join("c".repeat(40));
        std::fs::create_dir(&folder).unwrap();
        let refs = HashSet::from([live.clone()]);
        assert_eq!(
            sweep(dir.path(), refs.clone(), MIN_AGE).await.unwrap(),
            (0, 0)
        );
        assert_eq!(
            sweep(dir.path(), refs, Duration::ZERO).await.unwrap(),
            (1, 3)
        );
        assert!(dir.path().join(live).is_file());
        assert!(dir.path().join("known_hosts.json").is_file());
        assert!(folder.is_dir());
        assert!(!dir.path().join(orphan).exists());
    }
}
