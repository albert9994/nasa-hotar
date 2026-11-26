//! Small in-memory sliding-window rate limiter (per client key, e.g. IP).

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct RateLimiter {
    limit: usize,
    window: Duration,
    hits: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl RateLimiter {
    pub fn new(limit: usize, window: Duration) -> Self {
        Self {
            limit,
            window,
            hits: Mutex::default(),
        }
    }

    /// 20 requests per hour.
    pub fn per_hour(limit: usize) -> Self {
        Self::new(limit, Duration::from_secs(3600))
    }

    /// Undoes the most recent hit of `key` (the call it reserved failed, so it must not count against the quota).
    pub fn refund(&self, key: &str) {
        if let Ok(mut map) = self.hits.lock() {
            if let Some(q) = map.get_mut(key) {
                q.pop_back();
            }
        }
    }

    /// Records a hit without checking the limit (a call that is part of an already admitted request, e.g. the judge).
    pub fn charge(&self, key: &str) {
        if let Ok(mut map) = self.hits.lock() {
            map.entry(key.to_string())
                .or_default()
                .push_back(Instant::now());
        }
    }

    /// Records a hit. `Err(retry_after_secs)` when the key is over its limit.
    pub fn check(&self, key: &str) -> Result<(), u64> {
        let now = Instant::now();
        let Ok(mut map) = self.hits.lock() else {
            return Ok(());
        };
        if map.len() > 10_000 {
            map.retain(|_, q| {
                q.back()
                    .is_some_and(|t| now.duration_since(*t) < self.window)
            });
        }
        let q = map.entry(key.to_string()).or_default();
        while q
            .front()
            .is_some_and(|t| now.duration_since(*t) >= self.window)
        {
            q.pop_front();
        }
        if q.len() >= self.limit {
            let wait = q.front().map_or(self.window, |t| {
                self.window.saturating_sub(now.duration_since(*t))
            });
            return Err(wait.as_secs().max(1));
        }
        q.push_back(now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_after_limit_per_key() {
        let r = RateLimiter::per_hour(2);
        assert!(r.check("a").is_ok());
        assert!(r.check("a").is_ok());
        assert!(r.check("a").is_err());
        assert!(r.check("b").is_ok());
    }

    #[test]
    fn refund_and_charge_adjust_the_quota() {
        let r = RateLimiter::per_hour(1);
        assert!(r.check("a").is_ok());
        r.refund("a");
        assert!(r.check("a").is_ok(), "a failed call is not charged");
        r.refund("zzz"); // unknown key: no-op
        r.charge("b");
        assert!(r.check("b").is_err(), "an extra call counts");
    }
}
