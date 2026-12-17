use player_library::Service;
use player_services::CredentialStore;
use serde::{Deserialize, Serialize};

use crate::{client::ClientError, session_vault::SessionVault};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppCredentials {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub env_locked: bool,
}

#[derive(Deserialize, Serialize)]
struct StoredCredentials {
    client_id: String,
    client_secret: Option<String>,
}

pub fn mask_client_id(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    if chars.len() >= 12 {
        let head: String = chars[..4].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}…{tail}")
    } else {
        "***".to_owned()
    }
}

pub fn validate_credentials(
    service: Service,
    client_id: &str,
    client_secret: Option<&str>,
) -> Result<(String, Option<String>), ClientError> {
    let id = client_id.trim();
    let secret = client_secret.map(str::trim).filter(|s| !s.is_empty());
    match service {
        Service::Spotify => {
            if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(ClientError::SpotifyConfiguration);
            }
            Ok((id.to_owned(), None))
        }
        Service::YandexMusic => {
            if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(ClientError::YandexConfiguration);
            }
            if let Some(value) = secret
                && !valid_secret(value)
            {
                return Err(ClientError::YandexConfiguration);
            }
            Ok((id.to_owned(), secret.map(str::to_owned)))
        }
        Service::YouTube => Err(ClientError::InvalidTrack),
    }
}

pub fn load_credentials(
    service: Service,
    base_url: &str,
    login: &str,
) -> Result<Option<AppCredentials>, ClientError> {
    if let Some(env_creds) = env_credentials(service)? {
        return Ok(Some(env_creds));
    }
    let vault = SessionVault::new(&vault_scope(service, base_url, login));
    load_from_store(service, &vault)
}

pub fn save_credentials(
    service: Service,
    base_url: &str,
    login: &str,
    client_id: &str,
    client_secret: Option<&str>,
) -> Result<AppCredentials, ClientError> {
    if is_env_locked(service) {
        return Err(ClientError::ProviderConfigLocked);
    }
    let vault = SessionVault::new(&vault_scope(service, base_url, login));
    save_to_store(service, &vault, client_id, client_secret)
}

pub fn clear_credentials(service: Service, base_url: &str, login: &str) -> Result<(), ClientError> {
    if is_env_locked(service) {
        return Err(ClientError::ProviderConfigLocked);
    }
    let vault = SessionVault::new(&vault_scope(service, base_url, login));
    clear_in_store(&vault)
}

pub fn is_env_locked_for(service: Service) -> bool {
    is_env_locked_with(service, read_env)
}

fn is_env_locked(service: Service) -> bool {
    is_env_locked_for(service)
}

fn is_env_locked_with(service: Service, get_env: impl Fn(&str) -> Option<String>) -> bool {
    match service {
        Service::Spotify => get_env("PLAYER_SPOTIFY_CLIENT_ID").is_some(),
        Service::YandexMusic => get_env("PLAYER_YANDEX_CLIENT_ID").is_some(),
        Service::YouTube => false,
    }
}

fn env_credentials(service: Service) -> Result<Option<AppCredentials>, ClientError> {
    env_credentials_with(service, read_env)
}

fn env_credentials_with(
    service: Service,
    get_env: impl Fn(&str) -> Option<String>,
) -> Result<Option<AppCredentials>, ClientError> {
    let (raw_id, raw_secret) = match service {
        Service::Spotify => match get_env("PLAYER_SPOTIFY_CLIENT_ID") {
            Some(id) => (id, None),
            None => return Ok(None),
        },
        Service::YandexMusic => match get_env("PLAYER_YANDEX_CLIENT_ID") {
            Some(id) => (id, get_env("PLAYER_YANDEX_CLIENT_SECRET")),
            None => return Ok(None),
        },
        Service::YouTube => return Err(ClientError::InvalidTrack),
    };
    let (client_id, client_secret) = validate_credentials(service, &raw_id, raw_secret.as_deref())?;
    Ok(Some(AppCredentials {
        client_id,
        client_secret,
        env_locked: true,
    }))
}

fn read_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn vault_scope(service: Service, base_url: &str, login: &str) -> String {
    format!("provider-app/{}/{base_url}/{login}", service.as_str())
}

fn load_from_store(
    service: Service,
    store: &dyn CredentialStore,
) -> Result<Option<AppCredentials>, ClientError> {
    let Some(mut bytes) = store.load().map_err(|_| ClientError::SessionStorage)? else {
        return Ok(None);
    };
    let parsed: StoredCredentials = serde_json::from_slice(&bytes).map_err(|_| {
        bytes.fill(0);
        ClientError::SessionStorage
    })?;
    bytes.fill(0);
    let (client_id, client_secret) =
        validate_credentials(service, &parsed.client_id, parsed.client_secret.as_deref())?;
    Ok(Some(AppCredentials {
        client_id,
        client_secret,
        env_locked: false,
    }))
}

fn save_to_store(
    service: Service,
    store: &dyn CredentialStore,
    client_id: &str,
    client_secret: Option<&str>,
) -> Result<AppCredentials, ClientError> {
    let (client_id, client_secret) = validate_credentials(service, client_id, client_secret)?;
    let payload = StoredCredentials {
        client_id: client_id.clone(),
        client_secret: client_secret.clone(),
    };
    let mut bytes = serde_json::to_vec(&payload).map_err(|_| ClientError::Unexpected)?;
    let stored = store.store(&mut bytes);
    bytes.fill(0);
    stored.map_err(|_| ClientError::SessionStorage)?;
    Ok(AppCredentials {
        client_id,
        client_secret,
        env_locked: false,
    })
}

fn clear_in_store(store: &dyn CredentialStore) -> Result<(), ClientError> {
    store.clear().map_err(|_| ClientError::SessionStorage)
}

fn valid_secret(secret: &str) -> bool {
    (1..=512).contains(&secret.len()) && secret.bytes().all(|b| b.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct MemoryStore(Mutex<Option<Vec<u8>>>);

    impl CredentialStore for MemoryStore {
        fn load(&self) -> std::io::Result<Option<Vec<u8>>> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn store(&self, payload: &mut [u8]) -> std::io::Result<()> {
            *self.0.lock().unwrap() = Some(payload.to_vec());
            Ok(())
        }
        fn clear(&self) -> std::io::Result<()> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[test]
    fn validates_and_masks_provider_credentials() {
        let hex32 = "0123456789abcdef0123456789abcdef";
        assert_eq!(mask_client_id(hex32), "0123…cdef");
        assert_eq!(mask_client_id("short"), "***");

        assert_eq!(
            validate_credentials(Service::Spotify, &format!(" {hex32} "), Some("ignored")).unwrap(),
            (hex32.to_owned(), None)
        );
        assert!(matches!(
            validate_credentials(Service::Spotify, "bad", None),
            Err(ClientError::SpotifyConfiguration)
        ));

        assert_eq!(
            validate_credentials(Service::YandexMusic, hex32, None).unwrap(),
            (hex32.to_owned(), None)
        );
        assert_eq!(
            validate_credentials(Service::YandexMusic, hex32, Some("secret123")).unwrap(),
            (hex32.to_owned(), Some("secret123".to_owned()))
        );
        assert!(matches!(
            validate_credentials(Service::YandexMusic, hex32, Some("bad secret")),
            Err(ClientError::YandexConfiguration)
        ));
    }

    #[test]
    fn stores_loads_clears_and_respects_env_precedence() {
        let store = MemoryStore::default();
        let yandex_id = "abcdef0123456789abcdef0123456789";
        assert!(
            load_from_store(Service::YandexMusic, &store)
                .unwrap()
                .is_none()
        );

        let saved =
            save_to_store(Service::YandexMusic, &store, yandex_id, Some("top-secret")).unwrap();
        assert!(!saved.env_locked);
        assert_eq!(
            load_from_store(Service::YandexMusic, &store).unwrap(),
            Some(saved)
        );

        clear_in_store(&store).unwrap();
        assert!(
            load_from_store(Service::YandexMusic, &store)
                .unwrap()
                .is_none()
        );

        let env_only = env_credentials_with(Service::Spotify, |key| {
            (key == "PLAYER_SPOTIFY_CLIENT_ID")
                .then(|| "abcdef0123456789abcdef0123456789".to_owned())
        })
        .unwrap()
        .unwrap();
        assert!(env_only.env_locked);
        assert!(is_env_locked_with(Service::YandexMusic, |key| {
            (key == "PLAYER_YANDEX_CLIENT_ID").then(|| yandex_id.to_owned())
        }));
    }
}
