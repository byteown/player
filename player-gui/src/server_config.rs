use std::{
    fs,
    io::ErrorKind,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::client::{Client, ClientError};

pub const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:8080";

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ServerStatus {
    pub url: String,
    pub locked: bool,
}

#[derive(Deserialize, Serialize)]
struct StoredServer {
    url: String,
}

pub fn normalize_server_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    let loopback = is_loopback(&parsed);
    if !(parsed.scheme() == "https" || (parsed.scheme() == "http" && loopback))
        || parsed.path() != "/"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    Some(parsed.as_str().trim_end_matches('/').to_owned())
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

pub struct ServerManager {
    client: RwLock<Arc<Client>>,
    url: RwLock<String>,
    locked: bool,
    config_path: PathBuf,
    account_db: PathBuf,
}

impl ServerManager {
    pub fn new(config_path: PathBuf, account_db: PathBuf) -> Self {
        let env_url = std::env::var("PLAYER_GUI_SERVER_URL").ok();
        Self::from_parts(env_url.as_deref(), config_path, account_db)
    }

    fn from_parts(env_url: Option<&str>, config_path: PathBuf, account_db: PathBuf) -> Self {
        if let Some(raw) = env_url.map(str::trim).filter(|value| !value.is_empty()) {
            let url = normalize_server_url(raw).expect("Invalid PLAYER_GUI_SERVER_URL");
            let client =
                Client::new(&url, Some(account_db.clone())).expect("Invalid PLAYER_GUI_SERVER_URL");
            return Self {
                client: RwLock::new(Arc::new(client)),
                url: RwLock::new(url),
                locked: true,
                config_path,
                account_db,
            };
        }

        let stored = read_stored_url(&config_path).and_then(|url| {
            Client::new(&url, Some(account_db.clone())).map(|client| (url, client))
        });
        let (url, client) = stored.unwrap_or_else(|| {
            let url = DEFAULT_SERVER_URL.to_owned();
            let client =
                Client::new(&url, Some(account_db.clone())).expect("valid default server url");
            (url, client)
        });

        Self {
            client: RwLock::new(Arc::new(client)),
            url: RwLock::new(url),
            locked: false,
            config_path,
            account_db,
        }
    }

    pub fn client(&self) -> Arc<Client> {
        Arc::clone(
            &self
                .client
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    pub fn status(&self) -> ServerStatus {
        let url = self
            .url
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        ServerStatus {
            url,
            locked: self.locked,
        }
    }

    pub fn set_url(&self, raw: &str) -> Result<ServerStatus, ClientError> {
        if self.locked {
            return Err(ClientError::ServerLocked);
        }
        if self.client().is_signed_in() {
            return Err(ClientError::ServerSignOutRequired);
        }
        let url = normalize_server_url(raw).ok_or(ClientError::InvalidServerUrl)?;
        let client = Client::new(&url, Some(self.account_db.clone()))
            .ok_or(ClientError::InvalidServerUrl)?;
        persist_url(&self.config_path, &url).map_err(|_| ClientError::AccountStorage)?;

        *self
            .client
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(client);
        *self
            .url
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = url.clone();

        Ok(ServerStatus { url, locked: false })
    }

    pub fn check_health(&self, raw: Option<&str>) -> Result<bool, ClientError> {
        let target = match raw {
            Some(value) => normalize_server_url(value).ok_or(ClientError::InvalidServerUrl)?,
            None => self.status().url,
        };
        let parsed = Url::parse(&target).map_err(|_| ClientError::InvalidServerUrl)?;
        let mut config = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(5)))
            .http_status_as_error(false);
        if is_loopback(&parsed) {
            config = config.proxy(None);
        }
        let agent: ureq::Agent = config.build().into();
        let response = agent
            .get(format!("{target}/health"))
            .call()
            .map_err(|_| ClientError::Unavailable)?;
        Ok(response.status().as_u16() == 204)
    }
}

fn read_stored_url(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let stored: StoredServer = serde_json::from_slice(&bytes).ok()?;
    normalize_server_url(&stored.url)
}

fn persist_url(path: &Path, url: &str) -> std::io::Result<()> {
    if url == DEFAULT_SERVER_URL {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let encoded = serde_json::to_vec(&StoredServer {
        url: url.to_owned(),
    })
    .map_err(std::io::Error::other)?;
    fs::write(&tmp, encoded)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_validates_server_urls() {
        assert_eq!(
            normalize_server_url("  https://music.example.com/  ").as_deref(),
            Some("https://music.example.com")
        );
        assert_eq!(
            normalize_server_url("http://127.0.0.1:8080/").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            normalize_server_url("http://localhost:9000").as_deref(),
            Some("http://localhost:9000")
        );
        assert_eq!(
            normalize_server_url("http://[::1]:8080").as_deref(),
            Some("http://[::1]:8080")
        );

        for invalid in [
            "",
            "http://music.example.com",
            "http://192.168.1.10:8080",
            "https://user:pass@music.example.com",
            "https://music.example.com/subpath",
            "https://music.example.com/?a=1",
            "https://music.example.com/#frag",
            "ftp://music.example.com",
        ] {
            assert!(normalize_server_url(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn persists_server_url_and_enforces_env_lock() {
        let dir = std::env::temp_dir().join(format!(
            "player-server-config-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("server.json");
        let account_db = dir.join("account.sqlite3");

        let manager = ServerManager::from_parts(None, config_path.clone(), account_db.clone());
        assert_eq!(
            manager.status(),
            ServerStatus {
                url: DEFAULT_SERVER_URL.to_owned(),
                locked: false
            }
        );

        let updated = manager.set_url("https://music.example.com/").unwrap();
        assert_eq!(updated.url, "https://music.example.com");
        assert!(config_path.is_file());

        let reloaded = ServerManager::from_parts(None, config_path.clone(), account_db.clone());
        assert_eq!(reloaded.status().url, "https://music.example.com");

        assert!(matches!(
            reloaded.set_url("http://music.example.com"),
            Err(ClientError::InvalidServerUrl)
        ));

        let reset = reloaded.set_url(DEFAULT_SERVER_URL).unwrap();
        assert_eq!(reset.url, DEFAULT_SERVER_URL);
        assert!(!config_path.exists());

        let locked = ServerManager::from_parts(
            Some("https://env.example.com/"),
            config_path.clone(),
            account_db,
        );
        assert_eq!(
            locked.status(),
            ServerStatus {
                url: "https://env.example.com".to_owned(),
                locked: true
            }
        );
        assert!(matches!(
            locked.set_url("https://other.example.com"),
            Err(ClientError::ServerLocked)
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
