//! The provider request broker.
//!
//! Every model call goes through one broker per provider instance. A worker
//! never calls a provider directly.
//!
//! Two mechanisms, for two different failures:
//!
//! - A semaphore of one serializes admission per instance. Without it, several
//!   workers each see spare capacity and fire at once, the provider answers with
//!   synchronized 429 responses, and the whole key pool enters quarantine
//!   together.
//! - A token bucket paces the calls to the rate that the instance claims to
//!   allow. The bucket is the local authority; a 429 from the provider adjusts
//!   it, and it quarantines one key rather than the pool.
//!
//! A queue bound turns a stampede into a fast failure instead of an unbounded
//! wait. A caller that would wait longer than the bound gets [`AerieError::Busy`]
//! and can decide to use another instance or another model.

// The provider client in Phase 3 is the caller. Until it lands, the tests are the
// only caller, so the module allows dead code as a whole rather than pretending
// it is reachable.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use aerie_core::{AerieError, Result};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// One provider instance: a provider, a key, and the limits it allows.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct InstanceKey {
    /// The provider name, for example `openai` or `neuralwatt`.
    pub provider: String,
    /// The stored key identifier, never the key itself.
    pub key_id: String,
}

impl InstanceKey {
    /// Creates a key.
    #[must_use]
    pub fn new(provider: &str, key_id: &str) -> Self {
        Self {
            provider: provider.to_owned(),
            key_id: key_id.to_owned(),
        }
    }
}

/// The pacing rules for one instance.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pace {
    /// Requests per second that the instance allows.
    pub rate_per_sec: u64,
    /// How many calls may start back to back.
    pub burst: u32,
    /// How long a caller may wait for its turn before the broker reports busy.
    pub queue_timeout: Duration,
}

impl Default for Pace {
    /// A conservative default: one request per second, a burst of two, and a
    /// five second wait. A provider that allows more is configured with more.
    fn default() -> Self {
        Self {
            rate_per_sec: 1,
            burst: 2,
            queue_timeout: Duration::from_secs(5),
        }
    }
}

impl Pace {
    /// Checks the values.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] for a zero rate, a zero burst, or a zero
    /// timeout, because each of them turns the broker into a permanent refusal.
    pub fn validate(&self) -> Result<()> {
        if self.rate_per_sec == 0 {
            return Err(AerieError::Config(
                "the provider rate must be at least one request per second".to_owned(),
            ));
        }
        if self.burst == 0 {
            return Err(AerieError::Config(
                "the provider burst must be at least one".to_owned(),
            ));
        }
        if self.queue_timeout.is_zero() {
            return Err(AerieError::Config(
                "the provider queue timeout must be positive".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

#[derive(Debug)]
struct Slot {
    gate: Arc<Semaphore>,
    /// The pace is per instance and fixed at construction, so the bucket can
    /// take it by value.
    pace: Pace,
    bucket: Mutex<Bucket>,
    /// True while the instance is quarantined after a 429.
    quarantined_until: Mutex<Option<Instant>>,
}

impl Slot {
    fn new(pace: Pace) -> Self {
        Self {
            gate: Arc::new(Semaphore::new(1)),
            pace,
            bucket: Mutex::new(Bucket {
                tokens: f64::from(pace.burst),
                last: Instant::now(),
            }),
            quarantined_until: Mutex::new(None),
        }
    }

    /// Takes one token, waiting for the bucket to refill.
    fn take_token(&self, deadline: Instant) -> Result<()> {
        loop {
            let wait = {
                let mut bucket = self
                    .bucket
                    .lock()
                    .map_err(|_| AerieError::Internal("token bucket lock".to_owned()))?;
                let now = Instant::now();
                let elapsed = now.saturating_duration_since(bucket.last);
                bucket.tokens = (bucket.tokens
                    + elapsed.as_secs_f64() * self.pace.rate_per_sec as f64)
                    .min(f64::from(self.pace.burst));
                bucket.last = now;
                if bucket.tokens >= 1.0 {
                    bucket.tokens -= 1.0;
                    return Ok(());
                }
                let needed = (1.0 - bucket.tokens) / self.pace.rate_per_sec as f64;
                Duration::from_secs_f64(needed)
            };
            if Instant::now() + wait > deadline {
                return Err(AerieError::Busy(format!(
                    "the provider queue is longer than {} ms",
                    self.pace.queue_timeout.as_millis()
                )));
            }
            std::thread::sleep(wait.min(Duration::from_millis(50)));
        }
    }

    fn quarantine_left(&self) -> Option<Duration> {
        let guard = self.quarantined_until.lock().ok()?;
        let until = (*guard)?;
        let now = Instant::now();
        if until > now {
            Some(until.saturating_duration_since(now))
        } else {
            None
        }
    }
}

/// How many provider calls a process has in flight, shared by every broker.
///
/// The serving hub's broker and the background workers' brokers are separate objects, but they call
/// the same providers in the same process. This counter is what "the provider is idle" means: no
/// call is running anywhere in this process. It is process-local on purpose — a second hub process
/// is not a provider call *this* hub can see or pace.
#[derive(Clone, Debug, Default)]
pub struct Activity {
    in_flight: Arc<AtomicUsize>,
}

impl Activity {
    /// Creates a counter no other broker shares, for a test that needs its own.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the process-wide counter every default broker shares.
    #[must_use]
    pub fn shared() -> Self {
        static SHARED: OnceLock<Activity> = OnceLock::new();
        SHARED.get_or_init(Activity::new).clone()
    }

    /// Returns how many calls are in flight.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::Relaxed)
    }

    /// True when no call is in flight.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.in_flight() == 0
    }

    fn begin(&self) {
        self.in_flight.fetch_add(1, Ordering::Relaxed);
    }

    fn end(&self) {
        self.in_flight.fetch_sub(1, Ordering::Relaxed);
    }

    /// Marks one call in flight for a test that cannot start a real provider call.
    #[cfg(test)]
    pub(crate) fn occupy_for_test(&self) {
        self.begin();
    }
}

/// The broker for every instance.
#[derive(Debug)]
pub struct Broker {
    slots: Mutex<HashMap<InstanceKey, Arc<Slot>>>,
    activity: Activity,
}

impl Default for Broker {
    fn default() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            activity: Activity::shared(),
        }
    }
}

/// One admitted call. Dropping it releases the instance.
#[derive(Debug)]
pub struct Permit {
    _permit: OwnedSemaphorePermit,
    activity: Activity,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.activity.end();
    }
}

impl Broker {
    /// Creates an empty broker that reports activity in the process-wide counter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty broker attached to `activity`, for a test that needs isolation.
    #[must_use]
    pub fn with_activity(activity: Activity) -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            activity,
        }
    }

    /// Returns true when no provider call is in flight through any default broker in this process.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.activity.is_idle()
    }

    /// Returns the slot for an instance, creating it with `pace`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Internal`] when the lock is poisoned.
    fn slot(&self, key: &InstanceKey, pace: Pace) -> Result<Arc<Slot>> {
        let mut slots = self
            .slots
            .lock()
            .map_err(|_| AerieError::Internal("broker lock".to_owned()))?;
        Ok(Arc::clone(
            slots
                .entry(key.clone())
                .or_insert_with(|| Arc::new(Slot::new(pace))),
        ))
    }

    /// Waits for admission to one instance.
    ///
    /// The wait is bounded by [`Pace::queue_timeout`]. A quarantined instance
    /// refuses immediately, because waiting for a quarantine to decay is worse
    /// than telling the caller to choose another instance.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Busy`] when the queue is longer than the bound or the
    /// instance is quarantined.
    pub async fn admit(&self, key: &InstanceKey, pace: Pace) -> Result<Permit> {
        pace.validate()?;
        let slot = self.slot(key, pace)?;
        if let Some(left) = slot.quarantine_left() {
            return Err(AerieError::Busy(format!(
                "{} is quarantined for another {} ms",
                key.provider,
                left.as_millis()
            )));
        }
        let deadline = Instant::now() + pace.queue_timeout;
        let permit = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            Arc::clone(&slot.gate).acquire_owned(),
        )
        .await
        .map_err(|_| {
            AerieError::Busy(format!(
                "the {} queue is longer than {} ms",
                key.provider,
                pace.queue_timeout.as_millis()
            ))
        })?
        .map_err(|_| AerieError::Internal("the provider gate closed".to_owned()))?;

        // The token wait runs while the gate is held, so the interval between two
        // calls is the pace, whether the provider allows one at a time or not.
        let slot_for_wait = Arc::clone(&slot);
        tokio::task::spawn_blocking(move || slot_for_wait.take_token(deadline))
            .await
            .map_err(|e| AerieError::Internal(format!("the pacing task failed: {e}")))??;

        self.activity.begin();
        Ok(Permit {
            _permit: permit,
            activity: self.activity.clone(),
        })
    }

    /// Quarantines one instance for a while, after a 429.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Internal`] when the lock is poisoned.
    pub fn quarantine(&self, key: &InstanceKey, pace: Pace, for_how_long: Duration) -> Result<()> {
        let slot = self.slot(key, pace)?;
        let mut guard = slot
            .quarantined_until
            .lock()
            .map_err(|_| AerieError::Internal("quarantine lock".to_owned()))?;
        let until = Instant::now() + for_how_long;
        if guard.is_none_or(|current| current < until) {
            *guard = Some(until);
        }
        Ok(())
    }

    /// Returns true when an instance is quarantined right now.
    #[must_use]
    pub fn is_quarantined(&self, key: &InstanceKey) -> bool {
        let Ok(slots) = self.slots.lock() else {
            return false;
        };
        slots
            .get(key)
            .and_then(|slot| slot.quarantine_left())
            .is_some()
    }

    /// Returns the number of instances the broker knows.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Internal`] when the lock is poisoned.
    pub fn len(&self) -> Result<usize> {
        let slots = self
            .slots
            .lock()
            .map_err(|_| AerieError::Internal("broker lock".to_owned()))?;
        Ok(slots.len())
    }

    /// Returns true when the broker knows no instance.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Internal`] when the lock is poisoned.
    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }
}

/// Returns the number of calls that overlap, for tests.
#[cfg(test)]
#[derive(Debug, Default)]
struct Overlap {
    now: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn pace(rate: u64, burst: u32, timeout_ms: u64) -> Pace {
        Pace {
            rate_per_sec: rate,
            burst,
            queue_timeout: Duration::from_millis(timeout_ms),
        }
    }

    fn key(provider: &str) -> InstanceKey {
        InstanceKey::new(provider, "key-1")
    }

    #[tokio::test]
    async fn two_calls_to_one_instance_never_overlap() {
        let broker = Broker::new();
        let overlap = Arc::new(Overlap::default());
        let pace = pace(1000, 10, 5000);
        let mut tasks = Vec::new();
        for _ in 0..4 {
            let broker = &broker;
            let overlap = Arc::clone(&overlap);
            tasks.push(async move {
                let _permit = broker.admit(&key("openai"), pace).await.unwrap();
                let now = overlap.now.fetch_add(1, Ordering::SeqCst) + 1;
                overlap.peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(20)).await;
                overlap.now.fetch_sub(1, Ordering::SeqCst);
            });
        }
        futures_util::future::join_all(tasks).await;
        assert_eq!(overlap.peak.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn two_instances_do_not_delay_each_other() {
        let broker = Broker::new();
        let pace = pace(1000, 10, 5000);
        let started = Instant::now();
        let openai = key("openai");
        let neuralwatt = key("neuralwatt");
        let first = broker.admit(&openai, pace);
        let second = broker.admit(&neuralwatt, pace);
        let (a, b) = tokio::join!(first, second);
        assert!(a.is_ok());
        assert!(b.is_ok());
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(broker.len().unwrap(), 2);
    }

    #[tokio::test]
    async fn the_token_bucket_paces_the_calls() {
        let broker = Broker::new();
        // One call per second, one in the burst, so the third call must wait.
        let pace = pace(1, 1, 5000);
        let started = Instant::now();
        for _ in 0..3 {
            let _permit = broker.admit(&key("slow"), pace).await.unwrap();
        }
        assert!(
            started.elapsed() >= Duration::from_millis(1800),
            "three calls at one per second took {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn the_activity_is_idle_until_a_call_is_admitted() {
        let activity = Activity::new();
        let broker = Broker::with_activity(activity.clone());
        assert!(activity.is_idle());
        assert!(broker.is_idle());
        let permit = broker
            .admit(&key("openai"), pace(1000, 10, 1000))
            .await
            .unwrap();
        assert_eq!(activity.in_flight(), 1);
        assert!(!activity.is_idle());
        assert!(!broker.is_idle());
        drop(permit);
        assert_eq!(activity.in_flight(), 0);
        assert!(broker.is_idle());
    }

    #[tokio::test]
    async fn a_long_queue_reports_busy() {
        let broker = Broker::new();
        let pace = pace(1, 1, 200);
        let held = broker.admit(&key("busy"), pace).await.unwrap();
        let second = broker.admit(&key("busy"), pace).await;
        assert!(matches!(second, Err(AerieError::Busy(_))));
        drop(held);
    }

    #[tokio::test]
    async fn a_quarantined_instance_refuses_immediately() {
        let broker = Broker::new();
        let pace = pace(1000, 10, 5000);
        broker
            .quarantine(&key("limited"), pace, Duration::from_millis(200))
            .unwrap();
        assert!(broker.is_quarantined(&key("limited")));
        let refused = broker.admit(&key("limited"), pace).await;
        assert!(matches!(refused, Err(AerieError::Busy(_))));
        // A single sleep of the window plus a margin is a guess about the scheduler, and this
        // workspace has already lost a gate run to one. The property is "the quarantine ends", so
        // the test waits for it with a deadline and fails on the value it saw, not on a delay it
        // assumed.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while broker.is_quarantined(&key("limited")) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            !broker.is_quarantined(&key("limited")),
            "a quarantine of 200 ms was still in force after five seconds"
        );
        assert!(broker.admit(&key("limited"), pace).await.is_ok());
    }

    #[tokio::test]
    async fn a_zero_rate_is_refused() {
        let broker = Broker::new();
        let bad = pace(0, 1, 100);
        assert!(broker.admit(&key("openai"), bad).await.is_err());
    }

    #[test]
    fn a_default_pace_is_valid() {
        assert!(Pace::default().validate().is_ok());
        let no_burst = Pace {
            burst: 0,
            ..Pace::default()
        };
        assert!(no_burst.validate().is_err());
        let no_wait = Pace {
            queue_timeout: Duration::ZERO,
            ..Pace::default()
        };
        assert!(no_wait.validate().is_err());
    }
}
