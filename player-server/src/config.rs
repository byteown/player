use std::{env, net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail, ensure};

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub db_path: PathBuf,
    pub addr: SocketAddr,
    pub trust_proxy: bool,
    pub auth_rate_per_min: u32,
    pub api_rate_per_min: u32,
    pub login_failure_limit: u32,
    pub login_failure_window_secs: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            db_path: PathBuf::from("player-server.sqlite3"),
            addr: "127.0.0.1:8080".parse().expect("valid default socket addr"),
            trust_proxy: false,
            auth_rate_per_min: 20,
            api_rate_per_min: 300,
            login_failure_limit: 10,
            login_failure_window_secs: 900,
        }
    }
}

impl ServerConfig {
    pub fn db_path_from_env() -> PathBuf {
        env::var_os("PLAYER_SERVER_DB")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("player-server.sqlite3"))
    }

    pub fn from_env() -> Result<Self> {
        let mut config = Self {
            db_path: Self::db_path_from_env(),
            ..Self::default()
        };

        if let Some(raw_addr) = env_non_empty("PLAYER_SERVER_ADDR")? {
            let addr: SocketAddr = raw_addr.parse().context("Invalid PLAYER_SERVER_ADDR")?;
            ensure!(addr.ip().is_loopback(), "Use a loopback listen address");
            config.addr = addr;
        }

        if let Some(raw_trust) = env_non_empty("PLAYER_SERVER_TRUST_PROXY")? {
            config.trust_proxy = parse_bool(&raw_trust, "PLAYER_SERVER_TRUST_PROXY")?;
        }

        if let Some(raw_auth_rate) = env_non_empty("PLAYER_SERVER_AUTH_RATE_PER_MIN")? {
            config.auth_rate_per_min =
                parse_u32_range(&raw_auth_rate, "PLAYER_SERVER_AUTH_RATE_PER_MIN", 1, 10_000)?;
        }

        if let Some(raw_api_rate) = env_non_empty("PLAYER_SERVER_API_RATE_PER_MIN")? {
            config.api_rate_per_min =
                parse_u32_range(&raw_api_rate, "PLAYER_SERVER_API_RATE_PER_MIN", 1, 100_000)?;
        }

        if let Some(raw_failures) = env_non_empty("PLAYER_SERVER_LOGIN_FAILURE_LIMIT")? {
            config.login_failure_limit =
                parse_u32_range(&raw_failures, "PLAYER_SERVER_LOGIN_FAILURE_LIMIT", 1, 1_000)?;
        }

        if let Some(raw_window) = env_non_empty("PLAYER_SERVER_LOGIN_FAILURE_WINDOW_SECS")? {
            config.login_failure_window_secs = parse_u64_range(
                &raw_window,
                "PLAYER_SERVER_LOGIN_FAILURE_WINDOW_SECS",
                1,
                86_400,
            )?;
        }

        Ok(config)
    }

    pub fn login_failure_window(&self) -> Duration {
        Duration::from_secs(self.login_failure_window_secs)
    }
}

fn env_non_empty(name: &str) -> Result<Option<String>> {
    match env::var(name) {
        Ok(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => bail!("{name} must be valid UTF-8"),
    }
}

fn parse_bool(raw: &str, name: &str) -> Result<bool> {
    if raw == "1" || raw.eq_ignore_ascii_case("true") {
        Ok(true)
    } else if raw == "0" || raw.eq_ignore_ascii_case("false") {
        Ok(false)
    } else {
        bail!("{name} must be one of 1, 0, true, false");
    }
}

fn parse_u32_range(raw: &str, name: &str, min: u32, max: u32) -> Result<u32> {
    let parsed: u32 = raw.parse().with_context(|| format!("Invalid {name}"))?;
    ensure!(
        (min..=max).contains(&parsed),
        "{name} must be between {min} and {max}"
    );
    Ok(parsed)
}

fn parse_u64_range(raw: &str, name: &str, min: u64, max: u64) -> Result<u64> {
    let parsed: u64 = raw.parse().with_context(|| format!("Invalid {name}"))?;
    ensure!(
        (min..=max).contains(&parsed),
        "{name} must be between {min} and {max}"
    );
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_parsers_enforce_bounds() {
        let default = ServerConfig::default();
        assert_eq!(default.db_path, PathBuf::from("player-server.sqlite3"));
        assert_eq!(default.addr.to_string(), "127.0.0.1:8080");
        assert!(!default.trust_proxy);
        assert_eq!(default.auth_rate_per_min, 20);
        assert_eq!(default.api_rate_per_min, 300);
        assert_eq!(default.login_failure_limit, 10);
        assert_eq!(default.login_failure_window_secs, 900);

        assert!(parse_bool("1", "FLAG").unwrap());
        assert!(parse_bool("TRUE", "FLAG").unwrap());
        assert!(!parse_bool("0", "FLAG").unwrap());
        assert!(!parse_bool("False", "FLAG").unwrap());
        assert!(parse_bool("yes", "FLAG").is_err());

        assert_eq!(parse_u32_range("20", "RATE", 1, 100).unwrap(), 20);
        assert!(parse_u32_range("0", "RATE", 1, 100).is_err());
        assert!(parse_u32_range("101", "RATE", 1, 100).is_err());
        assert!(parse_u64_range("86401", "WIN", 1, 86_400).is_err());

        let non_loopback: SocketAddr = "0.0.0.0:8080".parse().unwrap();
        assert!(!non_loopback.ip().is_loopback());
        let ipv6_loopback: SocketAddr = "[::1]:8080".parse().unwrap();
        assert!(ipv6_loopback.ip().is_loopback());
    }
}
