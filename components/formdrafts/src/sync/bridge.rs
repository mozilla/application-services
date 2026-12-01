/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

use super::FormDraftsEngine;
use crate::FormDraftsStore;
use std::sync::Arc;

#[uniffi::export]
impl FormDraftsStore {
    /// Returns a bridged sync engine, for use by Desktop's Sync framework.
    pub fn bridged_engine(self: Arc<Self>) -> Arc<FormDraftsBridgedEngine> {
        let engine = FormDraftsEngine::new(self);
        Arc::new(FormDraftsBridgedEngine::new(Box::new(engine)))
    }
}

// Generates the UniFFI-exposed bridged engine, a newtype around
// `sync15::engine::BridgedEngineWrapper`. All timestamps are milliseconds.
sync15::uniffi_bridged_engine!(exported FormDraftsBridgedEngine, crate::FormDraftsApiError);
