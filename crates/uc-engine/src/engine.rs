//! Refresh orchestration. Port of the refresh half of upstream `WidgetDataStore.swift` (the
//! presentation half, `data(for:)`, lives in the popup).
//!
//! - All enabled providers refresh concurrently: once at launch, then every refresh interval.
//! - A reading goes out of date when a limit window in it resets, so that provider is asked again a
//!   few seconds after the reset instead of at the next interval.
//! - A failed refresh preserves the last good usage reading; definitive auth failures clear its
//!   paid period.
//! - A failing provider is backed off for 60 s so a wake burst can't re-probe it in a tight loop.
//! - A provider that refuses a reading for asking too often is left alone for five minutes.
//! - A provider that never returns is abandoned after 120 s and reported as timed out.
//! - Scheduling compares wall-clock time, so a machine waking from sleep refreshes right away.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::Serialize;
use tokio::sync::{Notify, broadcast};
use uc_core::{
    Clock, ErrorCategory, MetricLine, PlanTerm, Provider, ProviderRuntime, ProviderSnapshot,
    ProviderUsageHistory, RefreshContext, UsageHistoryDescriptor, WidgetDescriptor, system_clock,
};

use crate::cache::SnapshotCache;
use uc_core::model::snapshot::{QuotaReset, QuotaResetKind};

fn same_quota_account(previous: &ProviderSnapshot, current: &ProviderSnapshot) -> bool {
    current.provider_id.strip_prefix("codex@").is_some_and(|id| {
        id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
    }) && previous.provider_id == current.provider_id
        && previous.account == current.account
        && current.plan.as_ref().is_some_and(|plan| {
            !plan.trim().is_empty() && !plan.eq_ignore_ascii_case("unknown")
        })
        && previous.plan == current.plan
}

fn reset_credit_count(snapshot: &ProviderSnapshot) -> Option<f64> {
    let MetricLine::Values(line) = snapshot.line("Rate Limit Resets")? else {
        return None;
    };
    let value = line.values.iter().find(|value| {
        value.kind == uc_core::MetricKind::Count
            && value.label.as_deref() == Some("available")
            && !value.estimated
    })?;
    (value.number.is_finite() && value.number >= 0.0 && value.number.fract() == 0.0)
        .then_some(value.number)
}

fn quota_reset_evidence(
    previous: Option<&ProviderSnapshot>,
    current: &ProviderSnapshot,
    now: DateTime<Utc>,
    previous_failed: bool,
) -> Option<QuotaReset> {
    let previous = previous?;
    if !same_quota_account(previous, current)
        || current.error_category.is_some()
        || current.is_error()
        || current.refreshed_at > now
        || now - current.refreshed_at > chrono::Duration::minutes(5)
    {
        return None;
    }
    let retained = previous.quota_reset.as_ref().filter(|evidence| {
        evidence.observed_at <= current.refreshed_at
            && evidence.previous_observed_at < evidence.observed_at
            && now - evidence.observed_at <= chrono::Duration::days(7)
            && evidence.previous_value.is_finite()
            && evidence.current_value.is_finite()
    }).cloned();
    if previous_failed
        || previous.error_category.is_some()
        || previous.is_error()
        || current.refreshed_at <= previous.refreshed_at
        || current.refreshed_at - previous.refreshed_at > chrono::Duration::minutes(15)
    {
        return retained;
    }
    let Some((previous_credits, current_credits)) = reset_credit_count(previous).zip(reset_credit_count(current)) else {
        return retained;
    };
    let observed = |kind, previous_value, current_value| Some(QuotaReset {
        observed_at: current.refreshed_at,
        previous_observed_at: previous.refreshed_at,
        kind,
        previous_value,
        current_value,
    });
    if current_credits > previous_credits {
        return observed(QuotaResetKind::Banked, previous_credits, current_credits);
    }
    if current_credits < previous_credits {
        return retained;
    }
    for line in &previous.lines {
        let MetricLine::Progress(before) = line else { continue };
        let Some(MetricLine::Progress(after)) = current.line(&before.label) else { continue };
        if before.label == "Weekly"
            && before.format == uc_core::ProgressFormat::Percent
            && after.format == before.format
            && before.period_duration_ms == Some(7 * 24 * 60 * 60 * 1000)
            && after.period_duration_ms == before.period_duration_ms
            && before.limit == 100.0
            && after.limit == before.limit
            && before.used.is_finite()
            && after.used.is_finite()
            && (0.0..=100.0).contains(&before.used)
            && (0.0..=5.0).contains(&after.used)
            && before.used - after.used >= 10.0
            && before.resets_at.is_some_and(|reset| reset > current.refreshed_at + chrono::Duration::seconds(60))
            && after.resets_at.is_none_or(|reset| reset > current.refreshed_at)
        {
            return observed(QuotaResetKind::Usage, before.used, after.used);
        }
    }
    retained
}

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub refresh_interval: Duration,
    pub provider_timeout: Duration,
    pub failure_backoff: Duration,
    /// How long a provider that refused a reading for asking too often is left alone.
    pub rate_limit_backoff: Duration,
    pub slow_threshold: Duration,
    /// How often the scheduler checks whether a batch is due.
    pub tick: Duration,
    /// How long after a limit window resets its provider is asked again, so the provider has
    /// rolled the window over too even when its clock runs a little behind this machine's.
    pub reset_settle: Duration,
    /// How soon a reading that still shows a reset which has already passed is asked again...
    pub reset_recheck: Duration,
    /// ...for up to this long after that reset.
    pub reset_recheck_window: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            refresh_interval: Duration::from_secs(5 * 60),
            provider_timeout: Duration::from_secs(120),
            failure_backoff: Duration::from_secs(60),
            rate_limit_backoff: Duration::from_secs(5 * 60),
            slow_threshold: Duration::from_secs(10),
            tick: Duration::from_secs(15),
            reset_settle: Duration::from_secs(5),
            reset_recheck: Duration::from_secs(30),
            reset_recheck_window: Duration::from_secs(2 * 60),
        }
    }
}

/// The scheduler's shortest sleep, so a reset it cannot act on yet never turns into a busy loop.
const MIN_PAUSE: Duration = Duration::from_secs(1);
/// How far the clock may be corrected backwards while a backoff still counts.
const CLOCK_SLACK: Duration = Duration::from_secs(60);

fn delta(duration: Duration) -> chrono::Duration {
    chrono::Duration::from_std(duration).unwrap_or_else(|_| chrono::Duration::zero())
}

/// Which span of `every` on the clock `at` falls in. The spans are counted from 1970, so every
/// computer keeps the same ones.
fn span(at: DateTime<Utc>, every: Duration) -> i64 {
    let seconds = i64::try_from(every.as_secs()).unwrap_or(i64::MAX).max(1);
    at.timestamp().div_euclid(seconds)
}

/// When a limit window in `snapshot` puts it out of date: the first reset after the reading was
/// taken, plus `reset_settle`. A reading that already shows a passed reset (the provider had not
/// rolled that window over yet) is due `reset_recheck` after it was taken, for up to
/// `reset_recheck_window` after that reset.
fn reset_deadline(snapshot: &ProviderSnapshot, config: &EngineConfig) -> Option<DateTime<Utc>> {
    let read = snapshot.refreshed_at;
    snapshot
        .lines
        .iter()
        .filter_map(|line| match line {
            MetricLine::Progress(progress) => progress.resets_at,
            _ => None,
        })
        .filter_map(|reset| {
            if reset > read {
                reset.checked_add_signed(delta(config.reset_settle))
            } else if reset
                .checked_add_signed(delta(config.reset_recheck_window))
                .is_some_and(|end| read < end)
            {
                read.checked_add_signed(delta(config.reset_recheck))
            } else {
                None
            }
        })
        .min()
}

fn improves_plan_term(current: Option<&PlanTerm>, previous: Option<&PlanTerm>) -> bool {
    match (current, previous) {
        (
            Some(PlanTerm::Stated {
                checked_at: new, ..
            }),
            Some(PlanTerm::Stated {
                checked_at: old, ..
            }),
        ) => new >= old && current != previous,
        (Some(PlanTerm::Stated { .. }), _) | (Some(_), None) => true,
        _ => false,
    }
}

/// Re-renders a snapshot's spend rows from preserved daily history (upstream
/// `UsageHistorySnapshotRenderer`). Injected so the engine stays independent of the log scanners.
pub trait HistoryRenderer: Send + Sync {
    fn render(
        &self,
        snapshot: ProviderSnapshot,
        history: &ProviderUsageHistory,
        descriptor: &UsageHistoryDescriptor,
        now: DateTime<Utc>,
    ) -> ProviderSnapshot;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshOutcome {
    Refreshed,
    Failed,
    CacheHit,
    Skipped,
    BackedOff,
}

/// One provider the engine knows, with its widgets in declaration order.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEntry {
    pub provider: Provider,
    pub descriptors: Vec<WidgetDescriptor>,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRuntimeState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<ProviderSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub refreshing: bool,
}

/// What the popup renders from: per-provider state plus the footer's schedule.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EngineState {
    pub providers: BTreeMap<String, ProviderRuntimeState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_refresh_at: Option<DateTime<Utc>>,
    pub refresh_interval_ms: u64,
}

#[derive(Default)]
struct Inner {
    snapshots: HashMap<String, ProviderSnapshot>,
    plan_term_generation: HashMap<String, u64>,
    refreshing: HashSet<String>,
    errors: HashMap<String, String>,
    /// Providers whose last answer refused the reading for asking too often.
    rate_limited: HashSet<String>,
    retry_after: HashMap<String, DateTime<Utc>>,
    /// When each provider was last asked, whatever came of it.
    attempted_at: HashMap<String, DateTime<Utc>>,
    last_refresh_at: Option<DateTime<Utc>>,
    enabled: HashSet<String>,
    batch_in_flight: bool,
}

/// Outcome hook (for logs and diagnostics): provider id, outcome, error category, manual.
pub type OutcomeHook = Arc<dyn Fn(&str, RefreshOutcome, Option<ErrorCategory>, bool) + Send + Sync>;

pub struct Engine {
    runtimes: Vec<Arc<dyn ProviderRuntime>>,
    by_id: HashMap<String, Arc<dyn ProviderRuntime>>,
    history_descriptors: HashMap<String, UsageHistoryDescriptor>,
    identity_keys: HashMap<String, String>,
    cache: SnapshotCache,
    config: EngineConfig,
    renderer: Option<Arc<dyn HistoryRenderer>>,
    clock: Clock,
    inner: Mutex<Inner>,
    events: broadcast::Sender<EngineState>,
    wake: Notify,
    outcome_hook: Mutex<Option<OutcomeHook>>,
}

struct BatchGuard<'a>(&'a Engine);

impl Drop for BatchGuard<'_> {
    fn drop(&mut self) {
        self.0.inner.lock().batch_in_flight = false;
        self.0.publish();
    }
}

struct RefreshGuard<'a> {
    engine: &'a Engine,
    provider_id: &'a str,
}

impl Drop for RefreshGuard<'_> {
    fn drop(&mut self) {
        self.engine.inner.lock().refreshing.remove(self.provider_id);
        self.engine.publish();
    }
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Engine {
    pub fn new(
        runtimes: Vec<Arc<dyn ProviderRuntime>>,
        cache: SnapshotCache,
        config: EngineConfig,
    ) -> Self {
        Self::with_options(
            runtimes,
            cache,
            config,
            HashMap::new(),
            None,
            system_clock(),
        )
    }

    pub fn with_options(
        runtimes: Vec<Arc<dyn ProviderRuntime>>,
        cache: SnapshotCache,
        config: EngineConfig,
        identity_keys: HashMap<String, String>,
        renderer: Option<Arc<dyn HistoryRenderer>>,
        clock: Clock,
    ) -> Self {
        let by_id: HashMap<_, _> = runtimes
            .iter()
            .map(|r| (r.provider().id.clone(), r.clone()))
            .collect();
        let history_descriptors = runtimes
            .iter()
            .filter_map(|runtime| {
                runtime
                    .widget_descriptors()
                    .into_iter()
                    .find_map(|d| d.history_resource)
                    .map(|descriptor| (runtime.provider().id.clone(), descriptor))
            })
            .collect();
        let ids: Vec<String> = runtimes.iter().map(|r| r.provider().id.clone()).collect();
        let loaded = cache
            .load_snapshots(&ids)
            .into_iter()
            .filter(|(id, _)| {
                let stale =
                    cache.has_stale_account_stamp(id, identity_keys.get(id).map(String::as_str));
                if stale {
                    tracing::info!(target: "cache", "stale account cache discarded for {id}");
                }
                !stale
            })
            .collect();
        let (events, _) = broadcast::channel(32);
        Self {
            runtimes,
            by_id,
            history_descriptors,
            identity_keys,
            cache,
            config,
            renderer,
            clock,
            inner: Mutex::new(Inner {
                snapshots: loaded,
                enabled: ids.into_iter().collect(),
                ..Inner::default()
            }),
            events,
            wake: Notify::new(),
            outcome_hook: Mutex::new(None),
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    pub fn set_outcome_hook(&self, hook: OutcomeHook) {
        *self.outcome_hook.lock() = Some(hook);
    }

    pub fn catalog(&self) -> Vec<ProviderEntry> {
        let inner = self.inner.lock();
        self.runtimes
            .iter()
            .map(|runtime| ProviderEntry {
                provider: runtime.provider().clone(),
                descriptors: runtime.descriptors_for(inner.snapshots.get(&runtime.provider().id)),
            })
            .collect()
    }

    pub fn provider_ids(&self) -> Vec<String> {
        self.runtimes
            .iter()
            .map(|r| r.provider().id.clone())
            .collect()
    }

    pub fn runtime(&self, provider_id: &str) -> Option<Arc<dyn ProviderRuntime>> {
        self.by_id.get(provider_id).cloned()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EngineState> {
        self.events.subscribe()
    }

    /// The popup's view: snapshots without their raw daily history (only spend rows are rendered).
    pub fn state(&self) -> EngineState {
        let inner = self.inner.lock();
        let providers = self
            .runtimes
            .iter()
            .map(|runtime| {
                let id = runtime.provider().id.clone();
                let snapshot = inner.snapshots.get(&id).cloned().map(|mut s| {
                    s.usage_history = None;
                    s
                });
                let state = ProviderRuntimeState {
                    snapshot,
                    error: inner.errors.get(&id).cloned(),
                    refreshing: inner.refreshing.contains(&id),
                };
                (id, state)
            })
            .collect();
        EngineState {
            providers,
            last_refresh_at: inner.last_refresh_at,
            refresh_interval_ms: self.config.refresh_interval.as_millis() as u64,
        }
    }

    /// Full snapshots including history, for the local API and CLI.
    pub fn snapshots(&self) -> HashMap<String, ProviderSnapshot> {
        self.inner.lock().snapshots.clone()
    }

    pub fn invalidate_plan_term(&self, provider_id: &str) -> bool {
        self.invalidate_plan_term_unless_confirmed(provider_id, None)
    }

    pub fn invalidate_plan_term_unless_confirmed(
        &self,
        provider_id: &str,
        confirmed_end: Option<DateTime<Utc>>,
    ) -> bool {
        if !self.by_id.contains_key(provider_id) {
            return false;
        }
        let changed = {
            let mut inner = self.inner.lock();
            if let Some(end) = confirmed_end
                && end > (self.clock)()
                && let Some(PlanTerm::Stated { ends_at, .. }) =
                    inner.snapshots.get(provider_id).and_then(|s| s.plan_term.as_ref())
                && *ends_at == end
            {
                return false;
            }
            let generation = inner
                .plan_term_generation
                .entry(provider_id.to_owned())
                .or_default();
            *generation = generation.wrapping_add(1);
            let replacement = inner
                .snapshots
                .get_mut(provider_id)
                .and_then(|snapshot| snapshot.plan_term.take().map(|_| snapshot.clone()));
            if let Some(replacement) = replacement {
                self.cache.replace_silently(&replacement);
                true
            } else {
                false
            }
        };
        if changed {
            self.publish();
        }
        changed
    }

    pub fn error_message(&self, provider_id: &str) -> Option<String> {
        self.inner.lock().errors.get(provider_id).cloned()
    }

    /// Whether the provider's last answer refused the reading for asking too often.
    pub fn rate_limited(&self, provider_id: &str) -> bool {
        self.inner.lock().rate_limited.contains(provider_id)
    }

    pub fn inherit_rate_limits(&self, prior: &Self) {
        let retained: Vec<_> = {
            let inner = prior.inner.lock();
            inner
                .rate_limited
                .iter()
                .filter(|id| {
                    self.by_id.contains_key(*id)
                        && self
                            .identity_keys
                            .get(*id)
                            .is_some_and(|identity| prior.identity_keys.get(*id) == Some(identity))
                })
                .filter_map(|id| {
                    Some((
                        id.clone(),
                        *inner.retry_after.get(id)?,
                        inner.errors.get(id).cloned(),
                        inner.attempted_at.get(id).copied(),
                    ))
                })
                .collect()
        };
        let mut inner = self.inner.lock();
        for (id, retry_after, error, attempted_at) in retained {
            inner.rate_limited.insert(id.clone());
            inner.retry_after.insert(id.clone(), retry_after);
            if let Some(error) = error {
                inner.errors.insert(id.clone(), error);
            }
            if let Some(attempted_at) = attempted_at {
                inner.attempted_at.insert(id, attempted_at);
            }
        }
    }

    fn publish(&self) {
        let _ = self.events.send(self.state());
    }

    pub fn is_enabled(&self, provider_id: &str) -> bool {
        self.inner.lock().enabled.contains(provider_id)
    }

    /// Replace the enabled set. Newly enabled providers lose any stale backoff and fetch promptly.
    pub fn set_enabled(&self, provider_ids: &[String]) {
        let newly_enabled = {
            let mut inner = self.inner.lock();
            let next: HashSet<String> = provider_ids
                .iter()
                .filter(|id| self.by_id.contains_key(*id))
                .cloned()
                .collect();
            let added: Vec<String> = next.difference(&inner.enabled).cloned().collect();
            for id in &added {
                inner.retry_after.remove(id);
                inner.rate_limited.remove(id);
            }
            inner.enabled = next;
            !added.is_empty()
        };
        if newly_enabled {
            self.wake.notify_one();
        }
        self.publish();
    }

    /// Refresh every enabled provider concurrently.
    pub async fn refresh_all(&self, force: bool) -> Vec<RefreshOutcome> {
        let ids: Vec<String> = {
            let mut inner = self.inner.lock();
            let ids: Vec<String> = self
                .runtimes
                .iter()
                .map(|r| r.provider().id.clone())
                .filter(|id| inner.enabled.contains(id))
                .collect();
            if inner.batch_in_flight {
                return vec![RefreshOutcome::Skipped; ids.len()];
            }
            inner.batch_in_flight = true;
            ids
        };
        let _batch = BatchGuard(self);
        let started = Instant::now();
        tracing::info!(target: "refresh", "batch start ({} providers, force={force})", ids.len());
        let outcomes =
            futures::future::join_all(ids.iter().map(|id| self.refresh(id, force))).await;
        {
            let mut inner = self.inner.lock();
            inner.last_refresh_at = Some((self.clock)());
        }
        let count = |outcome: RefreshOutcome| outcomes.iter().filter(|o| **o == outcome).count();
        tracing::info!(
            target: "refresh",
            "batch end ({}ms, {} ok / {} failed / {} cached / {} backed off)",
            started.elapsed().as_millis(),
            count(RefreshOutcome::Refreshed),
            count(RefreshOutcome::Failed),
            count(RefreshOutcome::CacheHit),
            count(RefreshOutcome::BackedOff)
        );
        outcomes
    }

    /// The longest time a failed reading holds a provider back. A provider held back for longer
    /// was held back before the clock was set back.
    fn longest_backoff(&self) -> Duration {
        self.config
            .rate_limit_backoff
            .max(self.config.failure_backoff)
    }

    /// Refresh one provider. `force` bypasses the cache and the failure backoff; a reading that a
    /// limit window reset has put out of date bypasses the cache too.
    pub async fn refresh(&self, provider_id: &str, force: bool) -> RefreshOutcome {
        self.refresh_with(provider_id, force, None).await
    }

    /// Read one provider again, past its cached reading, unless it was read already in the span
    /// of `every` the clock is in. The spans are the same on every computer, so computers that
    /// watch one account read it at the same moments. A provider that asked to be left alone
    /// (rate limited, backing off) is not asked.
    pub async fn refresh_on_the_clock(&self, provider_id: &str, every: Duration) -> RefreshOutcome {
        self.refresh_with(provider_id, false, Some(every)).await
    }

    /// With `every`, a reading taken in the clock's current span of it decides; without it the
    /// cached reading does.
    async fn refresh_with(
        &self,
        provider_id: &str,
        force: bool,
        every: Option<Duration>,
    ) -> RefreshOutcome {
        let identity = self.identity_keys.get(provider_id).map(String::as_str);
        let generation = {
            let mut inner = self.inner.lock();
            if !inner.enabled.contains(provider_id) {
                return RefreshOutcome::Skipped;
            }
            if !self.by_id.contains_key(provider_id) || inner.refreshing.contains(provider_id) {
                return RefreshOutcome::Skipped;
            }
            let now = (self.clock)();
            if !force
                && let Some(retry_after) = inner.retry_after.get(provider_id).copied()
                && now < retry_after
            {
                if retry_after - now <= delta(self.longest_backoff() + CLOCK_SLACK) {
                    tracing::debug!(target: "refresh", "backoff skip {provider_id}");
                    return RefreshOutcome::BackedOff;
                }
                tracing::info!(target: "refresh", "{provider_id} was held back before the clock was set back; asking again");
                inner.retry_after.remove(provider_id);
            }
            let stale_stamp = self.cache.has_stale_account_stamp(provider_id, identity);
            let retry_failed_reading = inner.errors.contains_key(provider_id);
            let window_reset = !force
                && self
                    .reset_refresh_at(&inner, provider_id)
                    .is_some_and(|due| due <= now);
            if let Some(every) = every
                && !stale_stamp
                && !retry_failed_reading
                && !window_reset
                && inner
                    .snapshots
                    .get(provider_id)
                    .is_some_and(|reading| span(reading.refreshed_at, every) == span(now, every))
            {
                tracing::debug!(target: "refresh", "{provider_id} was read in this span of {}s", every.as_secs());
                return RefreshOutcome::CacheHit;
            }
            if !force
                && every.is_none()
                && !stale_stamp
                && !retry_failed_reading
                && !window_reset
                && let Some(cached) = self.cache.fresh_snapshot(provider_id)
            {
                tracing::debug!(target: "refresh", "cache hit {provider_id}");
                if inner.snapshots.get(provider_id) != Some(&cached) {
                    inner.snapshots.insert(provider_id.to_string(), cached);
                }
                return RefreshOutcome::CacheHit;
            }
            if window_reset {
                tracing::info!(target: "refresh", "{provider_id} limit window reset, refreshing ahead of the interval");
            }
            inner.refreshing.insert(provider_id.to_string());
            inner.attempted_at.insert(provider_id.to_string(), now);
            inner
                .plan_term_generation
                .get(provider_id)
                .copied()
                .unwrap_or(0)
        };
        let _refresh = RefreshGuard {
            engine: self,
            provider_id,
        };
        self.publish();

        self.run_refresh(provider_id, force, generation).await
    }

    async fn run_refresh(&self, provider_id: &str, force: bool, generation: u64) -> RefreshOutcome {
        let runtime = self.by_id[provider_id].clone();
        let context = if force {
            RefreshContext::manual()
        } else {
            RefreshContext::scheduled()
        };
        let started = Instant::now();
        let work = tokio::spawn(async move { runtime.refresh(context).await });
        let _abort = AbortOnDrop(work.abort_handle());
        let result = tokio::time::timeout(self.config.provider_timeout, work).await;
        let snapshot = match result {
            Ok(Ok(snapshot)) => snapshot,
            Ok(Err(join_error)) => {
                let message = if join_error.is_panic() {
                    "Refresh crashed"
                } else {
                    "Refresh cancelled"
                };
                tracing::error!(target: "refresh", "{provider_id} refresh task failed: {join_error}");
                return self.record_failure(
                    provider_id,
                    message.to_string(),
                    Some(ErrorCategory::Other),
                    force,
                );
            }
            Err(_) => {
                let seconds = self.config.provider_timeout.as_secs();
                tracing::warn!(target: "refresh", "{provider_id} timed out after {seconds}s");
                return self.record_failure(
                    provider_id,
                    format!("Refresh timed out after {seconds}s"),
                    Some(ErrorCategory::Network),
                    force,
                );
            }
        };
        if snapshot.provider_id != provider_id {
            return self.record_failure(
                provider_id,
                "Refresh returned a snapshot for another provider".to_string(),
                Some(ErrorCategory::Other),
                force,
            );
        }
        let elapsed = started.elapsed();
        if elapsed >= self.config.slow_threshold {
            tracing::warn!(
                target: "refresh",
                "{provider_id} slow refresh ({}ms, threshold={}ms)",
                elapsed.as_millis(),
                self.config.slow_threshold.as_millis()
            );
        }
        if let Some(message) = Self::error_message_in(&snapshot) {
            self.reconcile_plan(provider_id, &snapshot, generation);
            return self.record_failure(provider_id, message, snapshot.error_category, force);
        }
        self.record_success(provider_id, snapshot, elapsed, force, generation)
    }

    fn reconcile_plan(&self, provider_id: &str, snapshot: &ProviderSnapshot, generation: u64) {
        let Some(checked_at) = snapshot.plan_checked_at else {
            return;
        };
        {
            let mut inner = self.inner.lock();
            let mut snapshot = snapshot.clone();
            if inner
                .plan_term_generation
                .get(provider_id)
                .copied()
                .unwrap_or(0)
                != generation
            {
                snapshot.plan_term = None;
            }
            let replacement = match inner.snapshots.get_mut(provider_id) {
                Some(previous)
                    if checked_at > previous.plan_checked_at.unwrap_or(previous.refreshed_at)
                        || (checked_at
                            == previous.plan_checked_at.unwrap_or(previous.refreshed_at)
                            && snapshot.plan == previous.plan
                            && improves_plan_term(
                                snapshot.plan_term.as_ref(),
                                previous.plan_term.as_ref(),
                            )) =>
                {
                    if previous.plan != snapshot.plan {
                        previous.quota_reset = None;
                    }
                    previous.plan = snapshot.plan.clone();
                    previous.plan_term = snapshot.plan_term.clone();
                    previous.plan_checked_at = Some(checked_at);
                    Some(previous.clone())
                }
                None => {
                    inner
                        .snapshots
                        .insert(provider_id.to_string(), snapshot.clone());
                    None
                }
                _ => None,
            };
            if let Some(replacement) = replacement {
                self.cache.replace_silently(&replacement);
            }
        }
    }

    fn record_failure(
        &self,
        provider_id: &str,
        message: String,
        category: Option<ErrorCategory>,
        force: bool,
    ) -> RefreshOutcome {
        tracing::warn!(target: "refresh", "{provider_id} failed: {}", uc_core::redact::log_message(&message));
        let replacement = {
            let mut inner = self.inner.lock();
            inner.errors.insert(provider_id.to_string(), message);
            let backoff = if category == Some(ErrorCategory::RateLimited) {
                inner.rate_limited.insert(provider_id.to_string());
                self.longest_backoff()
            } else {
                inner.rate_limited.remove(provider_id);
                self.config.failure_backoff
            };
            let retry = (self.clock)()
                + chrono::Duration::from_std(backoff).unwrap_or(chrono::Duration::seconds(60));
            inner.retry_after.insert(provider_id.to_string(), retry);
            match inner.snapshots.get_mut(provider_id) {
                Some(snapshot)
                    if matches!(
                        category,
                        Some(
                            ErrorCategory::NotLoggedIn
                                | ErrorCategory::AuthExpired
                                | ErrorCategory::AuthInvalid
                        )
                    ) && snapshot.plan_term.is_some() =>
                {
                    snapshot.plan_term = None;
                    Some(snapshot.clone())
                }
                _ => None,
            }
        };
        if let Some(replacement) = replacement {
            self.cache.replace_silently(&replacement);
        }
        self.notify_outcome(provider_id, RefreshOutcome::Failed, category, force);
        RefreshOutcome::Failed
    }

    fn record_success(
        &self,
        provider_id: &str,
        mut snapshot: ProviderSnapshot,
        elapsed: Duration,
        force: bool,
        generation: u64,
    ) -> RefreshOutcome {
        {
            let mut inner = self.inner.lock();
            if inner
                .plan_term_generation
                .get(provider_id)
                .copied()
                .unwrap_or(0)
                != generation
            {
                snapshot.plan_term = None;
            }
            if let Some(previous) = inner.snapshots.get(provider_id)
                && previous.plan == snapshot.plan
                && previous.refreshed_at <= snapshot.refreshed_at
            {
                for line in &mut snapshot.lines {
                    if let MetricLine::Progress(current) = line
                        && current.resets_at == Some(snapshot.refreshed_at)
                        && let Some(reset) = previous.lines.iter().find_map(|line| match line {
                            MetricLine::Progress(old)
                                if old.label == current.label
                                    && old.period_duration_ms == current.period_duration_ms =>
                            {
                                old.resets_at
                            }
                            _ => None,
                        })
                        && reset <= snapshot.refreshed_at
                    {
                        current.resets_at = Some(reset);
                    }
                }
            }
            snapshot.quota_reset = quota_reset_evidence(
                inner.snapshots.get(provider_id),
                &snapshot,
                (self.clock)(),
                inner.errors.contains_key(provider_id),
            );
            inner.errors.remove(provider_id);
            inner.rate_limited.remove(provider_id);
            inner.retry_after.remove(provider_id);
            if snapshot.usage_history.is_none() {
                let previous = inner
                    .snapshots
                    .get(provider_id)
                    .and_then(|s| s.usage_history.clone());
                if let (Some(history), Some(descriptor), Some(renderer)) = (
                    previous,
                    self.history_descriptors.get(provider_id),
                    self.renderer.as_ref(),
                ) {
                    snapshot.usage_history = Some(history.clone());
                    snapshot = renderer.render(snapshot, &history, descriptor, (self.clock)());
                    tracing::debug!(target: "refresh", "preserved last-good history for {provider_id} after scan miss");
                }
            }
            inner
                .snapshots
                .insert(provider_id.to_string(), snapshot.clone());
            self.cache.store(
                &snapshot,
                self.identity_keys.get(provider_id).map(String::as_str),
            );
        }
        tracing::info!(target: "refresh", "{provider_id} ok ({}ms)", elapsed.as_millis());
        self.notify_outcome(provider_id, RefreshOutcome::Refreshed, None, force);
        RefreshOutcome::Refreshed
    }

    fn notify_outcome(
        &self,
        provider_id: &str,
        outcome: RefreshOutcome,
        category: Option<ErrorCategory>,
        force: bool,
    ) {
        let hook = self.outcome_hook.lock().clone();
        if let Some(hook) = hook {
            hook(provider_id, outcome, category, force);
        }
    }

    /// A snapshot that carries only error lines is a failed refresh; its message comes from the badge.
    fn error_message_in(snapshot: &ProviderSnapshot) -> Option<String> {
        if snapshot.lines.is_empty() || !snapshot.lines.iter().all(|line| line.is_error()) {
            return None;
        }
        Some(
            snapshot
                .error_text()
                .unwrap_or("Refresh failed")
                .to_string(),
        )
    }

    /// Ask the scheduler to run a pass now (without forcing past the cache).
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    fn batch_due(&self) -> bool {
        let inner = self.inner.lock();
        if inner.batch_in_flight {
            return false;
        }
        match inner.last_refresh_at {
            None => true,
            Some(last) => {
                let elapsed = (self.clock)().signed_duration_since(last);
                elapsed.num_milliseconds() < 0
                    || elapsed.num_milliseconds() as u128
                        >= self.config.refresh_interval.as_millis()
            }
        }
    }

    /// When `provider_id` should be asked again because a limit window in its reading has reset:
    /// `None` while no window resets, while the provider is being asked, or once it has been asked
    /// since. A backed-off provider waits for its backoff.
    fn reset_refresh_at(&self, inner: &Inner, provider_id: &str) -> Option<DateTime<Utc>> {
        if inner.refreshing.contains(provider_id) {
            return None;
        }
        let snapshot = inner.snapshots.get(provider_id)?;
        let plan_deadline = match snapshot.plan_term.as_ref() {
            Some(PlanTerm::Stated { ends_at, .. })
                if *ends_at > snapshot.plan_checked_at.unwrap_or(snapshot.refreshed_at) =>
            {
                Some(*ends_at)
            }
            _ => None,
        };
        let deadline = [reset_deadline(snapshot, &self.config), plan_deadline]
            .into_iter()
            .flatten()
            .filter(|deadline| {
                !inner
                    .attempted_at
                    .get(provider_id)
                    .is_some_and(|attempt| *attempt >= *deadline)
            })
            .min()?;
        Some(match inner.retry_after.get(provider_id) {
            Some(retry) if *retry > deadline => *retry,
            _ => deadline,
        })
    }

    fn refresh_due_at(&self, inner: &Inner, provider_id: &str) -> Option<DateTime<Utc>> {
        if inner.refreshing.contains(provider_id) {
            return None;
        }
        let retry = inner
            .errors
            .contains_key(provider_id)
            .then(|| inner.retry_after.get(provider_id).copied())
            .flatten();
        self.reset_refresh_at(inner, provider_id)
            .into_iter()
            .chain(retry)
            .min()
    }

    /// Ask every enabled provider whose reading a limit window reset has put out of date, ahead of
    /// the interval. The interval schedule stays as it was.
    async fn refresh_reset_windows(&self) -> Vec<RefreshOutcome> {
        let due: Vec<String> = {
            let inner = self.inner.lock();
            let now = (self.clock)();
            self.runtimes
                .iter()
                .map(|runtime| runtime.provider().id.clone())
                .filter(|id| inner.enabled.contains(id))
                .filter(|id| {
                    self.refresh_due_at(&inner, id)
                        .is_some_and(|due| due <= now)
                })
                .collect()
        };
        futures::future::join_all(due.iter().map(|id| self.refresh(id, false))).await
    }

    /// How long the scheduler sleeps: one tick, or until the next limit window reset is due.
    fn pause(&self) -> Duration {
        let inner = self.inner.lock();
        let now = (self.clock)();
        inner
            .enabled
            .iter()
            .filter_map(|id| self.refresh_due_at(&inner, id))
            .map(|due| (due - now).to_std().unwrap_or(Duration::ZERO))
            .fold(self.config.tick, Duration::min)
            .max(MIN_PAUSE)
    }

    /// The periodic loop: a pass at launch, then whenever one interval of wall-clock time has passed
    /// since the last batch finished, or when woken (a provider was just enabled). In between, each
    /// provider is asked again right after a limit window in its reading resets.
    pub async fn run(self: Arc<Self>) {
        loop {
            if self.batch_due() {
                self.refresh_all(false).await;
            } else {
                self.refresh_reset_windows().await;
            }
            tokio::select! {
                () = tokio::time::sleep(self.pause()) => {}
                () = self.wake.notified() => {
                    self.refresh_all(false).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use async_trait::async_trait;
    use uc_core::{MetricLine, ProgressFormat};

    fn reset_snapshot(used: f64, credits: f64, when: &str) -> ProviderSnapshot {
        ProviderSnapshot::make(
            &Provider::new(format!("codex@{}", "a".repeat(64)), "Codex"),
            Some("Pro".into()),
            vec![
                MetricLine::progress("Weekly", used, 100.0, ProgressFormat::Percent)
                    .period_ms(Some(604_800_000))
                    .resets_at(Some(at("2026-10-25T10:00:00Z")))
                    .into(),
                MetricLine::values("Rate Limit Resets", vec![uc_core::MetricValue::count(credits, "available")]).into(),
            ],
            at(when),
        )
    }

    #[test]
    fn quota_observer_detects_early_weekly_drop_and_new_banked_credit() {
        let before = reset_snapshot(70.0, 1.0, "2026-10-23T10:00:00Z");
        let after = reset_snapshot(2.0, 1.0, "2026-10-23T10:02:00Z");
        let observed = quota_reset_evidence(Some(&before), &after, after.refreshed_at, false).unwrap();
        assert_eq!(observed.kind, QuotaResetKind::Usage);
        assert_eq!((observed.previous_value, observed.current_value), (70.0, 2.0));
        assert_eq!(observed.previous_observed_at, before.refreshed_at);
        let no_credits_before = reset_snapshot(70.0, 0.0, "2026-10-23T10:00:00Z");
        let no_credits_after = reset_snapshot(0.0, 0.0, "2026-10-23T10:02:00Z");
        assert_eq!(quota_reset_evidence(Some(&no_credits_before), &no_credits_after, after.refreshed_at, false).unwrap().kind, QuotaResetKind::Usage);
        let mut without_next_deadline = after.clone();
        if let MetricLine::Progress(line) = &mut without_next_deadline.lines[0] {
            line.used = 0.0;
            line.resets_at = None;
        }
        assert_eq!(quota_reset_evidence(Some(&before), &without_next_deadline, after.refreshed_at, false).unwrap().kind, QuotaResetKind::Usage);
        let banked = reset_snapshot(70.0, 2.0, "2026-10-23T10:02:00Z");
        let observed = quota_reset_evidence(Some(&before), &banked, banked.refreshed_at, false).unwrap();
        assert_eq!(observed.kind, QuotaResetKind::Banked);
        assert_eq!((observed.previous_value, observed.current_value), (1.0, 2.0));
        assert!(quota_reset_evidence(None, &after, after.refreshed_at, false).is_none());
        assert!(quota_reset_evidence(Some(&before), &after, after.refreshed_at, true).is_none());
    }

    #[test]
    fn quota_observer_rejects_rollover_manual_redemption_and_unreliable_comparisons() {
        let before = reset_snapshot(70.0, 1.0, "2026-10-23T10:00:00Z");
        let after = reset_snapshot(2.0, 1.0, "2026-10-23T10:02:00Z");
        let mut cases = Vec::new();
        let mut changed = after.clone();
        changed.plan = Some("Plus".into());
        cases.push((before.clone(), changed));
        let mut changed = after.clone();
        changed.plan = None;
        cases.push((before.clone(), changed));
        let mut old = before.clone();
        let mut changed = after.clone();
        old.plan = Some("Unknown".into());
        changed.plan = old.plan.clone();
        cases.push((old, changed));
        let mut changed = after.clone();
        changed.account = Some("different@example.test".into());
        cases.push((before.clone(), changed));
        let mut changed = after.clone();
        changed.provider_id = format!("codex@{}", "b".repeat(64));
        cases.push((before.clone(), changed));
        let mut old = before.clone();
        let mut changed = after.clone();
        old.provider_id = "codex".into();
        changed.provider_id = "codex".into();
        cases.push((old, changed));
        cases.push((before.clone(), reset_snapshot(2.0, 0.0, "2026-10-23T10:02:00Z")));
        cases.push((before.clone(), reset_snapshot(60.0, 1.0, "2026-10-23T10:02:00Z")));
        cases.push((reset_snapshot(9.0, 1.0, "2026-10-23T10:00:00Z"), after.clone()));
        cases.push((before.clone(), reset_snapshot(2.0, 1.0, "2026-10-23T10:16:00Z")));
        cases.push((before.clone(), reset_snapshot(2.0, 1.0, "2026-10-23T10:00:00Z")));
        cases.push((before.clone(), reset_snapshot(2.0, 1.0, "2026-10-23T09:59:00Z")));
        for reset in ["2026-10-23T10:01:00Z", "2026-10-23T10:02:30Z"] {
            let mut old = before.clone();
            if let MetricLine::Progress(line) = &mut old.lines[0] {
                line.resets_at = Some(at(reset));
            }
            cases.push((old, after.clone()));
        }
        let mut old = before.clone();
        old.error_category = Some(ErrorCategory::Network);
        cases.push((old, after.clone()));
        let mut changed = after.clone();
        changed.error_category = Some(ErrorCategory::Network);
        cases.push((before.clone(), changed));
        for mode in 0..4 {
            let mut changed = after.clone();
            if mode == 0 {
                changed.lines.pop();
            } else if let MetricLine::Values(line) = &mut changed.lines[1] {
                match mode {
                    1 => line.values[0].number = f64::NAN,
                    2 => line.values[0].number = 1.5,
                    _ => line.values[0].estimated = true,
                }
            }
            cases.push((before.clone(), changed));
        }
        for mode in 0..6 {
            let mut changed = after.clone();
            if let MetricLine::Progress(line) = &mut changed.lines[0] {
                match mode {
                    0 => line.used = f64::NAN,
                    1 => line.used = -1.0,
                    2 => line.limit = 200.0,
                    3 => line.period_duration_ms = Some(18_000_000),
                    4 => line.resets_at = Some(at("2026-10-23T10:01:00Z")),
                    _ => line.format = ProgressFormat::Dollars,
                }
            }
            cases.push((before.clone(), changed));
        }
        for (index, (old, changed)) in cases.iter().enumerate() {
            assert!(quota_reset_evidence(Some(old), changed, changed.refreshed_at, false).is_none(), "case {index}");
        }
        assert!(quota_reset_evidence(Some(&before), &after, after.refreshed_at - chrono::Duration::seconds(1), false).is_none());
        assert!(quota_reset_evidence(Some(&before), &after, after.refreshed_at + chrono::Duration::minutes(6), false).is_none());
    }

    #[test]
    fn quota_evidence_is_retained_bounded_and_cached_across_restart() {
        let clock = TestClock::starting("2026-10-23T10:00:00Z");
        let before = reset_snapshot(70.0, 1.0, "2026-10-23T10:00:00Z");
        let id = before.provider_id.clone();
        let fake = FakeProvider::new(&id, false, false);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snapshots.json");
        let make_engine = || Engine::with_options(
            vec![fake.clone()],
            SnapshotCache::with_options(path.clone(), Duration::from_secs(300), false, clock.clock()),
            EngineConfig::default(), HashMap::new(), None, clock.clock(),
        );
        let engine = make_engine();
        engine.record_success(&id, before, Duration::ZERO, false, 0);
        assert!(engine.snapshots()[&id].quota_reset.is_none());
        clock.set("2026-10-23T10:02:00Z");
        engine.record_success(&id, reset_snapshot(2.0, 1.0, "2026-10-23T10:02:00Z"), Duration::ZERO, false, 0);
        let evidence = engine.snapshots()[&id].quota_reset.clone().unwrap();
        drop(engine);
        let reopened = make_engine();
        assert_eq!(reopened.snapshots()[&id].quota_reset, Some(evidence.clone()));
        clock.set("2026-10-23T10:04:00Z");
        reopened.record_success(&id, reset_snapshot(3.0, 1.0, "2026-10-23T10:04:00Z"), Duration::ZERO, false, 0);
        assert_eq!(reopened.snapshots()[&id].quota_reset, Some(evidence.clone()));
        let previous = reopened.snapshots()[&id].clone();
        let mut changed = reset_snapshot(3.0, 1.0, "2026-10-23T10:06:00Z");
        changed.plan = Some("Plus".into());
        assert!(quota_reset_evidence(Some(&previous), &changed, changed.refreshed_at, false).is_none());
        clock.set("2026-10-31T10:04:00Z");
        reopened.record_success(&id, reset_snapshot(3.0, 1.0, "2026-10-31T10:04:00Z"), Duration::ZERO, false, 0);
        assert!(reopened.snapshots()[&id].quota_reset.is_none());
        let metadata_engine = make_engine();
        metadata_engine.inner.lock().snapshots.insert(id.clone(), previous.clone());
        clock.set("2026-10-23T10:06:00Z");
        changed.plan_checked_at = Some(changed.refreshed_at);
        metadata_engine.reconcile_plan(&id, &changed, 0);
        assert!(metadata_engine.snapshots()[&id].quota_reset.is_none());
    }

    struct FakeProvider {
        provider: Provider,
        calls: AtomicUsize,
        active: AtomicUsize,
        fail: AtomicBool,
        hang: AtomicBool,
    }

    impl FakeProvider {
        fn new(id: &str, fail: bool, hang: bool) -> Arc<Self> {
            Arc::new(Self {
                provider: Provider::new(id, id),
                calls: AtomicUsize::new(0),
                active: AtomicUsize::new(0),
                fail: AtomicBool::new(fail),
                hang: AtomicBool::new(hang),
            })
        }
    }

    struct ActiveCall<'a>(&'a AtomicUsize);

    impl Drop for ActiveCall<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl ProviderRuntime for FakeProvider {
        fn provider(&self) -> &Provider {
            &self.provider
        }

        fn widget_descriptors(&self) -> Vec<WidgetDescriptor> {
            vec![WidgetDescriptor::percent(
                format!("{}.session", self.provider.id),
                &self.provider,
                "Session",
                None,
                None,
            )]
        }

        async fn refresh(&self, _context: RefreshContext) -> ProviderSnapshot {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.active.fetch_add(1, Ordering::SeqCst);
            let _active = ActiveCall(&self.active);
            if self.hang.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
            if self.fail.load(Ordering::SeqCst) {
                return ProviderSnapshot::error_message(
                    &self.provider,
                    "Not logged in",
                    Some(ErrorCategory::NotLoggedIn),
                );
            }
            let line = MetricLine::progress("Session", 10.0, 100.0, ProgressFormat::Percent).into();
            ProviderSnapshot::make(&self.provider, Some("Pro".into()), vec![line], Utc::now())
        }

        async fn has_local_credentials(&self) -> bool {
            true
        }
    }

    fn engine(
        runtimes: Vec<Arc<dyn ProviderRuntime>>,
        config: EngineConfig,
    ) -> (Engine, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let cache = SnapshotCache::new(dir.path().join("cache.json"), config.refresh_interval);
        (Engine::new(runtimes, cache, config), dir)
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    /// A clock the test moves by hand, shared by the engine, its cache and the provider.
    struct TestClock(Arc<Mutex<DateTime<Utc>>>);

    impl TestClock {
        fn starting(text: &str) -> Self {
            Self(Arc::new(Mutex::new(at(text))))
        }

        fn clock(&self) -> Clock {
            let now = self.0.clone();
            Arc::new(move || *now.lock())
        }

        fn set(&self, text: &str) {
            *self.0.lock() = at(text);
        }
    }

    /// A Claude-like provider whose five-hour Session window resets at a set moment.
    struct WindowProvider {
        provider: Provider,
        clock: Clock,
        used: Mutex<f64>,
        resets_at: Mutex<Option<DateTime<Utc>>>,
        fail: AtomicBool,
        refuse: AtomicBool,
        calls: AtomicUsize,
    }

    impl WindowProvider {
        fn new(clock: Clock, used: f64, resets_at: &str) -> Arc<Self> {
            Arc::new(Self {
                provider: Provider::new("claude", "Claude"),
                clock,
                used: Mutex::new(used),
                resets_at: Mutex::new(Some(at(resets_at))),
                fail: AtomicBool::new(false),
                refuse: AtomicBool::new(false),
                calls: AtomicUsize::new(0),
            })
        }

        fn roll_over(&self, used: f64, resets_at: &str) {
            *self.used.lock() = used;
            *self.resets_at.lock() = Some(at(resets_at));
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl ProviderRuntime for WindowProvider {
        fn provider(&self) -> &Provider {
            &self.provider
        }

        fn widget_descriptors(&self) -> Vec<WidgetDescriptor> {
            Vec::new()
        }

        async fn refresh(&self, _context: RefreshContext) -> ProviderSnapshot {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.refuse.load(Ordering::SeqCst) {
                let mut snapshot = ProviderSnapshot::error_message(
                    &self.provider,
                    "Usage updates are rate limited. Try again later.",
                    Some(ErrorCategory::RateLimited),
                );
                snapshot.refreshed_at = (self.clock)();
                return snapshot;
            }
            if self.fail.load(Ordering::SeqCst) {
                let mut snapshot = ProviderSnapshot::error_message(
                    &self.provider,
                    "Network unavailable",
                    Some(ErrorCategory::Network),
                );
                snapshot.refreshed_at = (self.clock)();
                return snapshot;
            }
            let line =
                MetricLine::progress("Session", *self.used.lock(), 100.0, ProgressFormat::Percent)
                    .period_ms(Some(5 * 3_600_000))
                    .resets_at(*self.resets_at.lock())
                    .into();
            ProviderSnapshot::make(
                &self.provider,
                Some("Max 20x".into()),
                vec![line],
                (self.clock)(),
            )
        }

        async fn has_local_credentials(&self) -> bool {
            true
        }
    }

    fn clocked_engine(
        runtimes: Vec<Arc<dyn ProviderRuntime>>,
        clock: &TestClock,
    ) -> (Engine, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let config = EngineConfig::default();
        let cache = SnapshotCache::with_options(
            dir.path().join("cache.json"),
            config.refresh_interval,
            false,
            clock.clock(),
        );
        let engine =
            Engine::with_options(runtimes, cache, config, HashMap::new(), None, clock.clock());
        (engine, dir)
    }

    fn session_used(engine: &Engine) -> f64 {
        match engine.snapshots()["claude"].line("Session") {
            Some(MetricLine::Progress(line)) => line.used,
            other => panic!("no Session meter: {other:?}"),
        }
    }

    struct SnapshotProvider {
        provider: Provider,
        snapshot: Mutex<ProviderSnapshot>,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl ProviderRuntime for SnapshotProvider {
        fn provider(&self) -> &Provider {
            &self.provider
        }

        fn widget_descriptors(&self) -> Vec<WidgetDescriptor> {
            Vec::new()
        }

        async fn refresh(&self, _context: RefreshContext) -> ProviderSnapshot {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.snapshot.lock().clone()
        }

        async fn has_local_credentials(&self) -> bool {
            true
        }
    }

    struct BlockedPeriodRead {
        provider: Provider,
        snapshot: ProviderSnapshot,
        started: Notify,
        finish: Notify,
    }

    #[async_trait]
    impl ProviderRuntime for BlockedPeriodRead {
        fn provider(&self) -> &Provider {
            &self.provider
        }

        fn widget_descriptors(&self) -> Vec<WidgetDescriptor> {
            Vec::new()
        }

        async fn refresh(&self, _: RefreshContext) -> ProviderSnapshot {
            let snapshot = self.snapshot.clone();
            self.started.notify_one();
            self.finish.notified().await;
            snapshot
        }

        async fn has_local_credentials(&self) -> bool {
            true
        }
    }

    fn subscription_snapshot(
        plan: &str,
        checked_at: &str,
        ends_at: Option<&str>,
        failed: bool,
    ) -> ProviderSnapshot {
        let provider = Provider::new("claude", "Claude");
        let mut snapshot = if failed {
            ProviderSnapshot::error_message(
                &provider,
                "Usage updates are rate limited",
                Some(ErrorCategory::RateLimited),
            )
        } else {
            ProviderSnapshot::make(
                &provider,
                Some(plan.into()),
                vec![MetricLine::progress("Session", 80.0, 100.0, ProgressFormat::Percent).into()],
                at(checked_at),
            )
        };
        snapshot.plan = Some(plan.into());
        snapshot.refreshed_at = at(checked_at);
        snapshot.plan_checked_at = Some(at(checked_at));
        snapshot.plan_term = ends_at.map(|ends_at| PlanTerm::Stated {
            ends_at: at(ends_at),
            checked_at: Some(at(checked_at)),
        });
        snapshot
    }

    fn snapshot_provider(snapshot: ProviderSnapshot) -> Arc<SnapshotProvider> {
        Arc::new(SnapshotProvider {
            provider: Provider::new(&snapshot.provider_id, &snapshot.display_name),
            snapshot: Mutex::new(snapshot),
            calls: AtomicUsize::new(0),
        })
    }

    #[tokio::test]
    async fn a_failed_first_read_retries_at_backoff_without_waiting_for_the_next_batch() {
        for id in ["claude", "codex", "copilot", "generic-provider"] {
            let clock = TestClock::starting("2026-10-09T00:00:00Z");
            let mut failed = subscription_snapshot("Free", "2026-10-09T00:00:00Z", None, true);
            failed.provider_id = id.into();
            failed.plan_checked_at = None;
            failed.error_category = Some(ErrorCategory::Network);
            let provider = snapshot_provider(failed);
            let (engine, _dir) = clocked_engine(vec![provider.clone()], &clock);
            assert_eq!(
                engine.refresh_all(false).await,
                vec![RefreshOutcome::Failed]
            );
            assert!(engine.snapshots().is_empty());
            let mut current = subscription_snapshot("Free", "2026-10-09T00:01:00Z", None, false);
            current.provider_id = id.into();
            *provider.snapshot.lock() = current;
            clock.set("2026-10-09T00:00:59Z");
            assert!(engine.refresh_reset_windows().await.is_empty());
            assert_eq!(engine.pause(), Duration::from_secs(1));
            clock.set("2026-10-09T00:01:00Z");
            assert!(!engine.batch_due());
            assert_eq!(
                engine.refresh_reset_windows().await,
                vec![RefreshOutcome::Refreshed]
            );
            assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
            assert!(engine.error_message(id).is_none());
        }
    }

    #[tokio::test]
    async fn an_expired_failure_backoff_retries_instead_of_reusing_a_fresh_last_good_cache() {
        let clock = TestClock::starting("2026-10-09T00:00:00Z");
        let provider = snapshot_provider(subscription_snapshot(
            "Plus",
            "2026-10-09T00:00:00Z",
            None,
            false,
        ));
        let (engine, _dir) = clocked_engine(vec![provider.clone()], &clock);
        engine.refresh_all(false).await;
        clock.set("2026-10-09T00:00:10Z");
        let mut failed = subscription_snapshot("Plus", "2026-10-09T00:00:10Z", None, true);
        failed.plan_checked_at = None;
        failed.error_category = Some(ErrorCategory::Network);
        *provider.snapshot.lock() = failed;
        assert_eq!(engine.refresh("claude", true).await, RefreshOutcome::Failed);
        clock.set("2026-10-09T00:01:10Z");
        let mut current = subscription_snapshot("Plus", "2026-10-09T00:01:10Z", None, false);
        current.lines =
            vec![MetricLine::progress("Session", 90.0, 100.0, ProgressFormat::Percent).into()];
        *provider.snapshot.lock() = current;
        assert!(engine.cache.fresh_snapshot("claude").is_some());
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::Refreshed
        );
        assert_eq!(session_used(&engine), 90.0);
        assert!(engine.error_message("claude").is_none());
        assert!(engine.refresh_reset_windows().await.is_empty());
        assert_eq!(provider.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn an_automatic_retry_respects_the_full_rate_limit_backoff_without_a_snapshot() {
        let clock = TestClock::starting("2026-10-09T00:00:00Z");
        let mut failed = subscription_snapshot("Free", "2026-10-09T00:00:00Z", None, true);
        failed.plan_checked_at = None;
        let provider = snapshot_provider(failed);
        let (engine, _dir) = clocked_engine(vec![provider.clone()], &clock);
        engine.refresh("claude", false).await;
        *provider.snapshot.lock() =
            subscription_snapshot("Free", "2026-10-09T00:05:00Z", None, false);
        for moment in ["2026-10-09T00:01:00Z", "2026-10-09T00:04:59Z"] {
            clock.set(moment);
            assert!(engine.refresh_reset_windows().await.is_empty());
            assert_eq!(
                engine.refresh("claude", false).await,
                RefreshOutcome::BackedOff
            );
            assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        }
        clock.set("2026-10-09T00:05:00Z");
        assert_eq!(
            engine.refresh_reset_windows().await,
            vec![RefreshOutcome::Refreshed]
        );
        assert!(!engine.rate_limited("claude"));
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn fresh_subscription_survives_usage_failure_and_clears_expired_paid_period() {
        let clock = TestClock::starting("2026-10-09T00:00:00Z");
        let provider = snapshot_provider(subscription_snapshot(
            "Plus",
            "2026-10-09T00:00:00Z",
            Some("2026-10-09T00:01:00Z"),
            false,
        ));
        let (engine, _dir) = clocked_engine(vec![provider.clone()], &clock);
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::Refreshed
        );
        let previous = engine.snapshots()["claude"].clone();
        clock.set("2026-10-09T00:01:00Z");
        *provider.snapshot.lock() =
            subscription_snapshot("Free", "2026-10-09T00:01:00Z", None, true);
        assert_eq!(engine.refresh("claude", true).await, RefreshOutcome::Failed);
        let current = engine.snapshots()["claude"].clone();
        assert_eq!(current.plan.as_deref(), Some("Free"));
        assert_eq!(current.plan_term, None);
        assert_eq!(current.plan_checked_at, Some(at("2026-10-09T00:01:00Z")));
        assert_eq!(current.lines, previous.lines);
        assert_eq!(current.refreshed_at, previous.refreshed_at);
        assert!(engine.state().providers["claude"].error.is_some());
        assert!(engine.rate_limited("claude"));
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::BackedOff
        );
        assert_eq!(
            engine.cache.load_snapshots(&["claude".into()])["claude"],
            current
        );
        clock.set("2026-10-09T00:05:00Z");
        assert!(engine.cache.fresh_snapshot("claude").is_none());
        *provider.snapshot.lock() = subscription_snapshot(
            "Plus",
            "2026-10-09T00:05:00Z",
            Some("2026-11-09T00:05:00Z"),
            true,
        );
        assert_eq!(engine.refresh("claude", true).await, RefreshOutcome::Failed);
        assert_eq!(engine.snapshots()["claude"].plan.as_deref(), Some("Plus"));
        assert_eq!(
            engine.snapshots()["claude"].refreshed_at,
            previous.refreshed_at
        );
        assert!(engine.cache.fresh_snapshot("claude").is_none());
    }

    #[tokio::test]
    async fn a_billing_refresh_updates_the_term_while_the_same_profile_and_quota_backoff_are_cached()
     {
        let clock = TestClock::starting("2026-10-10T00:00:00Z");
        let provider = snapshot_provider(subscription_snapshot(
            "Max 20x",
            "2026-10-10T00:00:00Z",
            None,
            false,
        ));
        let (engine, _dir) = clocked_engine(vec![provider.clone()], &clock);
        engine.refresh("claude", true).await;
        let previous = engine.snapshots()["claude"].clone();
        clock.set("2026-10-10T00:01:00Z");
        let updated = subscription_snapshot(
            "Max 20x",
            "2026-10-10T00:00:00Z",
            Some("2026-11-03T07:03:48Z"),
            true,
        );
        *provider.snapshot.lock() = updated.clone();
        assert_eq!(engine.refresh("claude", true).await, RefreshOutcome::Failed);
        assert_eq!(engine.snapshots()["claude"].plan_term, updated.plan_term);
        assert_eq!(engine.snapshots()["claude"].lines, previous.lines);
        assert_eq!(
            engine.snapshots()["claude"].refreshed_at,
            previous.refreshed_at
        );
        *provider.snapshot.lock() =
            subscription_snapshot("Max 20x", "2026-10-10T00:00:00Z", None, true);
        engine.refresh("claude", true).await;
        assert_eq!(engine.snapshots()["claude"].plan_term, updated.plan_term);
        assert_eq!(
            engine.snapshots()["claude"].plan_checked_at,
            previous.plan_checked_at
        );
    }

    #[tokio::test]
    async fn a_network_failure_after_profile_expiry_preserves_the_confirmed_term() {
        let clock = TestClock::starting("2026-10-10T00:00:00Z");
        let confirmed = subscription_snapshot(
            "Pro",
            "2026-10-10T00:00:00Z",
            Some("2026-11-10T00:00:00Z"),
            false,
        );
        let provider = snapshot_provider(confirmed.clone());
        let (engine, _dir) = clocked_engine(vec![provider.clone()], &clock);
        engine.refresh("claude", true).await;
        clock.set("2026-10-10T00:06:00Z");
        let mut failed = subscription_snapshot("Pro", "2026-10-10T00:00:00Z", None, true);
        failed.refreshed_at = at("2026-10-10T00:06:00Z");
        failed.error_category = Some(ErrorCategory::Network);
        for term in [
            None,
            Some(PlanTerm::MonthlyFrom {
                started_at: confirmed.refreshed_at,
                checked_at: confirmed.plan_checked_at,
            }),
        ] {
            failed.plan_term = term;
            *provider.snapshot.lock() = failed.clone();
            assert_eq!(engine.refresh("claude", true).await, RefreshOutcome::Failed);
            assert_eq!(engine.snapshots()["claude"].plan_term, confirmed.plan_term);
            assert_eq!(
                engine.cache.load_snapshots(&["claude".into()])["claude"].plan_term,
                confirmed.plan_term
            );
        }
    }

    #[test]
    fn repeated_zero_relative_resets_share_one_recheck_window() {
        let clock = TestClock::starting("2026-10-10T00:00:00Z");
        let (engine, _dir) = clocked_engine(vec![], &clock);
        for seconds in [0, 30, 60, 90, 120, 150] {
            let mut snapshot = reset_snapshot(10.0, 1.0, "2026-10-10T00:00:00Z");
            snapshot.refreshed_at += chrono::Duration::seconds(seconds);
            let MetricLine::Progress(line) = &mut snapshot.lines[0] else {
                unreachable!()
            };
            line.resets_at = Some(snapshot.refreshed_at);
            let id = snapshot.provider_id.clone();
            engine.record_success(&id, snapshot, Duration::ZERO, false, 0);
            assert_eq!(
                reset_deadline(&engine.snapshots()[&id], &engine.config).is_some(),
                seconds < 120
            );
        }
    }

    #[tokio::test]
    async fn unconfirmed_or_older_subscription_failure_cannot_replace_last_good_metadata() {
        let clock = TestClock::starting("2026-10-09T00:00:00Z");
        let provider = snapshot_provider(subscription_snapshot(
            "Plus",
            "2026-10-09T00:00:00Z",
            Some("2026-11-09T00:00:00Z"),
            false,
        ));
        let (engine, _dir) = clocked_engine(vec![provider.clone()], &clock);
        engine.refresh("claude", false).await;
        let previous = engine.snapshots()["claude"].clone();
        for checked_at in [
            None,
            Some("2026-10-08T00:00:00Z"),
            Some("2026-10-09T00:00:00Z"),
        ] {
            let mut failed = subscription_snapshot("Free", "2026-10-09T00:01:00Z", None, true);
            failed.plan_checked_at = checked_at.map(at);
            *provider.snapshot.lock() = failed;
            assert_eq!(engine.refresh("claude", true).await, RefreshOutcome::Failed);
            assert_eq!(engine.snapshots()["claude"], previous);
            assert!(engine.state().providers["claude"].error.is_some());
        }
    }

    #[tokio::test]
    async fn definitive_auth_failure_clears_only_the_saved_paid_period_and_metadata_can_restore_it()
    {
        for category in [
            ErrorCategory::NotLoggedIn,
            ErrorCategory::AuthExpired,
            ErrorCategory::AuthInvalid,
        ] {
            let clock = TestClock::starting("2026-10-10T00:00:00Z");
            let mut paid = subscription_snapshot(
                "Max 20x",
                "2026-10-10T00:00:00Z",
                Some("2026-11-03T00:00:00Z"),
                false,
            );
            paid.usage_history = Some(ProviderUsageHistory {
                series: uc_core::DailyUsageSeries {
                    daily: vec![uc_core::DailyUsageEntry {
                        date: "2026-10-10".into(),
                        total_tokens: 1_234,
                        token_usage: None,
                        cost_usd: Some(0.25),
                    }],
                },
                ..ProviderUsageHistory::default()
            });
            let mut failed = ProviderSnapshot::error_message(
                &Provider::new("claude", "Claude"),
                "Authentication failed",
                Some(category),
            );
            failed.refreshed_at = at("2026-10-10T00:01:00Z");
            let provider = snapshot_provider(failed);
            let dir = tempfile::tempdir().unwrap();
            let config = EngineConfig::default();
            let cache = SnapshotCache::with_options(
                dir.path().join("cache.json"),
                config.refresh_interval,
                false,
                clock.clock(),
            );
            cache.store(&paid, Some("paid-account"));
            let engine = Engine::with_options(
                vec![provider.clone()],
                cache,
                config.clone(),
                HashMap::from([("claude".into(), "paid-account".into())]),
                None,
                clock.clock(),
            );
            assert_eq!(engine.snapshots()["claude"], paid);
            clock.set("2026-10-10T00:01:00Z");
            assert_eq!(engine.refresh("claude", true).await, RefreshOutcome::Failed);
            let mut expected = paid.clone();
            expected.plan_term = None;
            assert_eq!(engine.snapshots()["claude"], expected);
            assert_eq!(
                engine.state().providers["claude"].error.as_deref(),
                Some("Authentication failed")
            );
            let persisted = SnapshotCache::with_options(
                dir.path().join("cache.json"),
                config.refresh_interval,
                false,
                clock.clock(),
            );
            assert_eq!(
                persisted.load_snapshots(&["claude".into()])["claude"],
                expected
            );
            assert_eq!(
                persisted.produced_by_identity_key("claude").as_deref(),
                Some("paid-account")
            );
            clock.set("2026-10-10T00:02:00Z");
            let mut current = subscription_snapshot(
                "Max 20x",
                "2026-10-10T00:02:00Z",
                Some("2026-11-03T00:00:00Z"),
                false,
            );
            current.usage_history = paid.usage_history.clone();
            *provider.snapshot.lock() = current.clone();
            assert_eq!(
                engine.refresh("claude", true).await,
                RefreshOutcome::Refreshed
            );
            assert_eq!(engine.snapshots()["claude"], current);
            assert_eq!(
                persisted.load_snapshots(&["claude".into()])["claude"],
                current
            );
            assert!(engine.error_message("claude").is_none());
        }
    }

    #[tokio::test]
    async fn an_in_flight_refresh_cannot_restore_a_revoked_paid_period() {
        for failed in [false, true] {
            let clock = TestClock::starting("2026-10-10T00:01:00Z");
            let paid = subscription_snapshot(
                "Plus",
                "2026-10-10T00:00:00Z",
                Some("2026-11-01T00:00:00Z"),
                false,
            );
            let provider = Arc::new(BlockedPeriodRead {
                provider: Provider::new("claude", "Claude"),
                snapshot: subscription_snapshot(
                    "Plus",
                    "2026-10-10T00:01:00Z",
                    Some("2026-11-01T00:00:00Z"),
                    failed,
                ),
                started: Notify::new(),
                finish: Notify::new(),
            });
            let dir = tempfile::tempdir().unwrap();
            let config = EngineConfig::default();
            let cache = SnapshotCache::with_options(
                dir.path().join("cache.json"),
                config.refresh_interval,
                false,
                clock.clock(),
            );
            cache.store(&paid, Some("paid-account"));
            let engine = Arc::new(Engine::with_options(
                vec![provider.clone()],
                cache,
                config.clone(),
                HashMap::from([("claude".into(), "paid-account".into())]),
                None,
                clock.clock(),
            ));
            let running = engine.clone();
            let refresh = tokio::spawn(async move { running.refresh("claude", true).await });
            tokio::time::timeout(Duration::from_secs(5), provider.started.notified())
                .await
                .unwrap();
            assert!(engine.invalidate_plan_term("claude"));
            assert_eq!(
                engine.refresh("claude", true).await,
                RefreshOutcome::Skipped
            );
            provider.finish.notify_one();
            let outcome = refresh.await.unwrap();
            assert_eq!(
                outcome,
                if failed {
                    RefreshOutcome::Failed
                } else {
                    RefreshOutcome::Refreshed
                }
            );
            assert_eq!(engine.snapshots()["claude"].plan_term, None);
            let persisted = SnapshotCache::with_options(
                dir.path().join("cache.json"),
                config.refresh_interval,
                false,
                clock.clock(),
            );
            assert_eq!(
                persisted.load_snapshots(&["claude".into()])["claude"].plan_term,
                None
            );
            assert_eq!(
                persisted.produced_by_identity_key("claude").as_deref(),
                Some("paid-account")
            );
        }
    }

    #[tokio::test]
    async fn billing_revocation_clears_the_cached_period_during_rate_limiting_without_reconfirming_plan()
     {
        let clock = TestClock::starting("2026-10-10T00:00:00Z");
        let paid = subscription_snapshot(
            "Plus",
            "2026-10-10T00:00:00Z",
            Some("2026-11-01T00:00:00Z"),
            false,
        );
        let mut failed = ProviderSnapshot::error_message(
            &Provider::new("claude", "Claude"),
            "Rate limited",
            Some(ErrorCategory::RateLimited),
        );
        failed.refreshed_at = at("2026-10-10T00:01:00Z");
        let provider = snapshot_provider(failed);
        let dir = tempfile::tempdir().unwrap();
        let config = EngineConfig::default();
        let cache = SnapshotCache::with_options(
            dir.path().join("cache.json"),
            config.refresh_interval,
            false,
            clock.clock(),
        );
        cache.store(&paid, Some("paid-account"));
        let engine = Engine::with_options(
            vec![provider],
            cache,
            config.clone(),
            HashMap::from([("claude".into(), "paid-account".into())]),
            None,
            clock.clock(),
        );
        assert!(engine.invalidate_plan_term("claude"));
        assert!(!engine.invalidate_plan_term("claude"));
        assert!(!engine.invalidate_plan_term("unknown"));
        clock.set("2026-10-10T00:01:00Z");
        assert_eq!(engine.refresh("claude", true).await, RefreshOutcome::Failed);
        let mut expected = paid;
        expected.plan_term = None;
        assert_eq!(engine.snapshots()["claude"], expected);
        let persisted = SnapshotCache::with_options(
            dir.path().join("cache.json"),
            config.refresh_interval,
            false,
            clock.clock(),
        );
        assert_eq!(
            persisted.load_snapshots(&["claude".into()])["claude"],
            expected
        );
        assert_eq!(
            persisted.produced_by_identity_key("claude").as_deref(),
            Some("paid-account")
        );
    }

    #[tokio::test]
    async fn transient_usage_failure_preserves_the_saved_paid_period() {
        for category in [ErrorCategory::Network, ErrorCategory::RateLimited] {
            let clock = TestClock::starting("2026-10-10T00:00:00Z");
            let paid = subscription_snapshot(
                "Max 20x",
                "2026-10-10T00:00:00Z",
                Some("2026-11-03T00:00:00Z"),
                false,
            );
            let provider = snapshot_provider(paid.clone());
            let (engine, dir) = clocked_engine(vec![provider.clone()], &clock);
            assert_eq!(
                engine.refresh("claude", false).await,
                RefreshOutcome::Refreshed
            );
            let mut failed = ProviderSnapshot::error_message(
                &Provider::new("claude", "Claude"),
                "Usage refresh failed",
                Some(category),
            );
            failed.refreshed_at = at("2026-10-10T00:01:00Z");
            *provider.snapshot.lock() = failed;
            clock.set("2026-10-10T00:01:00Z");
            assert_eq!(engine.refresh("claude", true).await, RefreshOutcome::Failed);
            assert_eq!(engine.snapshots()["claude"], paid);
            let persisted = SnapshotCache::with_options(
                dir.path().join("cache.json"),
                EngineConfig::default().refresh_interval,
                false,
                clock.clock(),
            );
            assert_eq!(persisted.load_snapshots(&["claude".into()])["claude"], paid);
            assert!(engine.error_message("claude").is_some());
        }
    }

    #[tokio::test]
    async fn metadata_only_failure_without_previous_usage_stays_an_error_and_is_not_cached() {
        let clock = TestClock::starting("2026-10-09T00:00:00Z");
        let snapshot = subscription_snapshot("Free", "2026-10-09T00:00:00Z", None, true);
        let provider = snapshot_provider(snapshot.clone());
        let (engine, _dir) = clocked_engine(vec![provider], &clock);
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::Failed
        );
        assert_eq!(engine.snapshots()["claude"], snapshot);
        assert!(
            engine.snapshots()["claude"]
                .lines
                .iter()
                .all(MetricLine::is_error)
        );
        assert!(engine.cache.load_snapshots(&["claude".into()]).is_empty());
        assert!(engine.cache.fresh_snapshot("claude").is_none());
    }

    #[tokio::test]
    async fn stated_subscription_expiry_refreshes_before_interval_and_respects_backoff() {
        let clock = TestClock::starting("2026-10-09T00:00:00Z");
        let provider = snapshot_provider(subscription_snapshot(
            "Plus",
            "2026-10-09T00:00:00Z",
            Some("2026-10-09T00:01:00Z"),
            false,
        ));
        let (engine, _dir) = clocked_engine(vec![provider.clone()], &clock);
        engine.refresh("claude", false).await;
        clock.set("2026-10-09T00:00:30Z");
        let mut failed = subscription_snapshot("Plus", "2026-10-09T00:00:30Z", None, true);
        failed.plan_checked_at = None;
        *provider.snapshot.lock() = failed;
        engine.refresh("claude", true).await;
        clock.set("2026-10-09T00:01:00Z");
        assert!(engine.refresh_reset_windows().await.is_empty());
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
        clock.set("2026-10-09T00:05:30Z");
        *provider.snapshot.lock() =
            subscription_snapshot("Free", "2026-10-09T00:05:30Z", None, false);
        assert_eq!(
            engine.refresh_reset_windows().await,
            vec![RefreshOutcome::Refreshed]
        );
        assert_eq!(engine.snapshots()["claude"].plan.as_deref(), Some("Free"));
        assert_eq!(provider.calls.load(Ordering::SeqCst), 3);
        assert!(engine.refresh_reset_windows().await.is_empty());
    }

    #[tokio::test]
    async fn failed_expiry_recheck_deduplicates_the_boundary_and_retries_after_backoff() {
        let clock = TestClock::starting("2026-10-09T00:00:00Z");
        let provider = snapshot_provider(subscription_snapshot(
            "Plus",
            "2026-10-09T00:00:00Z",
            Some("2026-10-09T00:01:00Z"),
            false,
        ));
        let (engine, _dir) = clocked_engine(vec![provider.clone()], &clock);
        engine.refresh("claude", false).await;
        clock.set("2026-10-09T00:01:00Z");
        let mut failed = subscription_snapshot("Plus", "2026-10-09T00:01:00Z", None, true);
        failed.plan_checked_at = None;
        *provider.snapshot.lock() = failed;
        assert_eq!(
            engine.refresh_reset_windows().await,
            vec![RefreshOutcome::Failed]
        );
        clock.set("2026-10-09T00:05:59Z");
        assert!(engine.refresh_reset_windows().await.is_empty());
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            engine.reset_refresh_at(&engine.inner.lock(), "claude"),
            None
        );
        clock.set("2026-10-09T00:06:00Z");
        assert_eq!(
            engine.refresh_reset_windows().await,
            vec![RefreshOutcome::Failed]
        );
        assert!(engine.refresh_reset_windows().await.is_empty());
        assert_eq!(provider.calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn monthly_subscription_estimates_do_not_schedule_an_expiration() {
        let clock = TestClock::starting("2026-10-09T00:00:00Z");
        let provider = snapshot_provider(subscription_snapshot(
            "Pro",
            "2026-10-09T00:00:00Z",
            None,
            false,
        ));
        let (engine, _dir) = clocked_engine(vec![provider], &clock);
        let mut snapshot = subscription_snapshot("Pro", "2026-10-09T00:00:00Z", None, false);
        snapshot.plan_term = Some(PlanTerm::MonthlyFrom {
            started_at: at("2026-09-09T00:01:00Z"),
            checked_at: snapshot.plan_checked_at,
        });
        engine
            .inner
            .lock()
            .snapshots
            .insert("claude".into(), snapshot);
        assert_eq!(
            engine.reset_refresh_at(&engine.inner.lock(), "claude"),
            None
        );
    }

    #[test]
    fn earlier_usage_reset_attempt_does_not_suppress_a_later_subscription_boundary() {
        let clock = TestClock::starting("2026-10-09T00:00:00Z");
        let provider = snapshot_provider(subscription_snapshot(
            "Plus",
            "2026-10-09T00:00:00Z",
            Some("2026-10-09T00:02:00Z"),
            false,
        ));
        let (engine, _dir) = clocked_engine(vec![provider], &clock);
        let mut snapshot = subscription_snapshot(
            "Plus",
            "2026-10-09T00:00:00Z",
            Some("2026-10-09T00:02:00Z"),
            false,
        );
        snapshot.lines = vec![
            MetricLine::progress("Session", 80.0, 100.0, ProgressFormat::Percent)
                .resets_at(Some(at("2026-10-09T00:01:00Z")))
                .into(),
        ];
        let mut inner = engine.inner.lock();
        inner.snapshots.insert("claude".into(), snapshot);
        inner
            .attempted_at
            .insert("claude".into(), at("2026-10-09T00:01:05Z"));
        assert_eq!(
            engine.reset_refresh_at(&inner, "claude"),
            Some(at("2026-10-09T00:02:00Z"))
        );
    }

    #[tokio::test]
    async fn metadata_failure_does_not_make_a_persisted_usage_snapshot_fresh_in_a_new_session() {
        let clock = TestClock::starting("2026-10-09T00:00:00Z");
        let provider = snapshot_provider(subscription_snapshot(
            "Plus",
            "2026-10-09T00:00:00Z",
            None,
            false,
        ));
        let (previous_engine, dir) = clocked_engine(vec![provider.clone()], &clock);
        previous_engine.refresh("claude", false).await;
        clock.set("2026-10-09T00:01:00Z");
        *provider.snapshot.lock() =
            subscription_snapshot("Free", "2026-10-09T00:01:00Z", None, true);
        let config = EngineConfig::default();
        let cache = SnapshotCache::with_options(
            dir.path().join("cache.json"),
            config.refresh_interval,
            false,
            clock.clock(),
        );
        let engine = Engine::with_options(
            vec![provider],
            cache,
            config,
            HashMap::new(),
            None,
            clock.clock(),
        );
        assert!(engine.cache.fresh_snapshot("claude").is_none());
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::Failed
        );
        assert_eq!(engine.snapshots()["claude"].plan.as_deref(), Some("Free"));
        assert!(engine.cache.fresh_snapshot("claude").is_none());
        assert_eq!(
            engine.cache.load_snapshots(&["claude".into()])["claude"]
                .plan
                .as_deref(),
            Some("Free")
        );
    }

    #[tokio::test]
    async fn a_window_reset_is_read_again_seconds_after_it_instead_of_at_the_interval() {
        let clock = TestClock::starting("2026-09-27T06:09:08Z");
        let claude = WindowProvider::new(clock.clock(), 100.0, "2026-09-27T06:10:00.119Z");
        let (engine, _dir) = clocked_engine(vec![claude.clone()], &clock);
        assert_eq!(
            engine.refresh_all(false).await,
            vec![RefreshOutcome::Refreshed]
        );

        clock.set("2026-09-27T06:10:01Z");
        assert_eq!(
            engine.refresh_all(false).await,
            vec![RefreshOutcome::CacheHit]
        );
        assert_eq!(engine.pause(), Duration::from_millis(4_119));

        claude.roll_over(2.0, "2026-09-27T11:09:59.612Z");
        clock.set("2026-09-27T06:10:05.119Z");
        assert_eq!(
            engine.refresh_reset_windows().await,
            vec![RefreshOutcome::Refreshed]
        );
        assert_eq!(session_used(&engine), 2.0);
        assert_eq!(claude.calls(), 2);

        clock.set("2026-09-27T06:10:20Z");
        assert!(engine.refresh_reset_windows().await.is_empty());
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::CacheHit
        );
        assert_eq!(engine.pause(), EngineConfig::default().tick);
        assert_eq!(
            engine.state().last_refresh_at,
            Some(at("2026-09-27T06:10:01Z")),
            "a reset refresh leaves the interval schedule alone"
        );
    }

    #[tokio::test]
    async fn a_card_in_use_is_read_past_its_cache_but_not_past_a_backoff() {
        let clock = TestClock::starting("2026-09-29T02:30:00Z");
        let claude = WindowProvider::new(clock.clock(), 60.0, "2026-09-29T04:50:00Z");
        let (engine, _dir) = clocked_engine(vec![claude.clone()], &clock);
        engine.refresh_all(false).await;

        claude.roll_over(70.0, "2026-09-29T04:50:00Z");
        clock.set("2026-09-29T02:30:30Z");
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::CacheHit
        );
        assert_eq!(
            engine
                .refresh_on_the_clock("claude", Duration::from_secs(30))
                .await,
            RefreshOutcome::Refreshed
        );
        assert_eq!(session_used(&engine), 70.0);

        claude.fail.store(true, Ordering::SeqCst);
        clock.set("2026-09-29T02:31:00Z");
        assert_eq!(
            engine
                .refresh_on_the_clock("claude", Duration::from_secs(30))
                .await,
            RefreshOutcome::Failed
        );
        clock.set("2026-09-29T02:31:30Z");
        assert_eq!(
            engine
                .refresh_on_the_clock("claude", Duration::from_secs(30))
                .await,
            RefreshOutcome::BackedOff
        );
        assert_eq!(claude.calls(), 3);
        assert_eq!(session_used(&engine), 70.0, "the last good reading stays");
    }

    #[tokio::test]
    async fn a_card_refused_for_asking_too_often_is_left_alone_for_five_minutes() {
        let clock = TestClock::starting("2026-09-29T03:35:00Z");
        let claude = WindowProvider::new(clock.clock(), 60.0, "2026-09-29T07:50:00Z");
        let (engine, _dir) = clocked_engine(vec![claude.clone()], &clock);
        engine.refresh_all(false).await;
        assert!(!engine.rate_limited("claude"));

        claude.refuse.store(true, Ordering::SeqCst);
        clock.set("2026-09-29T03:38:02Z");
        assert_eq!(
            engine
                .refresh_on_the_clock("claude", Duration::from_secs(30))
                .await,
            RefreshOutcome::Failed
        );
        assert!(engine.rate_limited("claude"));

        for later in [
            "2026-09-29T03:39:03Z",
            "2026-09-29T03:41:00Z",
            "2026-09-29T03:43:01Z",
        ] {
            clock.set(later);
            assert_eq!(
                engine
                    .refresh_on_the_clock("claude", Duration::from_secs(30))
                    .await,
                RefreshOutcome::BackedOff
            );
            assert_eq!(
                engine.refresh("claude", false).await,
                RefreshOutcome::BackedOff
            );
        }
        assert_eq!(
            claude.calls(),
            2,
            "a refused card is not asked again within five minutes"
        );
        assert_eq!(session_used(&engine), 60.0, "the last good reading stays");

        claude.refuse.store(false, Ordering::SeqCst);
        claude.roll_over(64.0, "2026-09-29T07:50:00Z");
        clock.set("2026-09-29T03:43:02Z");
        assert_eq!(
            engine
                .refresh_on_the_clock("claude", Duration::from_secs(30))
                .await,
            RefreshOutcome::Refreshed
        );
        assert!(!engine.rate_limited("claude"));
        assert_eq!(session_used(&engine), 64.0);
    }

    #[tokio::test]
    async fn a_card_held_back_before_the_clock_was_set_back_is_asked_again() {
        let clock = TestClock::starting("2026-09-29T03:35:00Z");
        let claude = WindowProvider::new(clock.clock(), 60.0, "2026-09-29T07:50:00Z");
        let (engine, _dir) = clocked_engine(vec![claude.clone()], &clock);
        engine.refresh_all(false).await;
        claude.refuse.store(true, Ordering::SeqCst);
        clock.set("2026-09-29T03:38:00Z");
        let every = Duration::from_secs(30);
        assert_eq!(
            engine.refresh_on_the_clock("claude", every).await,
            RefreshOutcome::Failed
        );

        clock.set("2026-09-29T03:40:00Z");
        assert_eq!(
            engine.refresh_on_the_clock("claude", every).await,
            RefreshOutcome::BackedOff
        );
        clock.set("2026-09-29T03:37:30Z");
        assert_eq!(
            engine.refresh_on_the_clock("claude", every).await,
            RefreshOutcome::BackedOff,
            "a clock corrected by half a minute keeps the five minutes"
        );
        assert_eq!(claude.calls(), 2);

        claude.refuse.store(false, Ordering::SeqCst);
        clock.set("2026-09-29T01:38:00Z");
        assert_eq!(
            engine.refresh_on_the_clock("claude", every).await,
            RefreshOutcome::Refreshed,
            "two hours of waiting were never asked for"
        );
        assert_eq!(claude.calls(), 3);
    }

    #[tokio::test]
    async fn a_card_is_read_once_in_each_span_of_the_clock() {
        let clock = TestClock::starting("2026-09-29T05:00:40Z");
        let claude = WindowProvider::new(clock.clock(), 60.0, "2026-09-29T07:50:00Z");
        let (engine, _dir) = clocked_engine(vec![claude.clone()], &clock);
        let every = Duration::from_secs(3 * 60);
        engine.refresh_all(false).await;

        claude.roll_over(61.0, "2026-09-29T07:50:00Z");
        clock.set("2026-09-29T05:02:59Z");
        assert_eq!(
            engine.refresh_on_the_clock("claude", every).await,
            RefreshOutcome::CacheHit,
            "it was read in the three minutes from 05:00 on"
        );
        assert_eq!(claude.calls(), 1);
        clock.set("2026-09-29T05:03:00Z");
        assert_eq!(
            engine.refresh_on_the_clock("claude", every).await,
            RefreshOutcome::Refreshed
        );
        assert_eq!(session_used(&engine), 61.0);

        clock.set("2026-09-29T05:05:30Z");
        assert_eq!(
            engine.refresh_all(false).await,
            vec![RefreshOutcome::CacheHit],
            "the interval keeps to its cache"
        );
        assert_eq!(claude.calls(), 2);
    }

    #[tokio::test]
    async fn a_card_switched_on_again_is_no_longer_held_as_refused() {
        let clock = TestClock::starting("2026-09-29T05:00:00Z");
        let claude = WindowProvider::new(clock.clock(), 60.0, "2026-09-29T07:50:00Z");
        let (engine, _dir) = clocked_engine(vec![claude.clone()], &clock);
        claude.refuse.store(true, Ordering::SeqCst);
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::Failed
        );
        assert!(engine.rate_limited("claude"));

        engine.set_enabled(&[]);
        engine.set_enabled(&["claude".to_string()]);
        assert!(!engine.rate_limited("claude"));
    }

    #[tokio::test]
    async fn another_failure_after_a_refusal_keeps_the_short_backoff() {
        let clock = TestClock::starting("2026-09-29T03:35:00Z");
        let claude = WindowProvider::new(clock.clock(), 60.0, "2026-09-29T07:50:00Z");
        let (engine, _dir) = clocked_engine(vec![claude.clone()], &clock);
        claude.refuse.store(true, Ordering::SeqCst);
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::Failed
        );
        assert!(engine.rate_limited("claude"));

        claude.refuse.store(false, Ordering::SeqCst);
        claude.fail.store(true, Ordering::SeqCst);
        clock.set("2026-09-29T03:40:00Z");
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::Failed
        );
        assert!(
            !engine.rate_limited("claude"),
            "the network failed; nothing was refused"
        );
        clock.set("2026-09-29T03:40:59Z");
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::BackedOff
        );
        clock.set("2026-09-29T03:41:00Z");
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::Failed
        );
        assert_eq!(claude.calls(), 3);
    }

    #[tokio::test]
    async fn replacement_startup_keeps_the_exact_accounts_rate_limit_deadline() {
        let clock = TestClock::starting("2026-09-29T03:35:00Z");
        let claude = WindowProvider::new(clock.clock(), 60.0, "2026-09-29T07:50:00Z");
        let (mut prior, _prior_dir) = clocked_engine(vec![claude.clone()], &clock);
        prior
            .identity_keys
            .insert("claude".into(), "account-a".into());
        claude.refuse.store(true, Ordering::SeqCst);
        assert_eq!(prior.refresh("claude", false).await, RefreshOutcome::Failed);
        let deadline = prior.inner.lock().retry_after["claude"];
        clock.set("2026-09-29T03:36:00Z");
        let (mut next, _next_dir) = clocked_engine(vec![claude.clone()], &clock);
        next.identity_keys
            .insert("claude".into(), "account-a".into());
        next.inherit_rate_limits(&prior);
        assert!(next.rate_limited("claude"));
        assert_eq!(next.error_message("claude"), prior.error_message("claude"));
        assert_eq!(next.inner.lock().retry_after["claude"], deadline);
        assert_eq!(
            next.inner.lock().attempted_at["claude"],
            at("2026-09-29T03:35:00Z")
        );
        assert_eq!(
            next.refresh_all(false).await,
            vec![RefreshOutcome::BackedOff]
        );
        assert_eq!(claude.calls(), 1);
        clock.set("2026-09-29T03:40:00Z");
        claude.refuse.store(false, Ordering::SeqCst);
        assert_eq!(
            next.refresh_all(false).await,
            vec![RefreshOutcome::Refreshed]
        );
        assert_eq!(claude.calls(), 2);
        assert!(!next.rate_limited("claude"));
    }

    #[tokio::test]
    async fn replacement_startup_does_not_inherit_a_changed_or_unknown_identity() {
        for identity in [Some("account-b"), None] {
            let clock = TestClock::starting("2026-09-29T03:35:00Z");
            let claude = WindowProvider::new(clock.clock(), 60.0, "2026-09-29T07:50:00Z");
            let (mut prior, _prior_dir) = clocked_engine(vec![claude.clone()], &clock);
            prior
                .identity_keys
                .insert("claude".into(), "account-a".into());
            claude.refuse.store(true, Ordering::SeqCst);
            assert_eq!(prior.refresh("claude", false).await, RefreshOutcome::Failed);
            let (mut next, _next_dir) = clocked_engine(vec![claude.clone()], &clock);
            if let Some(identity) = identity {
                next.identity_keys.insert("claude".into(), identity.into());
            }
            next.inherit_rate_limits(&prior);
            assert!(!next.rate_limited("claude"));
            assert!(next.error_message("claude").is_none());
            assert!(!next.inner.lock().attempted_at.contains_key("claude"));
            claude.refuse.store(false, Ordering::SeqCst);
            assert_eq!(
                next.refresh_all(false).await,
                vec![RefreshOutcome::Refreshed]
            );
            assert_eq!(claude.calls(), 2);
        }
    }

    #[tokio::test]
    async fn replacement_startup_does_not_inherit_authentication_failures() {
        for category in [
            ErrorCategory::NotLoggedIn,
            ErrorCategory::AuthExpired,
            ErrorCategory::AuthInvalid,
        ] {
            let clock = TestClock::starting("2026-09-29T03:35:00Z");
            let provider = Provider::new("codex@account", "Codex");
            let runtime = Arc::new(SnapshotProvider {
                snapshot: Mutex::new(ProviderSnapshot::error_message(
                    &provider,
                    "Reconnect",
                    Some(category),
                )),
                provider,
                calls: AtomicUsize::new(0),
            });
            let (mut prior, _prior_dir) = clocked_engine(vec![runtime.clone()], &clock);
            prior
                .identity_keys
                .insert("codex@account".into(), "account-a".into());
            assert_eq!(
                prior.refresh("codex@account", false).await,
                RefreshOutcome::Failed
            );
            let (mut next, _next_dir) = clocked_engine(vec![runtime.clone()], &clock);
            next.identity_keys
                .insert("codex@account".into(), "account-a".into());
            next.inherit_rate_limits(&prior);
            assert!(next.error_message("codex@account").is_none());
            assert!(!next.inner.lock().retry_after.contains_key("codex@account"));
            *runtime.snapshot.lock() =
                ProviderSnapshot::make(&runtime.provider, None, Vec::new(), (clock.clock())());
            assert_eq!(
                next.refresh_all(false).await,
                vec![RefreshOutcome::Refreshed]
            );
            assert_eq!(runtime.calls.load(Ordering::SeqCst), 2);
        }
    }

    #[tokio::test]
    async fn a_failed_reset_read_retries_after_the_failure_backoff() {
        let clock = TestClock::starting("2026-09-27T06:09:08Z");
        let claude = WindowProvider::new(clock.clock(), 100.0, "2026-09-27T06:10:00Z");
        let (engine, _dir) = clocked_engine(vec![claude.clone()], &clock);
        engine.refresh_all(false).await;

        claude.fail.store(true, Ordering::SeqCst);
        clock.set("2026-09-27T06:10:05Z");
        assert_eq!(
            engine.refresh_reset_windows().await,
            vec![RefreshOutcome::Failed]
        );
        assert_eq!(session_used(&engine), 100.0, "the last good reading stays");

        clock.set("2026-09-27T06:11:10Z");
        assert_eq!(
            engine.refresh_reset_windows().await,
            vec![RefreshOutcome::Failed]
        );
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::BackedOff
        );
        assert_eq!(engine.pause(), EngineConfig::default().tick);

        claude.fail.store(false, Ordering::SeqCst);
        claude.roll_over(0.0, "2026-09-27T11:14:08Z");
        clock.set("2026-09-27T06:14:08Z");
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::Refreshed
        );
        assert_eq!(claude.calls(), 4);
    }

    #[tokio::test]
    async fn a_reading_that_still_shows_a_passed_reset_is_asked_again_for_two_minutes() {
        let clock = TestClock::starting("2026-09-27T06:09:08Z");
        let claude = WindowProvider::new(clock.clock(), 100.0, "2026-09-27T06:10:00Z");
        let (engine, _dir) = clocked_engine(vec![claude.clone()], &clock);
        engine.refresh_all(false).await;

        for asked in [
            "2026-09-27T06:10:05Z",
            "2026-09-27T06:10:35Z",
            "2026-09-27T06:11:05Z",
            "2026-09-27T06:11:35Z",
            "2026-09-27T06:12:05Z",
        ] {
            clock.set(asked);
            assert_eq!(
                engine.refresh_reset_windows().await,
                vec![RefreshOutcome::Refreshed],
                "asked at {asked}"
            );
        }
        clock.set("2026-09-27T06:12:35Z");
        assert!(engine.refresh_reset_windows().await.is_empty());
        assert_eq!(claude.calls(), 6);
    }

    #[tokio::test]
    async fn a_backed_off_provider_waits_for_its_backoff_before_a_reset_read() {
        let clock = TestClock::starting("2026-09-27T06:09:08Z");
        let claude = WindowProvider::new(clock.clock(), 100.0, "2026-09-27T06:10:00Z");
        let (engine, _dir) = clocked_engine(vec![claude.clone()], &clock);
        engine.refresh_all(false).await;

        claude.fail.store(true, Ordering::SeqCst);
        clock.set("2026-09-27T06:09:40Z");
        assert_eq!(engine.refresh("claude", true).await, RefreshOutcome::Failed);
        claude.fail.store(false, Ordering::SeqCst);

        clock.set("2026-09-27T06:10:05Z");
        assert!(engine.refresh_reset_windows().await.is_empty());
        assert_eq!(engine.pause(), Duration::from_secs(15));
        clock.set("2026-09-27T06:10:30Z");
        assert_eq!(engine.pause(), Duration::from_secs(10));
        clock.set("2026-09-27T06:10:40Z");
        assert_eq!(
            engine.refresh_reset_windows().await,
            vec![RefreshOutcome::Refreshed]
        );
    }

    #[tokio::test]
    async fn success_is_cached_for_the_interval() {
        let fake = FakeProvider::new("claude", false, false);
        let (engine, _dir) = engine(vec![fake.clone()], EngineConfig::default());
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::Refreshed
        );
        assert_eq!(
            engine.refresh("claude", false).await,
            RefreshOutcome::CacheHit
        );
        assert_eq!(
            engine.refresh("claude", true).await,
            RefreshOutcome::Refreshed
        );
        assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
        let state = engine.state();
        assert_eq!(
            state.providers["claude"]
                .snapshot
                .as_ref()
                .unwrap()
                .plan
                .as_deref(),
            Some("Pro")
        );
    }

    #[tokio::test]
    async fn failures_keep_last_good_snapshot_and_back_off() {
        let fake = FakeProvider::new("codex", false, false);
        let (engine, _dir) = engine(vec![fake.clone()], EngineConfig::default());
        assert_eq!(
            engine.refresh("codex", false).await,
            RefreshOutcome::Refreshed
        );
        let last_good = engine.snapshots()["codex"].clone();
        fake.fail.store(true, Ordering::SeqCst);
        assert_eq!(engine.refresh("codex", true).await, RefreshOutcome::Failed);
        assert_eq!(
            engine.refresh("codex", false).await,
            RefreshOutcome::BackedOff
        );
        assert_eq!(engine.refresh("codex", true).await, RefreshOutcome::Failed);
        assert_eq!(
            engine.state().providers["codex"].error.as_deref(),
            Some("Not logged in")
        );
        assert_eq!(
            engine.state().providers["codex"].snapshot.as_ref(),
            Some(&last_good)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn hung_providers_time_out() {
        let fake = FakeProvider::new("cursor", false, true);
        let config = EngineConfig {
            provider_timeout: Duration::from_secs(120),
            ..EngineConfig::default()
        };
        let (engine, _dir) = engine(vec![fake], config);
        assert_eq!(engine.refresh("cursor", true).await, RefreshOutcome::Failed);
        let state = engine.state();
        assert_eq!(
            state.providers["cursor"].error.as_deref(),
            Some("Refresh timed out after 120s")
        );
        assert!(!state.providers["cursor"].refreshing);
    }

    #[tokio::test]
    async fn disabled_providers_are_skipped() {
        let fake = FakeProvider::new("grok", false, false);
        let (engine, _dir) = engine(vec![fake.clone()], EngineConfig::default());
        engine.set_enabled(&[]);
        assert_eq!(engine.refresh("grok", true).await, RefreshOutcome::Skipped);
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn state_strips_usage_history() {
        let fake = FakeProvider::new("claude", false, false);
        let (engine, _dir) = engine(vec![fake], EngineConfig::default());
        engine.refresh_all(false).await;
        let state = engine.state();
        assert!(state.last_refresh_at.is_some());
        assert!(
            state.providers["claude"]
                .snapshot
                .as_ref()
                .unwrap()
                .usage_history
                .is_none()
        );
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json["refreshIntervalMs"], 300_000);
    }

    #[tokio::test(start_paused = true)]
    async fn overlapping_batches_do_not_clear_the_running_batch() {
        let fake = FakeProvider::new("codex", false, true);
        let (engine, _dir) = engine(vec![fake.clone()], EngineConfig::default());
        let engine = Arc::new(engine);
        let running = {
            let engine = engine.clone();
            tokio::spawn(async move { engine.refresh_all(true).await })
        };
        while fake.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            engine.refresh_all(true).await,
            vec![RefreshOutcome::Skipped]
        );
        assert!(engine.inner.lock().batch_in_flight);
        assert!(engine.state().last_refresh_at.is_none());
        assert!(!engine.batch_due());
        running.abort();
        assert!(running.await.unwrap_err().is_cancelled());
        tokio::task::yield_now().await;
        assert!(!engine.inner.lock().batch_in_flight);
        assert!(!engine.state().providers["codex"].refreshing);
        assert_eq!(fake.active.load(Ordering::SeqCst), 0);
        assert!(engine.batch_due());
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_refresh_releases_provider_and_aborts_work() {
        let fake = FakeProvider::new("codex", false, true);
        let (engine, _dir) = engine(vec![fake.clone()], EngineConfig::default());
        let engine = Arc::new(engine);
        let running = {
            let engine = engine.clone();
            tokio::spawn(async move { engine.refresh("codex", true).await })
        };
        while fake.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        running.abort();
        assert!(running.await.unwrap_err().is_cancelled());
        tokio::task::yield_now().await;
        assert!(!engine.state().providers["codex"].refreshing);
        assert_eq!(fake.active.load(Ordering::SeqCst), 0);
        fake.hang.store(false, Ordering::SeqCst);
        assert_eq!(
            engine.refresh("codex", true).await,
            RefreshOutcome::Refreshed
        );
    }
}
