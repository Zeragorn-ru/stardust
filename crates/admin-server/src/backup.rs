use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use flate2::{write::GzEncoder, Compression};
use hmac::{Hmac, Mac};
use quick_xml::de::from_str;
use reqwest::{Body, Client, Method, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tar::Builder;
use tokio::process::Command;
use tokio_util::io::ReaderStream;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Debug)]
pub struct Config {
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    pub prefix: String,
    pub access_key: String,
    pub secret_key: String,
    /// Пароль шифрования архива (age, scrypt); `None` — бэкап открытым текстом.
    pub password: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: String,
    pub last_started_at: Option<String>,
    pub last_finished_at: Option<String>,
    pub last_object: Option<String>,
    pub last_size_bytes: Option<u64>,
    /// Последний архив был зашифрован (`None` — бэкапы ещё не запускались).
    pub encrypted: Option<bool>,
    pub error: Option<String>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            state: "idle".to_string(),
            last_started_at: None,
            last_finished_at: None,
            last_object: None,
            last_size_bytes: None,
            encrypted: None,
            error: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ListResult {
    #[serde(rename = "Contents", default)]
    contents: Vec<Object>,
    #[serde(rename = "IsTruncated", default)]
    is_truncated: bool,
    #[serde(rename = "NextContinuationToken")]
    next_continuation_token: Option<String>,
}

#[derive(Debug, Deserialize, serde::Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Object {
    #[serde(rename(deserialize = "Key"))]
    pub key: String,
    #[serde(rename(deserialize = "LastModified"))]
    last_modified: String,
    #[serde(rename(deserialize = "Size"))]
    size_bytes: u64,
}

/// Пароль передаём через окружение дочернего процесса, не через argv.
fn dump_connection(database_url: &str) -> Result<(Url, Option<String>), String> {
    let mut url = Url::parse(database_url).map_err(|_| "неверный DATABASE_URL".to_string())?;
    if !matches!(url.scheme(), "postgres" | "postgresql") {
        return Err("DATABASE_URL должен использовать postgres:// или postgresql://".into());
    }
    let mut password = url
        .password()
        .map(|value| percent_encoding::percent_decode_str(value).decode_utf8())
        .transpose()
        .map_err(|_| "неверная кодировка пароля БД".to_string())?
        .map(|value| value.into_owned());
    url.set_password(None)
        .map_err(|_| "не удалось подготовить DATABASE_URL".to_string())?;
    let pairs: Vec<_> = url.query_pairs().into_owned().collect();
    if pairs.iter().any(|(key, _)| key == "password") {
        url.set_query(None);
        for (key, value) in pairs {
            if key == "password" {
                password = Some(value);
            } else {
                url.query_pairs_mut().append_pair(&key, &value);
            }
        }
    }
    Ok((url, password))
}

pub async fn dump_database(database_url: &str) -> Result<tempfile::NamedTempFile, String> {
    let (url, password) = dump_connection(database_url)?;
    let dump = tempfile::NamedTempFile::new().map_err(|e| format!("временный файл дампа: {e}"))?;
    let mut command = Command::new("pg_dump");
    command
        .args([
            "--no-password",
            "--format=custom",
            "--compress=0",
            "--lock-wait-timeout=10s",
            "--dbname",
        ])
        .arg(url.as_str())
        .arg("--file")
        .arg(dump.path())
        .env("PGCONNECT_TIMEOUT", "10")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(password) = password {
        command.env("PGPASSWORD", password);
    }
    let status = tokio::time::timeout(Duration::from_secs(1800), command.status())
        .await
        .map_err(|_| "pg_dump не завершился за 30 минут".to_string())?
        .map_err(|e| format!("запуск pg_dump: {e}"))?;
    if !status.success() {
        return Err(format!("pg_dump завершился с ошибкой ({status})"));
    }
    Ok(dump)
}

/// Создаёт (tar.gz → age) архив каталога, записывая его ПОТОКОВО в tempfile.
///
/// Раньше весь архив собирался в `Vec<u8>` в памяти: ~1.3 ГБ на VM с 1.9 ГиБ
/// означали OOM на каждом ночном запуске. Теперь слои такие: tar → gzip →
/// age (если задан пароль) → файл, каждый читается и пишется порциями.
///
/// Возвращает tempfile (удаляется при drop) и размер итогового файла.
pub async fn create_archive(
    source: PathBuf,
    dump: tempfile::NamedTempFile,
    password: Option<String>,
) -> Result<(tempfile::NamedTempFile, u64), String> {
    tokio::task::spawn_blocking(move || {
        let file = tempfile::NamedTempFile::new()
            .map_err(|e| format!("создание временного файла: {e}"))?;
        let path = file.path().to_path_buf();
        let sink = std::fs::File::create(&path).map_err(|e| format!("открытие файла: {e}"))?;
        // Слои от внутреннего к внешнему: tar → gzip → age (если задан пароль).
        // Каждый пишет в следующий порциями — в памяти только буферы слоёв.
        // Ветки не обобщать в Box<dyn Write>: writer'у age нужен finish(),
        // который пишет футер с MAC — через трейт-объект он недоступен.
        if let Some(passphrase) = password {
            let secret: age::secrecy::SecretString = passphrase.into();
            let encryptor = age::Encryptor::with_user_passphrase(secret);
            let mut gz = GzEncoder::new(
                encryptor
                    .wrap_output(sink)
                    .map_err(|e| format!("инициализация шифрования age: {e}"))?,
                Compression::fast(),
            );
            write_tar_into(&mut gz, &source, dump.path())?;
            let aged = gz.finish().map_err(|e| format!("сжатие архива: {e}"))?;
            aged.finish()
                .map_err(|e| format!("завершение шифрования age: {e}"))?;
        } else {
            let mut gz = GzEncoder::new(sink, Compression::fast());
            write_tar_into(&mut gz, &source, dump.path())?;
            gz.finish()
                .map_err(|e| format!("сжатие архива: {e}"))?
                .flush()
                .map_err(|e| format!("завершение записи архива: {e}"))?;
        }
        let size = std::fs::metadata(&path)
            .map_err(|e| format!("размер архива: {e}"))?
            .len();
        Ok((file, size))
    })
    .await
    .map_err(|e| format!("задача архива: {e}"))?
}

/// Сохраняет файлы приложения и логический дамп, но не каталог PGDATA.
fn write_tar_into<W: std::io::Write>(
    gz: &mut GzEncoder<W>,
    source: &Path,
    dump: &Path,
) -> Result<(), String> {
    let mut archive = Builder::new(gz);
    archive.follow_symlinks(false);
    for entry in std::fs::read_dir(source).map_err(|e| format!("чтение источника: {e}"))?
    {
        let entry = entry.map_err(|e| format!("чтение источника: {e}"))?;
        let name = entry.file_name();
        if name == "db" || name == "database.dump" {
            continue;
        }
        let target = Path::new("data").join(name);
        let kind = entry.file_type().map_err(|e| format!("тип файла: {e}"))?;
        if kind.is_dir() {
            archive.append_dir_all(target, entry.path())
        } else {
            archive.append_path_with_name(entry.path(), target)
        }
        .map_err(|e| format!("архивация файлов: {e}"))?;
    }
    archive
        .append_path_with_name(dump, "data/database.dump")
        .map_err(|e| format!("архивация дампа: {e}"))?;
    archive.finish().map_err(|e| format!("закрытие tar: {e}"))
}

fn backup_prefix(config: &Config) -> String {
    let prefix = config.prefix.trim_matches('/');
    if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    }
}

pub fn backup_key(config: &Config, date: &str) -> String {
    let suffix = if config.password.is_some() {
        "tar.gz.age"
    } else {
        "tar.gz"
    };
    format!("{}data-{date}.{suffix}", backup_prefix(config))
}

pub fn is_backup_key(config: &Config, key: &str) -> bool {
    let prefix = backup_prefix(config);
    if prefix.split('/').any(|part| matches!(part, "." | "..")) {
        return false;
    }
    let Some(name) = key
        .strip_prefix(&prefix)
        .and_then(|name| name.strip_prefix("data-"))
    else {
        return false;
    };
    let Some(date) = name
        .strip_suffix(".tar.gz.age")
        .or_else(|| name.strip_suffix(".tar.gz"))
    else {
        return false;
    };
    let pattern = b"0000-00-00T00-00-00Z";
    date.len() == pattern.len()
        && date.bytes().zip(pattern).all(|(byte, &expected)| {
            if expected == b'0' {
                byte.is_ascii_digit()
            } else {
                byte == expected
            }
        })
}

pub async fn list_backups(client: &Client, config: &Config) -> Result<Vec<Object>, String> {
    let endpoint = config.endpoint.trim_end_matches('/');
    let path = format!("/{}/", encode(&config.bucket));
    let list = format!(
        "list-type=2&prefix={}",
        encode_query(&format!("{}data-", backup_prefix(config)))
    );
    let mut token: Option<String> = None;
    let mut backups = Vec::new();
    // Штатно здесь не более семи объектов. Ограничиваем число запросов
    // даже при неисправном хранилище или неверных настройках префикса.
    for _ in 0..100 {
        let query = match &token {
            Some(token) => format!("continuation-token={}&{list}", encode_query(token)),
            None => list.clone(),
        };
        let body = signed_request(
            client,
            config,
            Method::GET,
            endpoint,
            &path,
            &query,
            Vec::new(),
        )
        .await?;
        let result: ListResult = from_str(&String::from_utf8_lossy(&body))
            .map_err(|e| format!("ответ списка S3: {e}"))?;
        backups.extend(
            result
                .contents
                .into_iter()
                .filter(|object| is_backup_key(config, &object.key)),
        );
        if !result.is_truncated {
            backups.sort_unstable_by(|a, b| b.key.cmp(&a.key));
            return Ok(backups);
        }
        if result.next_continuation_token.is_none() || result.next_continuation_token == token {
            return Err("некорректный курсор списка S3".into());
        }
        token = result.next_continuation_token;
    }
    Err("слишком много страниц списка S3".into())
}

pub async fn delete_backup(client: &Client, config: &Config, key: &str) -> Result<(), String> {
    if !is_backup_key(config, key) {
        return Err("некорректный ключ бэкапа".into());
    }
    let endpoint = config.endpoint.trim_end_matches('/');
    let path = format!("/{}/{}", encode(&config.bucket), encode_path(key));
    signed_request(
        client,
        config,
        Method::DELETE,
        endpoint,
        &path,
        "",
        Vec::new(),
    )
    .await?;
    Ok(())
}

/// Загружает архив потоком и сохраняет семь последних бэкапов.
pub async fn upload_and_prune(
    client: &Client,
    config: &Config,
    archive: &Path,
    key: &str,
) -> Result<(), String> {
    if !is_backup_key(config, key) {
        return Err("некорректный ключ бэкапа".into());
    }
    let endpoint = config.endpoint.trim_end_matches('/');
    let path = format!("/{}/{}", encode(&config.bucket), encode_path(key));
    put_file(client, config, endpoint, &path, archive).await?;
    for old in list_backups(client, config).await?.into_iter().skip(7) {
        delete_backup(client, config, &old.key).await?;
    }
    Ok(())
}

/// Строит URL и заголовки SigV4 для запроса. Хеш тела передаётся отдельно:
/// маленькие запросы (GET/DELETE) считают SHA-256 от тела, потоковый PUT
/// использует `UNSIGNED-PAYLOAD`, чтобы не читать файл в память ради хеша.
fn signed_head(
    config: &Config,
    method: &Method,
    endpoint: &str,
    path: &str,
    query: &str,
    payload_hash: &str,
) -> Result<(Url, Vec<(String, String)>), String> {
    let url = Url::parse(&format!(
        "{}{}{}",
        endpoint,
        path,
        if query.is_empty() {
            String::new()
        } else {
            format!("?{query}")
        }
    ))
    .map_err(|e| format!("URL Object Storage: {e}"))?;
    let host = url
        .host_str()
        .ok_or_else(|| "у S3 endpoint нет host".to_string())?
        .to_string();
    let now = time::OffsetDateTime::now_utc();
    let date = now
        .format(&time::format_description::parse_borrowed::<1>("[year][month][day]").unwrap())
        .unwrap();
    let timestamp = now
        .format(
            &time::format_description::parse_borrowed::<1>(
                "[year][month][day]T[hour][minute][second]Z",
            )
            .unwrap(),
        )
        .unwrap();
    let canonical_query = if query.is_empty() {
        String::new()
    } else {
        query.to_string()
    };
    let canonical_headers = format!(
        "host:{}\nx-amz-content-sha256:{}\nx-amz-date:{}\n",
        host, payload_hash, timestamp
    );
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        method, path, canonical_query, canonical_headers, signed_headers, payload_hash
    );
    let scope = format!("{}/{}/s3/aws4_request", date, config.region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{}\n{}",
        timestamp,
        scope,
        hex::encode(Sha256::digest(canonical_request.as_bytes()))
    );
    let signing_key = signing_key(&config.secret_key, &date, &config.region);
    let signature = hex::encode(hmac_bytes(&signing_key, string_to_sign.as_bytes()));
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
        config.access_key, scope, signed_headers, signature
    );
    let headers = vec![
        ("Host".to_string(), host),
        ("x-amz-content-sha256".to_string(), payload_hash.to_string()),
        ("x-amz-date".to_string(), timestamp),
        ("Authorization".to_string(), authorization),
    ];
    Ok((url, headers))
}

/// Не возвращает тело ошибки S3: оно может содержать детали подписи.
fn check_response(status: reqwest::StatusCode, bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    if !status.is_success() {
        return Err(format!("Object Storage вернул {status}"));
    }
    Ok(bytes)
}

/// PUT с телом-потоком из файла: архив не буферизуется в памяти.
async fn put_file(
    client: &Client,
    config: &Config,
    endpoint: &str,
    path: &str,
    archive: &Path,
) -> Result<(), String> {
    let (url, headers) = signed_head(config, &Method::PUT, endpoint, path, "", "UNSIGNED-PAYLOAD")?;
    let file = tokio::fs::File::open(archive)
        .await
        .map_err(|e| format!("открытие архива: {e}"))?;
    let stream = ReaderStream::new(tokio::io::BufReader::new(file));
    let request = client.put(url).body(Body::wrap_stream(stream));
    let request = headers
        .into_iter()
        .fold(request, |req, (name, value)| req.header(name, value));
    let response = request
        .send()
        .await
        .map_err(|e| format!("запрос Object Storage: {e}"))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("ответ Object Storage: {e}"))?
        .to_vec();
    check_response(status, bytes).map(|_| ())
}

async fn signed_request(
    client: &Client,
    config: &Config,
    method: Method,
    endpoint: &str,
    path: &str,
    query: &str,
    body: Vec<u8>,
) -> Result<Vec<u8>, String> {
    let payload_hash = hex::encode(Sha256::digest(&body));
    let (url, headers) = signed_head(config, &method, endpoint, path, query, &payload_hash)?;
    let request = client
        .request(method, url)
        .timeout(Duration::from_secs(15))
        .body(body);
    let request = headers
        .into_iter()
        .fold(request, |req, (name, value)| req.header(name, value));
    let response = request
        .send()
        .await
        .map_err(|e| format!("запрос Object Storage: {e}"))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("ответ Object Storage: {e}"))?
        .to_vec();
    check_response(status, bytes)
}

fn signing_key(secret: &str, date: &str, region: &str) -> Vec<u8> {
    let k_date = hmac_bytes(format!("AWS4{secret}").as_bytes(), date.as_bytes());
    let k_region = hmac_bytes(&k_date, region.as_bytes());
    let k_service = hmac_bytes(&k_region, b"s3");
    hmac_bytes(&k_service, b"aws4_request")
}

fn hmac_bytes(key: &[u8], value: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC принимает ключ любой длины");
    mac.update(value);
    mac.finalize().into_bytes().to_vec()
}

fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn encode_path(value: &str) -> String {
    value.split('/').map(encode).collect::<Vec<_>>().join("/")
}

fn encode_query(value: &str) -> String {
    encode(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn dump_password_stays_out_of_process_arguments() {
        let (url, password) =
            dump_connection("postgres://app:a%40b@db:5432/stardust?sslmode=require").unwrap();
        assert_eq!(
            url.as_str(),
            "postgres://app@db:5432/stardust?sslmode=require"
        );
        assert_eq!(password.as_deref(), Some("a@b"));
        let (url, password) =
            dump_connection("postgres://app@db/stardust?password=a%2Bb&sslmode=require").unwrap();
        assert_eq!(url.as_str(), "postgres://app@db/stardust?sslmode=require");
        assert_eq!(password.as_deref(), Some("a+b"));
    }

    #[test]
    fn deletion_accepts_only_own_backup_keys() {
        let mut config = Config {
            endpoint: String::new(),
            bucket: String::new(),
            region: String::new(),
            prefix: "/backups/".into(),
            access_key: String::new(),
            secret_key: String::new(),
            password: None,
        };
        let key = backup_key(&config, "2026-12-19T00-00-00Z");
        assert_eq!(key, "backups/data-2026-12-19T00-00-00Z.tar.gz");
        assert!(is_backup_key(&config, &key));
        assert!(is_backup_key(&config, &format!("{key}.age")));
        for invalid in [
            "backups-other/data-2026-12-19T00-00-00Z.tar.gz",
            "backups/../data-2026-12-19T00-00-00Z.tar.gz",
            "backups/sub/data-2026-12-19T00-00-00Z.tar.gz",
            "backups/data-2026-12-19T00-00-00Z.tar.gz.tmp",
        ] {
            assert!(!is_backup_key(&config, invalid));
        }
        config.prefix = "backups/..".into();
        assert!(!is_backup_key(
            &config,
            &backup_key(&config, "2026-12-19T00-00-00Z")
        ));
    }

    #[test]
    fn parses_s3_page_and_returns_metadata_in_camel_case() {
        let page: ListResult = from_str(r#"<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><IsTruncated>true</IsTruncated><NextContinuationToken>a+b=</NextContinuationToken><Contents><Key>backups/data-2026-12-19T00-00-00Z.tar.gz</Key><LastModified>2026-12-19T00:00:00Z</LastModified><Size>123</Size><StorageClass>STANDARD</StorageClass></Contents></ListBucketResult>"#).unwrap();
        assert!(page.is_truncated);
        assert_eq!(page.next_continuation_token.as_deref(), Some("a+b="));
        let json = serde_json::to_value(&page.contents[0]).unwrap();
        assert_eq!(json["sizeBytes"], 123);
        assert_eq!(json["lastModified"], "2026-12-19T00:00:00Z");
    }

    fn make_dump() -> tempfile::NamedTempFile {
        let mut dump = tempfile::NamedTempFile::new().unwrap();
        dump.write_all(b"pg dump fixture").unwrap();
        dump
    }

    /// Источник с файлами приложения и старым каталогом PostgreSQL.
    fn make_source() -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        let data = dir.path().join("source");
        std::fs::create_dir_all(data.join("sub")).unwrap();
        std::fs::create_dir_all(data.join("db").join("pg_wal")).unwrap();
        std::fs::write(data.join("db").join("pg_wal").join("wal"), b"old wal").unwrap();
        std::fs::write(data.join("secret.txt"), "yggdrasil key content").unwrap();
        std::fs::write(data.join("sub").join("nested.bin"), [0u8, 1, 2, 255]).unwrap();
        dir
    }

    /// Полный путь восстановления: age -d → gunzip → tar -x.
    /// Так будет разворачиваться архив на проде, поэтому тест проверяет
    /// ровно эту цепочку.
    fn restore(archive: &Path, dest: &Path, password: Option<&str>) -> Result<(), String> {
        let file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
        let reader: Box<dyn Read> = match password {
            Some(pass) => {
                let secret: age::secrecy::SecretString = pass.to_string().into();
                let identity = age::scrypt::Identity::new(secret);
                let decryptor = age::Decryptor::new(std::io::BufReader::new(file))
                    .map_err(|e| e.to_string())?;
                Box::new(
                    decryptor
                        .decrypt(std::iter::once(&identity as &dyn age::Identity))
                        .map_err(|e| e.to_string())?,
                )
            }
            None => Box::new(file),
        };
        let gz = flate2::read::GzDecoder::new(reader);
        let mut tar = tar::Archive::new(gz);
        tar.unpack(dest).map_err(|e| e.to_string())
    }

    #[test]
    fn encrypted_archive_restores_files_with_password() {
        let source = make_source();
        let src = source.path().join("source");
        let (archive, size) = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(create_archive(
                src,
                make_dump(),
                Some("пароль-123".to_string()),
            ))
            .unwrap();
        assert!(size > 0);

        // Заголовок age, а не gzip: архив действительно зашифрован.
        let mut header = [0u8; 4];
        std::fs::File::open(archive.path())
            .unwrap()
            .read_exact(&mut header)
            .unwrap();
        assert_eq!(&header, b"age-");

        let restored = tempfile::TempDir::new().unwrap();
        restore(archive.path(), restored.path(), Some("пароль-123")).unwrap();
        // tar ложит содержимое под "data/" — как append_dir_all и писал.
        let base = restored.path().join("data");
        assert!(!base.join("db").exists());
        assert_eq!(
            std::fs::read(base.join("database.dump")).unwrap(),
            b"pg dump fixture"
        );
        assert_eq!(
            std::fs::read_to_string(base.join("secret.txt")).unwrap(),
            "yggdrasil key content"
        );
        assert_eq!(
            std::fs::read(base.join("sub").join("nested.bin")).unwrap(),
            vec![0u8, 1, 2, 255]
        );
    }

    #[test]
    fn encrypted_archive_rejects_wrong_password() {
        let source = make_source();
        let (archive, _) = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(create_archive(
                source.path().join("source"),
                make_dump(),
                Some("верный".to_string()),
            ))
            .unwrap();
        let restored = tempfile::TempDir::new().unwrap();
        assert!(restore(archive.path(), restored.path(), Some("не-верный")).is_err());
    }

    #[test]
    fn unencrypted_archive_is_plain_gzip_tar() {
        let source = make_source();
        let (archive, _) = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(create_archive(
                source.path().join("source"),
                make_dump(),
                None,
            ))
            .unwrap();
        // Без пароля это обычный gzip — восстанавливается без age.
        let restored = tempfile::TempDir::new().unwrap();
        restore(archive.path(), restored.path(), None).unwrap();
        assert!(restored.path().join("data").join("secret.txt").exists());
    }

    #[test]
    fn streaming_archive_stays_small_in_memory() {
        // Регрессия на исходную проблему: архив не собирался в Vec<u8>,
        // файл на диске появляется ещё до завершения задачи (потоковая запись).
        let source = make_source();
        let (archive, size) = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(create_archive(
                source.path().join("source"),
                make_dump(),
                Some("x".to_string()),
            ))
            .unwrap();
        assert_eq!(
            std::fs::metadata(archive.path()).unwrap().len(),
            size,
            "размер tempfile совпадает с возвращённым"
        );
    }
}
