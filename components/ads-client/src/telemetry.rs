/* This Source Code Form is subject to the terms of the Mozilla Public
* License, v. 2.0. If a copy of the MPL was not distributed with this
* file, You can obtain one at http://mozilla.org/MPL/2.0/.
*/

//! Metric recording for the ads client.
//!
//! Telemetry is a process-wide singleton: recording a metric is a plain
//! function call from wherever the interesting thing happened, much like a
//! `tracing` macro. Nothing has to be threaded through the clients, stores or
//! transports.
//!
//! This is the same API the crate will expose once metrics are recorded
//! straight from Rust through [`glean-sym`]. Until then, the backend forwards
//! to the [`Telemetry`] implementation the FFI layer installs, which wraps the
//! callback the consumer hands to `MozAdsClientBuilder::telemetry()`; see
//! `telemetry/backend.rs`. Moving to
//! glean-sym means swapping that backend for one that talks to the generated
//! metrics, and none of the recording sites have to change.
//!
//! The metrics in `rust_metrics.yaml` are already recorded straight from Rust,
//! through metrics-support.
//!
//! Every function here is infallible and silent by design. Telemetry must never
//! change the outcome of the operation it is describing.
//!
//! [`glean-sym`]: https://github.com/mozilla/glean/tree/main/glean-core/glean-sym

use std::fmt::Display;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use context_id::ContextIdCallback;
use metrics_support::ads_client;

use crate::http_cache::{CacheOutcome, CachePolicy, HttpCacheError};
use crate::mars::ad_response::AdResponse;

mod backend;

#[cfg(test)]
pub(crate) use backend::test_lock;
pub use backend::Telemetry;
pub(crate) use backend::{install, uninstall};

/// A client operation, as labeled by `ads_client.client_operation_total` and
/// `ads_client.client_error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientOperation {
    New,
    RecordClick,
    RecordImpression,
    ReportAd,
    RequestAds,
}

impl ClientOperation {
    /// Counts one call of this operation: in its success rate, or for a new
    /// client in `ads_client.client_created`.
    fn record_outcome(self, succeeded: bool) {
        let rate = match self {
            Self::New => {
                ads_client::client_created.add(1);
                return;
            }
            Self::RecordClick => &ads_client::click_success_rate,
            Self::RecordImpression => &ads_client::impression_success_rate,
            Self::ReportAd => &ads_client::report_success_rate,
            Self::RequestAds => &ads_client::request_success_rate,
        };
        rate.add_to_denominator(1);
        if succeeded {
            rate.add_to_numerator(1);
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::RecordClick => "record_click",
            Self::RecordImpression => "record_impression",
            Self::ReportAd => "report_ad",
            Self::RequestAds => "request_ads",
        }
    }
}

/// A label of `ads_client.build_cache_error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildCacheErrorLabel {
    DatabaseError,
    EmptyDbPath,
    InvalidMaxSize,
    InvalidTtl,
    // TODO: these are not in `metrics.yaml`, so Glean records them as
    // `__other__`. Give the ads store its own metric.
    #[cfg(feature = "stateful")]
    StoreDatabaseError,
    #[cfg(feature = "stateful")]
    StoreEmptyDbPath,
}

impl BuildCacheErrorLabel {
    fn as_str(self) -> &'static str {
        match self {
            Self::DatabaseError => "database_error",
            Self::EmptyDbPath => "empty_db_path",
            Self::InvalidMaxSize => "invalid_max_size",
            Self::InvalidTtl => "invalid_ttl",
            #[cfg(feature = "stateful")]
            Self::StoreDatabaseError => "store_database_error",
            #[cfg(feature = "stateful")]
            Self::StoreEmptyDbPath => "store_empty_db_path",
        }
    }
}

/// A label of `ads_client.deserialization_error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeserializationErrorLabel {
    InvalidAdItem,
}

impl DeserializationErrorLabel {
    fn as_str(self) -> &'static str {
        match self {
            Self::InvalidAdItem => "invalid_ad_item",
        }
    }
}

/// A label of `ads_client.http_cache_outcome`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpCacheOutcomeLabel {
    CleanupFailed,
    Hit,
    LookupFailed,
    MissNotCacheable,
    MissStored,
    NoCache,
    StoreFailed,
    TrimFailed,
}

impl HttpCacheOutcomeLabel {
    fn as_str(self) -> &'static str {
        match self {
            Self::CleanupFailed => "cleanup_failed",
            Self::Hit => "hit",
            Self::LookupFailed => "lookup_failed",
            Self::MissNotCacheable => "miss_not_cacheable",
            Self::MissStored => "miss_stored",
            Self::NoCache => "no_cache",
            Self::StoreFailed => "store_failed",
            Self::TrimFailed => "trim_failed",
        }
    }
}

// By design: a free function, so recording a metric is one call from anywhere.
/// Records an operation that succeeded against `ads_client.client_operation_total`.
pub fn record_client_operation(operation: ClientOperation) {
    backend::client_operation_total(operation.label());
    operation.record_outcome(true);
}

// By design: a free function, so recording a metric is one call from anywhere.
/// Records a failed operation against `ads_client.client_error`.
///
/// Errors are recorded here even when they are also propagated to the consumer.
pub fn record_client_error(operation: ClientOperation, error: &impl Display) {
    backend::client_error(operation.label(), error.to_string());
    operation.record_outcome(false);
}

// By design: a free function, so recording a metric is one call from anywhere.
/// Records a failure to build the HTTP cache against
/// `ads_client.build_cache_error`.
pub fn record_build_cache_error(error: &HttpCacheError) {
    let label = match error {
        HttpCacheError::Database(_) | HttpCacheError::DatabaseMemory(_) => {
            BuildCacheErrorLabel::DatabaseError
        }
        HttpCacheError::EmptyDbPath => BuildCacheErrorLabel::EmptyDbPath,
        HttpCacheError::InvalidMaxSize { .. } => BuildCacheErrorLabel::InvalidMaxSize,
        HttpCacheError::InvalidTtl { .. } => BuildCacheErrorLabel::InvalidTtl,
    };
    let value = match error {
        HttpCacheError::Database(sql_support::open_database::Error::SqlError(
            rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error {
                    code: _,
                    extended_code,
                },
                Some(_),
            ),
        )) => format!("{error} ({extended_code})"),
        HttpCacheError::Database(_)
        | HttpCacheError::DatabaseMemory(_)
        | HttpCacheError::EmptyDbPath
        | HttpCacheError::InvalidMaxSize { .. }
        | HttpCacheError::InvalidTtl { .. } => error.to_string(),
    };
    backend::build_cache_error(label.as_str(), value);
}

// By design: a free function, so recording a metric is one call from anywhere.
/// Records a failure to build the ads store against
/// `ads_client.build_cache_error`.
#[cfg(feature = "stateful")]
pub fn record_ads_store_error(error: &crate::ads_store::AdsStoreError) {
    // By design: telemetry owns every label, even though the ads store
    // records through it.
    use crate::ads_store::AdsStoreError;

    let label = match error {
        AdsStoreError::Database(_) | AdsStoreError::DatabaseMemory(_) => {
            BuildCacheErrorLabel::DatabaseError
        }
        AdsStoreError::EmptyDbPath => BuildCacheErrorLabel::StoreEmptyDbPath,
    };
    let value = match error {
        AdsStoreError::Database(sql_support::open_database::Error::SqlError(
            rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error {
                    code: _,
                    extended_code,
                },
                Some(_),
            ),
        )) => format!("{error} ({extended_code})"),
        AdsStoreError::Database(_)
        | AdsStoreError::DatabaseMemory(_)
        | AdsStoreError::EmptyDbPath => error.to_string(),
    };

    backend::build_cache_error(label.as_str(), value);
}

// By design: a free function, so recording a metric is one call from anywhere.
/// Records the result of an HTTP cache read against
/// `ads_client.http_cache_outcome`.
fn record_http_cache_outcome(outcome: &CacheOutcome) {
    let (label, value) = match outcome {
        CacheOutcome::CleanupFailed(e) => (HttpCacheOutcomeLabel::CleanupFailed, e.to_string()),
        CacheOutcome::Hit => (HttpCacheOutcomeLabel::Hit, String::new()),
        CacheOutcome::LookupFailed(e) => (HttpCacheOutcomeLabel::LookupFailed, e.to_string()),
        CacheOutcome::MissNotCacheable => (HttpCacheOutcomeLabel::MissNotCacheable, String::new()),
        CacheOutcome::MissStored => (HttpCacheOutcomeLabel::MissStored, String::new()),
        CacheOutcome::NoCache => (HttpCacheOutcomeLabel::NoCache, String::new()),
        CacheOutcome::StoreFailed(e) => (HttpCacheOutcomeLabel::StoreFailed, e.to_string()),
        CacheOutcome::TrimFailed(e) => (HttpCacheOutcomeLabel::TrimFailed, e.to_string()),
    };
    backend::http_cache_outcome(label.as_str(), value);
}

/// Records the outcomes of a request through the HTTP cache against
/// `ads_client.http_cache_outcome` and, for a cache-first request,
/// `ads_client.cache_hit_rate`.
pub(crate) fn record_http_cache_outcomes(policy: &CachePolicy, outcomes: &[CacheOutcome]) {
    for outcome in outcomes {
        record_http_cache_outcome(outcome);
    }
    if let CachePolicy::CacheFirst { .. } = policy {
        ads_client::cache_hit_rate.add_to_denominator(1);
        if outcomes.iter().any(|o| matches!(o, CacheOutcome::Hit)) {
            ads_client::cache_hit_rate.add_to_numerator(1);
        }
    }
}

/// Records an ad item we skipped, because it did not deserialize or is not
/// the kind of ad asked for, against `ads_client.deserialization_error` and
/// `ads_client.invalid_ad_rate`.
pub fn record_invalid_ad_item(error: &impl Display) {
    backend::deserialization_error(
        DeserializationErrorLabel::InvalidAdItem.as_str(),
        error.to_string(),
    );
    ads_client::invalid_ad_rate.add_to_numerator(1);
    ads_client::invalid_ad_rate.add_to_denominator(1);
}

/// Records how many of the `requested` ads MARS returned in `response`,
/// against `ads_client.fill_rate`. The ads returned also count as valid ad
/// items in `ads_client.invalid_ad_rate`.
pub(crate) fn record_fill(requested: u32, response: &AdResponse) {
    let returned = response.data.values().map(Vec::len).sum::<usize>();
    let returned = u32::try_from(returned).unwrap_or(u32::MAX);
    ads_client::fill_rate.add_to_denominator(requested);
    ads_client::fill_rate.add_to_numerator(returned);
    ads_client::invalid_ad_rate.add_to_denominator(returned);
}

/// Times an ad request against `ads_client.request_duration_ohttp` or
/// `ads_client.request_duration_direct`, until the returned guard is dropped:
/// a request that fails early is timed too.
pub(crate) fn time_ad_request(ohttp: bool) -> Timer {
    let duration = if ohttp {
        &*ads_client::request_duration_ohttp
    } else {
        &*ads_client::request_duration_direct
    };
    let timer = duration.start();
    Timer(Some(Box::new(move || duration.stop_and_accumulate(timer))))
}

/// Records how long it lived when dropped, like a `tracing` span.
#[must_use = "the timer records when it is dropped"]
pub(crate) struct Timer(Option<Box<dyn FnOnce()>>);

impl Drop for Timer {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            stop();
        }
    }
}

/// Records, against `ads_client.context_id_lifetime`, how long each context
/// ID is used: when a new one replaces it, and when the client drops it.
#[derive(Default)]
pub(crate) struct ContextIdLifetime {
    /// When the current context ID was created, in seconds since the epoch.
    created_at: AtomicI64,
}

impl ContextIdLifetime {
    fn record_until(&self, end: i64) {
        let created_at = self.created_at.load(Ordering::Relaxed);
        if created_at > 0 {
            let minutes = u64::try_from((end - created_at) / 60).unwrap_or(0);
            ads_client::context_id_lifetime.accumulate_single_sample(minutes);
        }
    }
}

impl ContextIdCallback for ContextIdLifetime {
    /// Called with each new context ID, including the first one.
    fn persist(&self, _context_id: String, creation_date: i64) {
        self.record_until(creation_date);
        self.created_at.store(creation_date, Ordering::Relaxed);
    }

    fn rotated(&self, _old_context_id: String) {}
}

impl Drop for ContextIdLifetime {
    fn drop(&mut self) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        self.record_until(i64::try_from(now).unwrap_or(i64::MAX));
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_record_build_cache_error_includes_extended_sqlite_error_code() {
        // lock and set up test telemetry
        let _test_lock = backend::test_lock();
        let recording = backend::RecordingTelemetry::default();
        backend::install(recording.clone());

        let error_code = 4874;
        let error_without_message =
            HttpCacheError::Database(sql_support::open_database::Error::SqlError(
                rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(error_code), None),
            ));
        let error_with_message = HttpCacheError::Database(
            sql_support::open_database::Error::SqlError(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(error_code),
                Some("Some obscure description".to_string()),
            )),
        );

        record_build_cache_error(&error_without_message);
        record_build_cache_error(&error_with_message);

        let records_lock = recording.build_cache_errors.lock();
        let records = records_lock.get("database_error").unwrap();
        assert_ne!(records[0], records[1]);
        assert!(records[0].contains(&error_code.to_string()));
        assert!(records[1].contains(&error_code.to_string()));

        // tear down test telemetry, locks drops out of scope
        backend::uninstall();
    }
}
