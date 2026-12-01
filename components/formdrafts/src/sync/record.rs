/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

use serde_derive::{Deserialize, Serialize};
use sync_guid::Guid;

/// A draft on the server. `form_data` is the JSON from
/// `SessionStoreUtils.collectFormData()` as a string, never parsed here.
/// Sync encrypts the whole record, so `form_data` travels in the clear inside it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormDraftRecord {
    pub id: Guid,
    pub url: String,
    pub format_version: String,
    pub form_data: String,
    /// The Sync name of the device that last changed the draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    pub time_created: i64,
    pub time_modified: i64,
}
