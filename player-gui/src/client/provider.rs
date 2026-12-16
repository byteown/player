use super::{Client, ClientError, SavedSession, validate_status};
use crate::provider_config::{AppCredentials, mask_client_id};
use player_library::{ConnectionInfo, sync::ProviderImport};
use player_services::{Accounts, Catalog, Error, SyncLimits, read_all_likes};
use serde::Serialize;

#[derive(Serialize)]
pub struct ConnectionStatus {
    pub configured: bool,
    pub connected: bool,
    pub account: Option<ConnectionInfo>,
    pub env_locked: bool,
    pub client_id_hint: Option<String>,
    pub has_secret: bool,
}

impl ConnectionStatus {
    pub(super) fn unconfigured(env_locked: bool) -> Self {
        Self {
            configured: false,
            connected: false,
            account: None,
            env_locked,
            client_id_hint: None,
            has_secret: false,
        }
    }
}
impl Client {
    pub(super) fn provider_status(
        &self,
        session: &SavedSession,
        adapter: &mut dyn Accounts,
        creds: &AppCredentials,
        provider_error: fn(Error) -> ClientError,
    ) -> Result<ConnectionStatus, ClientError> {
        let local = adapter
            .restore()
            .or_else(|error| {
                if error == Error::AuthorizationRequired {
                    Ok(None)
                } else {
                    Err(error)
                }
            })
            .map_err(provider_error)?;
        let library: player_library::Library = self.read_snapshot("v2/likes", &session.token)?;
        let synced = library
            .connections
            .into_iter()
            .find(|info| info.service == Accounts::service(adapter));
        let connected = local.is_some();
        let account = match (local, synced) {
            (Some(local), Some(synced)) if local.account_id == synced.account_id => Some(synced),
            (local, synced) => local.or(synced),
        };
        Ok(ConnectionStatus {
            configured: true,
            connected,
            account,
            env_locked: creds.env_locked,
            client_id_hint: Some(mask_client_id(&creds.client_id)),
            has_secret: creds.client_secret.is_some(),
        })
    }
    pub(super) fn import_provider(
        &self,
        session: &SavedSession,
        adapter: &mut (impl Accounts + Catalog),
        provider_error: fn(Error) -> ClientError,
        conflict: ClientError,
    ) -> Result<(), ClientError> {
        adapter
            .restore()
            .map_err(provider_error)?
            .ok_or(provider_error(Error::AuthorizationRequired))?;
        let before = self.read_sync_snapshot(&session.token)?;
        let snapshot = read_all_likes(adapter as &mut dyn Catalog, SyncLimits::default())
            .map_err(provider_error)?;
        let body = ProviderImport {
            base_revision: before.library.revision,
            connection: snapshot.connection,
            tracks: snapshot.tracks,
        };
        let response = self
            .agent
            .put(self.endpoint("v2/imports"))
            .header("Authorization", format!("Bearer {}", session.token))
            .send_json(&body)
            .map_err(|_| ClientError::Unavailable)?;
        let status = response.status().as_u16();
        if status == 409 {
            return Err(conflict);
        }
        validate_status(status)
    }
    pub(super) fn disconnect_provider(
        &self,
        session: &SavedSession,
        adapter: &mut dyn Accounts,
        provider_error: fn(Error) -> ClientError,
    ) -> Result<(), ClientError> {
        let response = self
            .agent
            .delete(self.endpoint(&format!("v2/imports/{}", adapter.service().as_str())))
            .header("Authorization", format!("Bearer {}", session.token))
            .call()
            .map_err(|_| ClientError::Unavailable)?;
        validate_status(response.status().as_u16())?;
        adapter.disconnect().map_err(provider_error)
    }
}
