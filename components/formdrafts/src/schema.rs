/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

use rusqlite::{Connection, Transaction};
use sql_support::open_database::{ConnectionInitializer, Error, Result};

// One draft per page. Only the form data is encrypted, so drafts can be
// listed without the key. Times are millis since the epoch.
const CREATE_SCHEMA_SQL: &str = "
    CREATE TABLE IF NOT EXISTS drafts (
        guid                TEXT NOT NULL PRIMARY KEY,
        url                 TEXT NOT NULL UNIQUE,
        format_version      TEXT NOT NULL,
        form_data_enc       TEXT NOT NULL,
        -- The Sync device name of whoever last changed it; NULL for this device.
        device_name         TEXT,
        time_created        INTEGER NOT NULL,
        time_modified       INTEGER NOT NULL,
        sync_change_counter INTEGER NOT NULL DEFAULT 1
    );

    CREATE TABLE IF NOT EXISTS tombstones (
        guid         TEXT NOT NULL PRIMARY KEY,
        time_deleted INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS meta (
        key   TEXT PRIMARY KEY,
        value NOT NULL
    );
";

pub(crate) const LAST_SYNC_META_KEY: &str = "last_sync_time";
pub(crate) const GLOBAL_SYNCID_META_KEY: &str = "global_sync_id";
pub(crate) const COLLECTION_SYNCID_META_KEY: &str = "formdrafts_sync_id";

pub(crate) struct FormDraftsConnectionInitializer;

impl ConnectionInitializer for FormDraftsConnectionInitializer {
    const NAME: &'static str = "formdrafts db";
    const END_VERSION: u32 = 1;

    fn prepare(&self, conn: &Connection, _db_empty: bool) -> Result<()> {
        conn.execute_batch(
            "
            PRAGMA temp_store = 2;
            PRAGMA journal_mode = WAL;
            ",
        )?;
        Ok(())
    }

    fn init(&self, tx: &Transaction<'_>) -> Result<()> {
        tx.execute_batch(CREATE_SCHEMA_SQL)?;
        Ok(())
    }

    fn upgrade_from(&self, _tx: &Transaction<'_>, version: u32) -> Result<()> {
        Err(Error::IncompatibleVersion(version))
    }
}
