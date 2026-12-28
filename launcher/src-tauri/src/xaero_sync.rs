//! Инкрементальная синхронизация файлов Xaero. Общая ревизия (хеш)
//! хранится локально: порядок правок не зависит от часов устройств.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::{stream::FuturesUnordered, StreamExt};
use protocol::{
    valid_xaero_sync_path, XaeroSyncFile, XAERO_SERVER_WORLD_ID, XAERO_SYNC_MAX_FILE_BYTES,
};
use serde::{Deserialize, Serialize};

use crate::{backend, progress::Progress, sha256::compute_sha256_buf};

const STATE_PATH: &str = ".stardust-xaero-sync.json";
const BEFORE_GAME_BUDGET: Duration = Duration::from_secs(35);
const AFTER_GAME_BUDGET: Duration = Duration::from_secs(45);
const CONCURRENCY: usize = 16;

#[derive(Deserialize, Serialize)]
struct SyncState {
    owner: uuid::Uuid,
    #[serde(default)]
    shared: bool,
    #[serde(default)]
    base: HashMap<String, String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Skip,
    Remember,
    Upload,
    Download { backup: bool },
}

fn decide(local: Option<&str>, remote: Option<&str>, base: Option<&str>, pull: bool) -> Action {
    match (local, remote) {
        (Some(local), Some(remote)) if local == remote => Action::Remember,
        (Some(_), None) if base.is_none() => Action::Upload,
        (Some(local), Some(remote)) if Some(remote) == base && Some(local) != base => {
            Action::Upload
        }
        (_, Some(_)) if !pull => Action::Skip,
        (None, Some(_)) => Action::Download { backup: false },
        (Some(local), Some(_)) => Action::Download {
            backup: Some(local) != base,
        },
        _ => Action::Skip,
    }
}

/// Не синхронизируем игровой каталог, если новый лаунчер видел в нём
/// больше одного аккаунта: файлы Xaero внутри одного инстанса общие.
fn account_state(
    game_dir: &Path,
    account: &str,
    enabled: bool,
) -> Result<Option<SyncState>, String> {
    let file = game_dir.join(STATE_PATH);
    let account = uuid::Uuid::parse_str(account).map_err(|_| "Некорректный ID аккаунта")?;
    let mut state = match fs::symlink_metadata(&file) {
        Ok(meta) if !is_link(&meta) && meta.is_file() => {
            serde_json::from_slice::<SyncState>(&fs::read(file).map_err(io_error)?)
                .map_err(|e| format!("Не удалось прочитать состояние Xaero: {e}"))?
        }
        Ok(_) => return Err("Небезопасный путь файла состояния Xaero".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let state = SyncState {
                owner: account,
                shared: false,
                base: HashMap::new(),
            };
            save_state(game_dir, &state)?;
            state
        }
        Err(e) => return Err(io_error(e)),
    };
    if state.owner != account && !state.shared {
        state.shared = true;
        save_state(game_dir, &state)?;
    }
    if state.shared {
        tracing::warn!(
            "[xaero] синхронизация отключена: игровой каталог используется несколькими аккаунтами"
        );
    }
    Ok((enabled && !state.shared).then_some(state))
}

/// До старта подтягиваем изменения и досылаем то, что не ушло после
/// прошлого выхода (например, лаунчер тогда был закрыт).
pub async fn before_game(
    http: &reqwest::Client,
    token: &str,
    account: &str,
    game_dir: &Path,
    enabled: bool,
    progress: &Progress,
) -> Result<(), String> {
    let Some(state) = account_state(game_dir, account, enabled)? else {
        return Ok(());
    };
    let mut run = Box::pin(sync(http, token, game_dir, state, Some(progress)));
    let mut poll = tokio::time::interval(Duration::from_millis(200));
    let timeout = tokio::time::sleep(BEFORE_GAME_BUDGET);
    tokio::pin!(timeout);
    loop {
        tokio::select! {
            result = &mut run => return result,
            _ = poll.tick() => crate::cancel::check()?,
            _ = &mut timeout => return Err("Продолжим синхронизацию Xaero при следующем запуске".into()),
        }
    }
}

pub async fn after_game(
    http: &reqwest::Client,
    token: &str,
    account: &str,
    game_dir: &Path,
) -> Result<(), String> {
    let Some(state) = account_state(game_dir, account, true)? else {
        return Ok(());
    };
    tokio::time::timeout(AFTER_GAME_BUDGET, sync(http, token, game_dir, state, None))
        .await
        .map_err(|_| "Продолжим синхронизацию Xaero при следующем запуске".to_owned())?
}

async fn sync(
    http: &reqwest::Client,
    token: &str,
    game_dir: &Path,
    mut state: SyncState,
    progress: Option<&Progress>,
) -> Result<(), String> {
    let Some(manifest) = backend::fetch_xaero_manifest(http, token).await? else {
        return Ok(());
    };
    let mut remote = HashMap::with_capacity(manifest.files.len());
    for entry in manifest.files {
        if !valid_xaero_sync_path(&entry.path)
            || entry.size > XAERO_SYNC_MAX_FILE_BYTES as u64
            || entry.sha256.len() != 64
            || !entry
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("Манифест Xaero содержит недопустимый файл".into());
        }
        if remote.insert(entry.path.clone(), entry).is_some() {
            return Err("Манифест Xaero содержит дубликаты".into());
        }
    }
    let root = game_dir.join("xaero");
    let scan_root = root.clone();
    let local = tokio::task::spawn_blocking(move || scan(&scan_root))
        .await
        .map_err(|e| e.to_string())??;
    let paths: BTreeSet<_> = local.keys().chain(remote.keys()).collect();
    let mut jobs = Vec::new();
    let mut remaining = false;
    let mut dirty = false;
    for path in paths {
        let local = local.get(path);
        let remote = remote.get(path);
        let action = decide(
            local.map(String::as_str),
            remote.map(|e| e.sha256.as_str()),
            state.base.get(path).map(String::as_str),
            progress.is_some(),
        );
        match action {
            Action::Remember => {
                let sha = &remote.expect("совпадающий файл").sha256;
                if state.base.get(path) != Some(sha) {
                    state.base.insert(path.clone(), sha.clone());
                    dirty = true;
                }
            }
            Action::Skip => {
                remaining |=
                    local.is_some() && remote.is_some() && local != remote.map(|e| &e.sha256);
            }
            _ => jobs.push((path, local, remote, action)),
        }
    }
    // Метки идут первыми даже при первом переносе тысяч регионов.
    jobs.sort_by_key(|(path, ..)| !path.starts_with("minimap/"));
    let total = jobs.len();
    let mut done = 0;
    let mut error = None;
    // Контрольные точки не дают таймауту/отмене отбросить уже перенесённые файлы.
    let mut checkpoint = Instant::now();
    let mut jobs = jobs.into_iter();
    let mut pending = FuturesUnordered::new();
    let root = &root;
    loop {
        while error.is_none() && pending.len() < CONCURRENCY {
            let Some((path, local, remote, action)) = jobs.next() else {
                break;
            };
            pending.push(async move {
                (
                    path,
                    transfer(http, token, root, path, local, remote, &action).await,
                )
            });
        }
        let Some((path, result)) = pending.next().await else {
            break;
        };
        match result {
            Ok(Some(sha)) => {
                state.base.insert(path.clone(), sha);
                dirty = true;
            }
            Ok(None) => remaining = true,
            Err(e) if error.is_none() => error = Some(e),
            Err(_) => {}
        }
        done += 1;
        if checkpoint.elapsed() >= Duration::from_millis(500) || done == total {
            if dirty {
                save_state(game_dir, &state)?;
                dirty = false;
            }
            if let Some(progress) = progress {
                progress.set_label(
                    "checking",
                    format!("Карта и метки Xaero: {done} из {total}"),
                );
                progress.set_stage_fraction(done as f64 / total as f64);
            }
            checkpoint = Instant::now();
        }
    }
    if dirty {
        save_state(game_dir, &state)?;
    }
    if let Some(error) = error {
        return Err(error);
    }
    if remaining {
        tracing::info!("[xaero] несведённые изменения проверим при следующем запуске");
    }
    Ok(())
}

async fn transfer(
    http: &reqwest::Client,
    token: &str,
    root: &Path,
    path: &str,
    local: Option<&String>,
    remote: Option<&XaeroSyncFile>,
    action: &Action,
) -> Result<Option<String>, String> {
    match action {
        Action::Upload => {
            let sha = local.expect("локальный файл");
            let bytes = read_bounded(&safe_path(root, path, false, false).map_err(io_error)?)
                .map_err(io_error)?;
            if compute_sha256_buf(&bytes) != *sha {
                return Ok(None);
            }
            let expected = remote.map(|e| e.sha256.as_str());
            backend::upload_xaero_file(http, token, sha, path, expected, bytes)
                .await
                .map(|accepted| accepted.then(|| sha.clone()))
        }
        Action::Download { backup } => {
            let remote = remote.expect("серверный файл");
            let bytes =
                backend::download_xaero_file(http, token, &remote.sha256, remote.size as usize)
                    .await?;
            if bytes.len() as u64 != remote.size || compute_sha256_buf(&bytes) != remote.sha256 {
                return Err("Размер или хеш скачанного файла Xaero не совпадает".into());
            }
            let dest = safe_path(root, path, false, true).map_err(io_error)?;
            let old = match read_bounded(&dest) {
                Ok(bytes) if local.is_some_and(|sha| *sha == compute_sha256_buf(&bytes)) => {
                    Some(bytes)
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound && local.is_none() => None,
                _ => return Ok(None), // Файл поменялся после сканирования.
            };
            if let (true, Some(old), Some(sha)) = (backup, old, local) {
                let backups = root.with_file_name(".stardust-xaero-conflicts");
                let backup =
                    safe_path(&backups, &format!("{sha}/{path}"), false, true).map_err(io_error)?;
                write_atomic(&backup, &old).map_err(io_error)?;
                tracing::warn!(
                    "[xaero] конфликт: локальная копия сохранена в {}",
                    backup.display()
                );
            }
            write_atomic(&dest, &bytes).map_err(io_error)?;
            Ok(Some(remote.sha256.clone()))
        }
        _ => unreachable!("передача не требуется"),
    }
}

fn scan(root: &Path) -> Result<HashMap<String, String>, String> {
    let mut files = HashMap::new();
    for kind in ["minimap", "world-map"] {
        let path = format!("{kind}/{XAERO_SERVER_WORLD_ID}");
        match safe_path(root, &path, true, false).and_then(|dir| scan_dir(&dir, &path, &mut files))
        {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(e)),
        }
    }
    Ok(files)
}

fn scan_dir(dir: &Path, prefix: &str, files: &mut HashMap<String, String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        if name.starts_with('.') || matches!(name.as_str(), "cache" | "cache_1") {
            continue;
        }
        let path = format!("{prefix}/{name}");
        let meta = fs::symlink_metadata(entry.path())?;
        if is_link(&meta) {
            continue;
        }
        if meta.is_dir() && path.split('/').count() < 7 {
            scan_dir(&entry.path(), &path, files)?;
        } else if meta.is_file()
            && valid_xaero_sync_path(&path)
            && meta.len() <= XAERO_SYNC_MAX_FILE_BYTES as u64
        {
            let bytes = read_bounded(&entry.path())?;
            files.insert(path, compute_sha256_buf(&bytes));
        }
    }
    Ok(())
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT, включая junction.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

/// Проверяем все компоненты под игровым каталогом, включая корень Xaero.
fn safe_path(root: &Path, relative: &str, directory: bool, create: bool) -> io::Result<PathBuf> {
    fn check(path: &Path, directory: bool, create: bool) -> io::Result<()> {
        match fs::symlink_metadata(path) {
            Ok(meta)
                if !is_link(&meta)
                    && (if directory {
                        meta.is_dir()
                    } else {
                        meta.is_file()
                    }) =>
            {
                Ok(())
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ссылка или неверный тип файла Xaero",
            )),
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                if directory {
                    match fs::create_dir(path) {
                        Ok(()) => Ok(()),
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                            check(path, true, false)
                        }
                        Err(e) => Err(e),
                    }
                } else {
                    Ok(())
                }
            }
            Err(e) => Err(e),
        }
    }
    check(root, true, create)?;
    let mut path = root.to_owned();
    let mut components = relative.split('/').peekable();
    while let Some(component) = components.next() {
        // Относительные пути уже прошли общий валидатор или собраны из констант.
        debug_assert!(!matches!(component, "" | "." | ".."));
        path.push(component);
        check(&path, directory || components.peek().is_some(), create)?;
    }
    Ok(path)
}

fn read_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(XAERO_SYNC_MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > XAERO_SYNC_MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "файл Xaero слишком большой",
        ));
    }
    Ok(bytes)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_file_name(format!(".xaero-sync-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)?;
    let result = file.write_all(bytes);
    drop(file);
    let result = result.and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn save_state(game_dir: &Path, state: &SyncState) -> Result<(), String> {
    let bytes = serde_json::to_vec(state).map_err(|e| e.to_string())?;
    write_atomic(&game_dir.join(STATE_PATH), &bytes).map_err(io_error)
}

fn io_error(error: io::Error) -> String {
    format!("Не удалось прочитать или записать данные Xaero: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("stardust-xaero-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn shared_game_directory_is_not_synced() {
        let dir = TestDir::new();
        let first = uuid::Uuid::new_v4().to_string();
        let second = uuid::Uuid::new_v4().to_string();
        // Даже запуск с выключенным тумблером помечает владельца каталога.
        assert!(account_state(&dir.0, &first, false).unwrap().is_none());
        assert!(account_state(&dir.0, &first, true).unwrap().is_some());
        assert!(account_state(&dir.0, &second, true).unwrap().is_none());
        assert!(account_state(&dir.0, &first, true).unwrap().is_none());
    }

    #[test]
    fn scans_only_server_files_and_skips_cache() {
        let dir = TestDir::new();
        let map = format!("world-map/{XAERO_SERVER_WORLD_ID}");
        let valid = format!("{map}/null/mw$default/caves/-1/0_0.zip");
        for path in [
            valid.as_str(),
            &format!("{map}/null/mw$default/cache/0_0.zip"),
            "world-map/Multiplayer_other.net/null/mw$default/0_0.zip",
        ] {
            write_atomic(&safe_path(&dir.0, path, false, true).unwrap(), b"map").unwrap();
        }
        assert_eq!(
            scan(&dir.0).unwrap(),
            HashMap::from([(valid, compute_sha256_buf(b"map"))])
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinked_dimensions() {
        let dir = TestDir::new();
        let other = TestDir::new();
        let server = dir.0.join("world-map").join(XAERO_SERVER_WORLD_ID);
        fs::create_dir_all(&server).unwrap();
        std::os::unix::fs::symlink(&other.0, server.join("null")).unwrap();
        let path = format!("world-map/{XAERO_SERVER_WORLD_ID}/null/mw$default/0_0.zip");
        assert!(safe_path(&dir.0, &path, false, true).is_err());
        assert!(scan(&dir.0).unwrap().is_empty());
    }

    #[test]
    fn reconciles_with_common_revision_without_clock() {
        assert_eq!(
            decide(Some("b"), Some("a"), Some("a"), true),
            Action::Upload
        );
        assert_eq!(
            decide(Some("a"), Some("b"), Some("a"), true),
            Action::Download { backup: false }
        );
        assert_eq!(
            decide(Some("b"), Some("c"), Some("a"), true),
            Action::Download { backup: true }
        );
        assert_eq!(
            decide(Some("b"), Some("c"), None, true),
            Action::Download { backup: true }
        );
        assert_eq!(decide(Some("b"), Some("c"), Some("a"), false), Action::Skip);
        assert_eq!(
            decide(None, Some("a"), Some("a"), true),
            Action::Download { backup: false }
        );
        assert_eq!(decide(Some("a"), None, None, true), Action::Upload);
        assert_eq!(decide(Some("a"), None, Some("a"), true), Action::Skip);
        assert_eq!(decide(Some("a"), Some("a"), None, true), Action::Remember);
    }
}
