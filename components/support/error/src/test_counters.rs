/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

//! Counters that count error pings and expected failure increments
//!
//! This is intended for unit tests to use to verify metric recording for operations
//! https://bugzilla.mozilla.org/show_bug.cgi?id=2104601

use std::sync::atomic::{AtomicU32, Ordering};

use crate::ExpectedFailure;

static ERROR_PING_COUNT: AtomicU32 = AtomicU32::new(0);
static FAILURE_COUNT_NETWORK: AtomicU32 = AtomicU32::new(0);
static FAILURE_COUNT_NETWORK_TIMEOUT: AtomicU32 = AtomicU32::new(0);
static FAILURE_COUNT_SQLITE_CORRUPTION: AtomicU32 = AtomicU32::new(0);

#[uniffi::export]
pub fn get_error_ping_count() -> u32 {
    ERROR_PING_COUNT.load(Ordering::Relaxed)
}

#[uniffi::export]
pub fn get_expected_failure_count(kind: ExpectedFailure) -> u32 {
    expected_failure_counter(kind).load(Ordering::Relaxed)
}

pub(crate) fn increment_error_ping_count() {
    ERROR_PING_COUNT.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn increment_expected_failure_count(kind: ExpectedFailure) {
    expected_failure_counter(kind).fetch_add(1, Ordering::Relaxed);
}

fn expected_failure_counter(kind: ExpectedFailure) -> &'static AtomicU32 {
    match kind {
        ExpectedFailure::Network => &FAILURE_COUNT_NETWORK,
        ExpectedFailure::NetworkTimeout => &FAILURE_COUNT_NETWORK_TIMEOUT,
        ExpectedFailure::SqliteCorruption => &FAILURE_COUNT_SQLITE_CORRUPTION,
    }
}
