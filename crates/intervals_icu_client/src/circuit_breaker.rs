//! Circuit breaker for upstream Intervals.icu API.
//!
//! Prevents cascading failures by rejecting requests when the upstream
//! is consistently failing. Three states:
//! - `Closed`: normal operation, requests pass through
//! - `Open`: upstream failing, requests rejected immediately
//! - `HalfOpen`: probe state, one request allowed to test recovery

use metrics::{counter, gauge};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    Closed = 0,
    Open = 1,
    HalfOpen = 2,
}

struct CircuitBreakerInner {
    live_state: metrics::Gauge,
    state: CircuitState,
    failure_count: u32,
    last_failure_at: Option<Instant>,
    generation: u64,
    probe_in_flight: bool,
}

pub struct CircuitBreaker {
    inner: Mutex<CircuitBreakerInner>,
    failure_threshold: u32,
    reset_timeout: Duration,
}

impl Drop for CircuitBreakerInner {
    fn drop(&mut self) {
        self.live_state.decrement(1.0);
    }
}

impl std::fmt::Debug for CircuitBreaker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.inner.lock().unwrap();
        f.debug_struct("CircuitBreaker")
            .field("state", &inner.state)
            .field("failure_count", &inner.failure_count)
            .field("failure_threshold", &self.failure_threshold)
            .field("reset_timeout", &self.reset_timeout)
            .finish_non_exhaustive()
    }
}

impl CircuitBreaker {
    #[must_use]
    pub fn new(failure_threshold: u32, reset_timeout: Duration) -> Self {
        Self {
            inner: Mutex::new(CircuitBreakerInner {
                state: CircuitState::Closed,
                live_state: Self::register_state(CircuitState::Closed),
                failure_count: 0,
                last_failure_at: None,
                generation: 0,
                probe_in_flight: false,
            }),
            failure_threshold,
            reset_timeout,
        }
    }

    /// Returns the current circuit state.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn state(&self) -> CircuitState {
        let mut inner = self.inner.lock().unwrap();
        if inner.state == CircuitState::Open
            && let Some(last) = inner.last_failure_at
            && last.elapsed() >= self.reset_timeout
        {
            Self::transition(&mut inner, CircuitState::HalfOpen);
            return CircuitState::HalfOpen;
        }
        inner.state
    }

    /// Acquire an outcome-tracked permit, reserving the sole half-open probe.
    /// Dropping it without completion releases the probe for another request.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    #[must_use]
    pub fn acquire(&self) -> Option<RequestPermit<'_>> {
        let mut inner = self.inner.lock().unwrap();
        if inner.state == CircuitState::Open
            && inner
                .last_failure_at
                .is_some_and(|last| last.elapsed() >= self.reset_timeout)
        {
            Self::transition(&mut inner, CircuitState::HalfOpen);
        }
        let probe = match inner.state {
            CircuitState::Open => {
                counter!("intervals_icu_client_circuit_breaker_rejections_total").increment(1);
                return None;
            }
            CircuitState::HalfOpen if inner.probe_in_flight => {
                counter!("intervals_icu_client_circuit_breaker_rejections_total").increment(1);
                return None;
            }
            CircuitState::HalfOpen => {
                inner.probe_in_flight = true;
                true
            }
            CircuitState::Closed => false,
        };
        Some(RequestPermit {
            breaker: self,
            generation: inner.generation,
            probe,
            completed: false,
        })
    }

    fn record_state(state: CircuitState) {
        let value = match state {
            CircuitState::Closed => 0.0,
            CircuitState::Open => 1.0,
            CircuitState::HalfOpen => 2.0,
        };
        gauge!("intervals_icu_client_circuit_state").set(value);
    }

    fn state_label(state: CircuitState) -> &'static str {
        match state {
            CircuitState::Closed => "closed",
            CircuitState::Open => "open",
            CircuitState::HalfOpen => "half_open",
        }
    }

    // Retain the handle so a transition or drop decrements the same recorder.
    fn register_state(state: CircuitState) -> metrics::Gauge {
        let gauge =
            gauge!("intervals_icu_client_circuit_breakers", "state" => Self::state_label(state));
        gauge.increment(1.0);
        gauge
    }

    fn transition(inner: &mut CircuitBreakerInner, to: CircuitState) {
        let from = inner.state;
        Self::record_state(to); // legacy last-state gauge
        if from != to {
            inner.live_state.decrement(1.0);
            inner.live_state = Self::register_state(to);
            inner.state = to;
            counter!(
                "intervals_icu_client_circuit_breaker_transitions_total",
                "from" => Self::state_label(from),
                "to" => Self::state_label(to)
            )
            .increment(1);
        }
    }

    /// Records a successful request without tracking its admission generation.
    /// Prefer [`Self::acquire`] for concurrent requests.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn record_success(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.failure_count = 0;
        if inner.state != CircuitState::Closed {
            inner.generation = inner.generation.wrapping_add(1);
        }
        inner.probe_in_flight = false;
        Self::transition(&mut inner, CircuitState::Closed);
    }

    /// Records a failed request without tracking its admission generation.
    /// Prefer [`Self::acquire`] for concurrent requests.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn record_failure(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.failure_count += 1;
        inner.last_failure_at = Some(Instant::now());

        if inner.failure_count >= self.failure_threshold {
            if inner.state != CircuitState::Open {
                inner.generation = inner.generation.wrapping_add(1);
            }
            inner.probe_in_flight = false;
            Self::transition(&mut inner, CircuitState::Open);
        }
    }

    /// Check whether requests are allowed without reserving a half-open probe.
    /// Prefer [`Self::acquire`] for concurrent requests.
    pub fn allow_request(&self) -> bool {
        match self.state() {
            CircuitState::Open => false,
            CircuitState::Closed | CircuitState::HalfOpen => true,
        }
    }
}

/// An admitted request whose outcome is associated with its breaker generation.
#[must_use]
pub struct RequestPermit<'a> {
    breaker: &'a CircuitBreaker,
    generation: u64,
    probe: bool,
    completed: bool,
}

impl RequestPermit<'_> {
    /// Record the request outcome if its breaker generation is still current.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn complete(mut self, success: bool) {
        let mut inner = self.breaker.inner.lock().unwrap();
        if inner.generation == self.generation {
            if success {
                inner.failure_count = 0;
                if inner.state != CircuitState::Closed {
                    inner.generation = inner.generation.wrapping_add(1);
                    CircuitBreaker::transition(&mut inner, CircuitState::Closed);
                }
                inner.probe_in_flight = false;
            } else {
                inner.failure_count = inner.failure_count.saturating_add(1);
                inner.last_failure_at = Some(Instant::now());
                if inner.failure_count >= self.breaker.failure_threshold {
                    inner.generation = inner.generation.wrapping_add(1);
                    inner.probe_in_flight = false;
                    CircuitBreaker::transition(&mut inner, CircuitState::Open);
                }
            }
        }
        self.completed = true;
    }
}

impl Drop for RequestPermit<'_> {
    fn drop(&mut self) {
        if self.probe && !self.completed {
            let mut inner = self.breaker.inner.lock().unwrap();
            if inner.generation == self.generation && inner.state == CircuitState::HalfOpen {
                inner.probe_in_flight = false;
            }
        }
    }
}

impl Default for CircuitBreaker {
    fn default() -> Self {
        Self::new(5, Duration::from_secs(30))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expire_reset_timeout(cb: &CircuitBreaker) {
        let mut inner = cb.inner.lock().unwrap();
        let last_failure = inner.last_failure_at.unwrap();
        inner.last_failure_at = Some(last_failure - cb.reset_timeout);
    }

    #[test]
    fn circuit_starts_closed() {
        let cb = CircuitBreaker::default();
        assert_eq!(cb.state(), CircuitState::Closed);
        assert!(cb.allow_request());
    }

    #[test]
    fn circuit_opens_after_threshold_failures() {
        let cb = CircuitBreaker::new(3, Duration::from_mins(1));
        cb.record_failure();
        cb.record_failure();
        assert_eq!(cb.state(), CircuitState::Closed);
        cb.record_failure();
        assert_eq!(cb.state(), CircuitState::Open);
        assert!(!cb.allow_request());
    }

    #[test]
    fn circuit_resets_on_success() {
        let cb = CircuitBreaker::new(3, Duration::from_mins(1));
        cb.record_failure();
        cb.record_failure();
        cb.record_success();
        assert_eq!(cb.state(), CircuitState::Closed);
    }

    #[test]
    fn circuit_half_open_after_timeout() {
        let cb = CircuitBreaker::new(2, Duration::from_mins(1));
        cb.record_failure();
        cb.record_failure();
        assert_eq!(cb.state(), CircuitState::Open);

        expire_reset_timeout(&cb);
        assert_eq!(cb.state(), CircuitState::HalfOpen);
        assert!(cb.allow_request());
    }

    #[test]
    fn circuit_reopens_on_failure_in_half_open() {
        let cb = CircuitBreaker::new(2, Duration::from_mins(1));
        cb.record_failure();
        cb.record_failure();
        expire_reset_timeout(&cb);
        assert_eq!(cb.state(), CircuitState::HalfOpen);
        cb.record_failure();
        assert_eq!(cb.state(), CircuitState::Open);
    }

    #[test]
    fn circuit_closes_on_success_in_half_open() {
        let cb = CircuitBreaker::new(2, Duration::from_mins(1));
        cb.record_failure();
        cb.record_failure();
        expire_reset_timeout(&cb);
        // Probe state: one request allowed through.
        assert_eq!(cb.state(), CircuitState::HalfOpen);
        assert!(cb.allow_request());
        // Probe succeeds → fully closed again, failure count reset.
        cb.record_success();
        assert_eq!(cb.state(), CircuitState::Closed);
        assert!(cb.allow_request());
        // And the next failure should start counting from zero, not immediately reopen.
        cb.record_failure();
        assert_eq!(cb.state(), CircuitState::Closed);
        cb.record_failure();
        assert_eq!(cb.state(), CircuitState::Open);
    }

    #[test]
    fn circuit_open_blocks_requests_immediately() {
        // Once Open, allow_request() must return false without waiting for the
        // reset_timeout — that is the whole point of the open state.
        let cb = CircuitBreaker::new(1, Duration::from_hours(1));
        cb.record_failure();
        assert_eq!(cb.state(), CircuitState::Open);
        assert!(!cb.allow_request());
        assert!(!cb.allow_request());
    }

    #[test]
    fn circuit_half_open_is_a_probe_only() {
        // While in HalfOpen, allow_request() must return true so the probe can
        // hit the upstream — but the next state change (success or failure)
        // is what determines whether we go Closed or back to Open.
        let cb = CircuitBreaker::new(1, Duration::from_mins(1));
        cb.record_failure();
        expire_reset_timeout(&cb);
        assert_eq!(cb.state(), CircuitState::HalfOpen);
        assert!(cb.allow_request());
        // Probe failure re-opens immediately, not after another threshold.
        cb.record_failure();
        assert_eq!(cb.state(), CircuitState::Open);
    }
}
