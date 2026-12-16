use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::http::HeaderMap;

const DEFAULT_MAX_ENTRIES: usize = 10_000;

#[derive(Clone, Copy)]
struct Window {
    started: Instant,
    count: u32,
}

pub struct RateLimiter {
    limit: u32,
    window: Duration,
    max_entries: usize,
    entries: Mutex<HashMap<String, Window>>,
}

impl RateLimiter {
    pub fn new(limit: u32, window: Duration) -> Self {
        Self::with_capacity(limit, window, DEFAULT_MAX_ENTRIES)
    }

    pub fn with_capacity(limit: u32, window: Duration, max_entries: usize) -> Self {
        Self {
            limit: limit.max(1),
            window,
            max_entries: max_entries.max(1),
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn check_and_record(&self, key: &str) -> Result<(), u64> {
        self.check_and_record_at(key, Instant::now())
    }

    pub fn check_and_record_at(&self, key: &str, now: Instant) -> Result<(), u64> {
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = map.get_mut(key) {
            let elapsed = now.saturating_duration_since(entry.started);
            if elapsed >= self.window {
                *entry = Window {
                    started: now,
                    count: 1,
                };
                return Ok(());
            }
            if entry.count >= self.limit {
                return Err(retry_after_secs(self.window.saturating_sub(elapsed)));
            }
            entry.count += 1;
            return Ok(());
        }

        evict_if_full(&mut map, self.max_entries, self.window, now);
        map.insert(
            key.to_owned(),
            Window {
                started: now,
                count: 1,
            },
        );
        Ok(())
    }
}

pub struct FailureTracker {
    limit: u32,
    window: Duration,
    max_entries: usize,
    entries: Mutex<HashMap<String, Window>>,
}

impl FailureTracker {
    pub fn new(limit: u32, window: Duration) -> Self {
        Self::with_capacity(limit, window, DEFAULT_MAX_ENTRIES)
    }

    pub fn with_capacity(limit: u32, window: Duration, max_entries: usize) -> Self {
        Self {
            limit: limit.max(1),
            window,
            max_entries: max_entries.max(1),
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn check(&self, key: &str) -> Result<(), u64> {
        self.check_at(key, Instant::now())
    }

    pub fn check_at(&self, key: &str, now: Instant) -> Result<(), u64> {
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(&entry) = map.get(key) {
            let elapsed = now.saturating_duration_since(entry.started);
            if elapsed >= self.window {
                map.remove(key);
                return Ok(());
            }
            if entry.count >= self.limit {
                return Err(retry_after_secs(self.window.saturating_sub(elapsed)));
            }
        }
        Ok(())
    }

    pub fn record_failure(&self, key: &str) {
        self.record_failure_at(key, Instant::now());
    }

    pub fn record_failure_at(&self, key: &str, now: Instant) {
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = map.get_mut(key) {
            let elapsed = now.saturating_duration_since(entry.started);
            if elapsed >= self.window {
                *entry = Window {
                    started: now,
                    count: 1,
                };
            } else {
                entry.count = entry.count.saturating_add(1);
            }
            return;
        }
        evict_if_full(&mut map, self.max_entries, self.window, now);
        map.insert(
            key.to_owned(),
            Window {
                started: now,
                count: 1,
            },
        );
    }

    pub fn clear(&self, key: &str) {
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.remove(key);
    }
}

pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>, trust_proxy: bool) -> String {
    if trust_proxy
        && let Some(ip) = headers
            .get("x-real-ip")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<IpAddr>().ok())
    {
        return ip.to_string();
    }
    peer.map_or_else(|| "127.0.0.1".to_owned(), |addr| addr.ip().to_string())
}

fn evict_if_full(
    map: &mut HashMap<String, Window>,
    max_entries: usize,
    window: Duration,
    now: Instant,
) {
    if map.len() < max_entries {
        return;
    }
    map.retain(|_, entry| now.saturating_duration_since(entry.started) < window);
    if map.len() >= max_entries
        && let Some(oldest_key) = map
            .iter()
            .min_by_key(|(_, entry)| entry.started)
            .map(|(key, _)| key.clone())
    {
        map.remove(&oldest_key);
    }
}

fn retry_after_secs(remaining: Duration) -> u64 {
    let secs = remaining.as_secs();
    if remaining.subsec_nanos() > 0 {
        secs.saturating_add(1)
    } else {
        secs.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_blocks_until_window_expires_and_evicts_oldest() {
        let start = Instant::now();
        let limiter = RateLimiter::with_capacity(2, Duration::from_secs(60), 2);
        assert!(limiter.check_and_record_at("ip1", start).is_ok());
        assert!(
            limiter
                .check_and_record_at("ip1", start + Duration::from_secs(1))
                .is_ok()
        );
        let retry = limiter
            .check_and_record_at("ip1", start + Duration::from_secs(10))
            .unwrap_err();
        assert_eq!(retry, 50);

        assert!(
            limiter
                .check_and_record_at("ip2", start + Duration::from_secs(20))
                .is_ok()
        );
        assert!(
            limiter
                .check_and_record_at("ip3", start + Duration::from_secs(30))
                .is_ok()
        );
        assert_eq!(limiter.entries.lock().unwrap().len(), 2);
        assert!(!limiter.entries.lock().unwrap().contains_key("ip1"));

        assert!(
            limiter
                .check_and_record_at("ip2", start + Duration::from_secs(85))
                .is_ok()
        );
    }

    #[test]
    fn failure_tracker_locks_out_and_clears() {
        let start = Instant::now();
        let tracker = FailureTracker::with_capacity(2, Duration::from_secs(300), 2);
        assert!(tracker.check_at("alice", start).is_ok());
        tracker.record_failure_at("alice", start);
        assert!(
            tracker
                .check_at("alice", start + Duration::from_secs(1))
                .is_ok()
        );
        tracker.record_failure_at("alice", start + Duration::from_secs(2));
        let retry = tracker
            .check_at("alice", start + Duration::from_secs(100))
            .unwrap_err();
        assert_eq!(retry, 200);
        tracker.clear("alice");
        assert!(
            tracker
                .check_at("alice", start + Duration::from_secs(101))
                .is_ok()
        );
    }

    #[test]
    fn client_ip_respects_trust_proxy_and_validates_ip() {
        let mut headers = HeaderMap::new();
        headers.insert("x-real-ip", "203.0.113.9".parse().unwrap());
        let peer: SocketAddr = "127.0.0.1:43210".parse().unwrap();

        assert_eq!(client_ip(&headers, Some(peer), false), "127.0.0.1");
        assert_eq!(client_ip(&headers, Some(peer), true), "203.0.113.9");

        headers.insert("x-real-ip", "not-an-ip; spoofed".parse().unwrap());
        assert_eq!(client_ip(&headers, Some(peer), true), "127.0.0.1");
    }
}
