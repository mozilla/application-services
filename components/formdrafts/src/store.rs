/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

use crate::error::*;
use crate::schema::FormDraftsConnectionInitializer;
use crate::url;
use db_crypto::EncryptorDecryptor;
use error_support::handle_error;
use parking_lot::{MappedMutexGuard, Mutex, MutexGuard};
use rusqlite::{named_params, Connection, OptionalExtension, Row};
use sql_support::open_database;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use sync_guid::Guid;

/// How many drafts we keep; saving more evicts the least recently modified.
pub(crate) const MAX_DRAFTS: usize = 50;
/// The largest `form_data` we accept, in bytes.
pub(crate) const MAX_FORM_DATA_BYTES: usize = 64 * 1024;
/// How long a draft lives after its last modification, locally and on the server.
pub(crate) const DRAFT_TTL_SECS: u32 = 7 * 24 * 60 * 60;
const DRAFT_TTL_MS: i64 = DRAFT_TTL_SECS as i64 * 1000;

/// What you pass to `save()`.
#[derive(uniffi::Record)]
pub struct FormDraftInput {
    /// The page URL, without the fragment. Drafts are looked up by exact URL,
    /// so callers must pass URLs the same way everywhere.
    pub url: String,
    /// Defined by the producer of `form_data`; passed through untouched.
    pub format_version: String,
    /// The JSON from `SessionStoreUtils.collectFormData()`, passed through untouched.
    pub form_data: String,
}

/// A stored draft, including its form data.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FormDraft {
    pub guid: String,
    pub url: String,
    pub format_version: String,
    pub form_data: String,
    /// The Sync name of the device that last changed the draft, or `None` for
    /// this device. Known once the draft has synced.
    pub device_name: Option<String>,
    pub time_created: i64,
    pub time_modified: i64,
}

/// A stored draft without its form data. Listing these never needs the key.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FormDraftInfo {
    pub guid: String,
    pub url: String,
    /// The Sync name of the device that last changed the draft, or `None` for
    /// this device. Known once the draft has synced.
    pub device_name: Option<String>,
    pub time_modified: i64,
}

#[derive(uniffi::Object)]
pub struct FormDraftsStore {
    // `None` after `shutdown()`.
    db: Mutex<Option<FormDraftsDb>>,
}

/// The connection and the encryptor, which `shutdown()` releases together.
pub(crate) struct FormDraftsDb {
    pub conn: Connection,
    pub encdec: Arc<dyn EncryptorDecryptor>,
}

#[uniffi::export]
impl FormDraftsStore {
    #[uniffi::constructor]
    #[handle_error(Error)]
    pub fn new(path: String, encdec: Arc<dyn EncryptorDecryptor>) -> ApiResult<Self> {
        let conn = open_database::open_database(path, &FormDraftsConnectionInitializer)?;
        Ok(Self::with_connection(conn, encdec))
    }

    /// Create or replace the draft for the page at `draft.url`.
    #[handle_error(Error)]
    pub fn save(&self, draft: FormDraftInput) -> ApiResult<FormDraft> {
        check_form_data_size(&draft.form_data)?;
        let db = self.lock_db()?;
        let conn = &db.conn;
        let form_data_enc = encrypt(db.encdec.as_ref(), &draft.form_data)?;
        let now = now_millis();
        let tx = conn.unchecked_transaction()?;
        let (guid, time_created) = tx.query_row(
            "INSERT INTO drafts (guid, url, format_version, form_data_enc,
                                 time_created, time_modified, sync_change_counter)
             VALUES (:guid, :url, :format_version, :form_data_enc, :now, :now, 1)
             ON CONFLICT(url) DO UPDATE SET
                 device_name = NULL,
                 format_version = excluded.format_version,
                 form_data_enc = excluded.form_data_enc,
                 time_modified = excluded.time_modified,
                 sync_change_counter = sync_change_counter + 1
             RETURNING guid, time_created",
            named_params! {
                ":guid": Guid::random(),
                ":url": draft.url,
                ":format_version": draft.format_version,
                ":form_data_enc": form_data_enc,
                ":now": now,
            },
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )?;
        evict_over_limit(&tx)?;
        tx.commit()?;
        Ok(FormDraft {
            guid,
            url: draft.url,
            format_version: draft.format_version,
            form_data: draft.form_data,
            device_name: None,
            time_created,
            time_modified: now,
        })
    }

    /// The draft for the page at `url`, if any (and not expired).
    #[handle_error(Error)]
    pub fn get(&self, url: &str) -> ApiResult<Option<FormDraft>> {
        let db = self.lock_db()?;
        let conn = &db.conn;
        let row = conn
            .query_row(
                "SELECT guid, url, format_version, form_data_enc, device_name, time_created,
                        time_modified
                 FROM drafts WHERE url = :url AND time_modified >= :cutoff",
                named_params! { ":url": url, ":cutoff": expiry_cutoff(now_millis()) },
                |row| {
                    Ok((
                        FormDraft {
                            guid: row.get("guid")?,
                            url: row.get("url")?,
                            format_version: row.get("format_version")?,
                            form_data: String::new(),
                            device_name: row.get("device_name")?,
                            time_created: row.get("time_created")?,
                            time_modified: row.get("time_modified")?,
                        },
                        row.get::<_, String>("form_data_enc")?,
                    ))
                },
            )
            .optional()?;
        row.map(|(draft, enc)| {
            Ok(FormDraft {
                form_data: decrypt(db.encdec.as_ref(), &enc)?,
                ..draft
            })
        })
        .transpose()
    }

    /// All drafts, newest first, without their form data.
    #[handle_error(Error)]
    pub fn list(&self) -> ApiResult<Vec<FormDraftInfo>> {
        let db = self.lock_db()?;
        let conn = &db.conn;
        let mut stmt = conn.prepare(
            "SELECT guid, url, device_name, time_modified FROM drafts
             WHERE time_modified >= :cutoff ORDER BY time_modified DESC",
        )?;
        let rows = stmt.query_map(
            named_params! { ":cutoff": expiry_cutoff(now_millis()) },
            |row: &Row<'_>| {
                Ok(FormDraftInfo {
                    guid: row.get("guid")?,
                    url: row.get("url")?,
                    device_name: row.get("device_name")?,
                    time_modified: row.get("time_modified")?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Delete a draft, syncing the deletion. Returns whether it existed.
    #[handle_error(Error)]
    pub fn delete(&self, guid: &str) -> ApiResult<bool> {
        self.delete_matching("SELECT guid FROM drafts WHERE guid = :value", guid)
            .map(|n| n > 0)
    }

    /// Delete the draft for the page at `url`, eg after the form was submitted.
    /// Returns whether it existed.
    #[handle_error(Error)]
    pub fn delete_by_url(&self, url: &str) -> ApiResult<bool> {
        self.delete_matching("SELECT guid FROM drafts WHERE url = :value", url)
            .map(|n| n > 0)
    }

    #[handle_error(Error)]
    pub fn delete_all(&self) -> ApiResult<()> {
        self.delete_where_url(|_| true)
    }

    /// Delete the drafts for `host` and its subdomains ("Forget about this site").
    #[handle_error(Error)]
    pub fn delete_by_host(&self, host: &str) -> ApiResult<()> {
        self.delete_where_url(|url| url::is_on_host(url, host))
    }

    /// Delete the drafts modified at or after `timestamp` (millis), for "Clear history".
    #[handle_error(Error)]
    pub fn delete_since(&self, timestamp: i64) -> ApiResult<()> {
        let db = self.lock_db()?;
        let conn = &db.conn;
        let tx = conn.unchecked_transaction()?;
        let guids = select_guids(
            &tx,
            "SELECT guid FROM drafts WHERE time_modified >= :value",
            &timestamp,
        )?;
        delete_with_tombstones(&tx, &guids)?;
        tx.commit()?;
        Ok(())
    }

    /// Close the database and release the encryptor (and with it the key
    /// manager and any callbacks it holds). Afterwards every call fails with
    /// an `UnexpectedError`; calling this again does nothing.
    pub fn shutdown(&self) {
        drop(self.db.lock().take());
    }

    /// Drop expired drafts locally. Does not sync, since the server expires them too.
    #[handle_error(Error)]
    pub fn prune(&self) -> ApiResult<()> {
        let db = self.lock_db()?;
        let conn = &db.conn;
        let tx = conn.unchecked_transaction()?;
        let cutoff = expiry_cutoff(now_millis());
        // No tombstones: the server expires these records by itself, at the
        // same time (see the TTL on outgoing records).
        tx.execute(
            "DELETE FROM drafts WHERE time_modified < :cutoff",
            named_params! { ":cutoff": cutoff },
        )?;
        // By now the server has expired whatever these were deleting.
        tx.execute(
            "DELETE FROM tombstones WHERE time_deleted < :cutoff",
            named_params! { ":cutoff": cutoff },
        )?;
        evict_over_limit(&tx)?;
        tx.commit()?;
        Ok(())
    }
}

impl FormDraftsStore {
    #[cfg(test)]
    pub(crate) fn new_memory(encdec: Arc<dyn EncryptorDecryptor>) -> Self {
        let conn = open_database::open_memory_database(&FormDraftsConnectionInitializer).unwrap();
        Self::with_connection(conn, encdec)
    }

    fn with_connection(conn: Connection, encdec: Arc<dyn EncryptorDecryptor>) -> Self {
        Self {
            db: Mutex::new(Some(FormDraftsDb { conn, encdec })),
        }
    }

    pub(crate) fn lock_db(&self) -> Result<MappedMutexGuard<'_, FormDraftsDb>> {
        MutexGuard::try_map(self.db.lock(), |db| db.as_mut()).map_err(|_| Error::DatabaseClosed)
    }

    fn delete_matching(&self, select_sql: &str, value: &str) -> Result<usize> {
        let db = self.lock_db()?;
        let conn = &db.conn;
        let tx = conn.unchecked_transaction()?;
        let guids = select_guids(&tx, select_sql, &value)?;
        delete_with_tombstones(&tx, &guids)?;
        tx.commit()?;
        Ok(guids.len())
    }

    /// Deletes the drafts whose URL matches. Like logins' `get_by_base_domain()`
    /// this is a linear scan, which is fine for at most `MAX_DRAFTS` drafts.
    fn delete_where_url(&self, matches: impl Fn(&str) -> bool) -> Result<()> {
        let db = self.lock_db()?;
        let conn = &db.conn;
        let tx = conn.unchecked_transaction()?;
        let guids: Vec<String> = {
            let mut stmt = tx.prepare("SELECT guid, url FROM drafts")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            rows.filter_map(|r| match r {
                Ok((guid, url)) if matches(&url) => Some(Ok(guid)),
                Ok(_) => None,
                Err(e) => Some(Err(e)),
            })
            .collect::<rusqlite::Result<_>>()?
        };
        delete_with_tombstones(&tx, &guids)?;
        tx.commit()?;
        Ok(())
    }
}

pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// Drafts last modified before this are expired.
pub(crate) fn expiry_cutoff(now: i64) -> i64 {
    now - DRAFT_TTL_MS
}

/// Seconds until a draft modified at `time_modified` expires (at least 1).
pub(crate) fn remaining_ttl_secs(time_modified: i64, now: i64) -> u32 {
    let remaining_ms = (time_modified + DRAFT_TTL_MS - now).clamp(1000, DRAFT_TTL_MS);
    (remaining_ms / 1000) as u32
}

pub(crate) fn check_form_data_size(form_data: &str) -> Result<()> {
    if form_data.len() > MAX_FORM_DATA_BYTES {
        return Err(Error::FormDataTooLarge(form_data.len()));
    }
    Ok(())
}

pub(crate) fn encrypt(encdec: &dyn EncryptorDecryptor, cleartext: &str) -> Result<String> {
    let bytes = encdec.encrypt(cleartext.as_bytes().to_vec())?;
    String::from_utf8(bytes).map_err(|_| Error::CryptoNotUtf8)
}

pub(crate) fn decrypt(encdec: &dyn EncryptorDecryptor, ciphertext: &str) -> Result<String> {
    let bytes = encdec.decrypt(ciphertext.as_bytes().to_vec())?;
    String::from_utf8(bytes).map_err(|_| Error::CryptoNotUtf8)
}

fn select_guids(conn: &Connection, sql: &str, value: &dyn rusqlite::ToSql) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(&[(":value", value)], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Deletes drafts the user (or the app on their behalf) removed, recording
/// tombstones so the deletion syncs.
pub(crate) fn delete_with_tombstones(conn: &Connection, guids: &[String]) -> Result<()> {
    let now = now_millis();
    for guid in guids {
        conn.execute(
            "DELETE FROM drafts WHERE guid = :guid",
            named_params! { ":guid": guid },
        )?;
        insert_tombstone(conn, guid, now)?;
    }
    Ok(())
}

pub(crate) fn insert_tombstone(conn: &Connection, guid: &str, time_deleted: i64) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO tombstones (guid, time_deleted) VALUES (:guid, :time_deleted)",
        named_params! { ":guid": guid, ":time_deleted": time_deleted },
    )?;
    Ok(())
}

/// Keeps only the `MAX_DRAFTS` most recently modified drafts. Like expiry,
/// this is local housekeeping, so it doesn't record tombstones.
fn evict_over_limit(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM drafts WHERE guid IN (
             SELECT guid FROM drafts ORDER BY time_modified DESC LIMIT -1 OFFSET :max
         )",
        named_params! { ":max": MAX_DRAFTS as i64 },
    )?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod test {
    use super::*;
    use db_crypto::{ApiResult as CryptoResult, DbCryptoApiError};

    /// Stands in for real encryption so tests don't need NSS. Marks the text,
    /// so tests can tell it was "encrypted".
    pub struct FakeEncDec;

    impl EncryptorDecryptor for FakeEncDec {
        fn encrypt(&self, cleartext: Vec<u8>) -> CryptoResult<Vec<u8>> {
            Ok([b"enc:".to_vec(), cleartext].concat())
        }

        fn decrypt(&self, ciphertext: Vec<u8>) -> CryptoResult<Vec<u8>> {
            ciphertext.strip_prefix(b"enc:").map(|c| c.to_vec()).ok_or(
                DbCryptoApiError::DecryptionFailed {
                    reason: "not ours".into(),
                },
            )
        }
    }

    pub fn new_store() -> FormDraftsStore {
        error_support::init_for_tests();
        FormDraftsStore::new_memory(Arc::new(FakeEncDec))
    }

    pub fn input(url: &str, form_data: &str) -> FormDraftInput {
        FormDraftInput {
            url: url.into(),
            format_version: "1".into(),
            form_data: form_data.into(),
        }
    }

    /// Ages a draft, for tests about expiry and ordering.
    pub fn set_time_modified(store: &FormDraftsStore, guid: &str, time_modified: i64) {
        store
            .lock_db()
            .unwrap()
            .conn
            .execute(
                "UPDATE drafts SET time_modified = ? WHERE guid = ?",
                rusqlite::params![time_modified, guid],
            )
            .unwrap();
    }

    pub fn tombstones(store: &FormDraftsStore) -> Vec<String> {
        let db = store.lock_db().unwrap();
        let mut stmt = db.conn.prepare("SELECT guid FROM tombstones").unwrap();
        let rows = stmt.query_map([], |row| row.get(0)).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    }

    #[test]
    fn test_save_and_get() {
        let store = new_store();
        let saved = store
            .save(input("https://example.com/form", r#"{"id":{"a":"1"}}"#))
            .unwrap();
        let got = store.get("https://example.com/form").unwrap().unwrap();
        assert_eq!(got, saved);
        assert_eq!(got.form_data, r#"{"id":{"a":"1"}}"#);
        assert!(store.get("https://example.com/other").unwrap().is_none());
        // URLs aren't normalized; the caller passes them the same way every time.
        assert!(store.get("https://example.com/form#x").unwrap().is_none());
        assert!(store.get("https://EXAMPLE.com/form").unwrap().is_none());

        // The form data is stored encrypted, the rest isn't.
        let enc: String = store
            .lock_db()
            .unwrap()
            .conn
            .query_row("SELECT form_data_enc FROM drafts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(enc, r#"enc:{"id":{"a":"1"}}"#);
    }

    #[test]
    fn test_save_replaces_the_page_draft() {
        let store = new_store();
        let first = store.save(input("https://example.com/", "{}")).unwrap();
        set_time_modified(&store, &first.guid, first.time_modified - 1000);
        let second = store
            .save(input("https://example.com/", r#"{"x":1}"#))
            .unwrap();
        assert_eq!(second.guid, first.guid);
        assert_eq!(second.time_created, first.time_created);
        assert_eq!(store.list().unwrap().len(), 1);
        assert_eq!(
            store
                .get("https://example.com/")
                .unwrap()
                .unwrap()
                .form_data,
            r#"{"x":1}"#
        );
    }

    #[test]
    fn test_rejects_oversized_form_data() {
        let store = new_store();
        let huge = "x".repeat(MAX_FORM_DATA_BYTES + 1);
        assert!(matches!(
            store.save(input("https://example.com/", &huge)),
            Err(FormDraftsApiError::InvalidInput { .. })
        ));
        assert!(store.list().unwrap().is_empty());
    }

    #[test]
    fn test_deletes_record_tombstones() {
        let store = new_store();
        let a = store.save(input("https://a.example.com/", "{}")).unwrap();
        let b = store.save(input("https://b.example.com/", "{}")).unwrap();
        let c = store.save(input("https://other.org/", "{}")).unwrap();

        assert!(store.delete(&a.guid).unwrap());
        assert!(!store.delete(&a.guid).unwrap());
        store.delete_by_host("example.com").unwrap();
        let left: Vec<_> = store.list().unwrap().into_iter().map(|d| d.guid).collect();
        assert_eq!(left, vec![c.guid.clone()]);

        assert!(store.delete_by_url("https://other.org/").unwrap());
        let mut deleted = tombstones(&store);
        deleted.sort();
        let mut expected = vec![a.guid, b.guid, c.guid];
        expected.sort();
        assert_eq!(deleted, expected);
    }

    #[test]
    fn test_delete_since_and_all() {
        let store = new_store();
        let old = store.save(input("https://example.com/old", "{}")).unwrap();
        let new = store.save(input("https://example.com/new", "{}")).unwrap();
        set_time_modified(&store, &old.guid, new.time_modified - 60_000);

        store.delete_since(new.time_modified - 1000).unwrap();
        let left: Vec<_> = store.list().unwrap().into_iter().map(|d| d.guid).collect();
        assert_eq!(left, vec![old.guid]);

        store.delete_all().unwrap();
        assert!(store.list().unwrap().is_empty());
        assert_eq!(tombstones(&store).len(), 2);
    }

    #[test]
    fn test_expiry() {
        let store = new_store();
        let draft = store.save(input("https://example.com/", "{}")).unwrap();
        set_time_modified(&store, &draft.guid, expiry_cutoff(now_millis()) - 1);
        // Expired drafts are hidden right away and dropped by `prune()`.
        assert!(store.get("https://example.com/").unwrap().is_none());
        assert!(store.list().unwrap().is_empty());
        store.prune().unwrap();
        let count: i64 = store
            .lock_db()
            .unwrap()
            .conn
            .query_row("SELECT COUNT(*) FROM drafts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
        // Expiry is local housekeeping, not a deletion to sync.
        assert!(tombstones(&store).is_empty());
    }

    #[test]
    fn test_limit_evicts_oldest() {
        let store = new_store();
        let now = now_millis();
        for i in 0..MAX_DRAFTS {
            let d = store
                .save(input(&format!("https://example.com/{i}"), "{}"))
                .unwrap();
            set_time_modified(&store, &d.guid, now - 1000 * (MAX_DRAFTS - i) as i64);
        }
        store.save(input("https://example.com/new", "{}")).unwrap();
        let drafts = store.list().unwrap();
        assert_eq!(drafts.len(), MAX_DRAFTS);
        assert!(drafts.iter().all(|d| d.url != "https://example.com/0"));
        assert!(tombstones(&store).is_empty());
    }

    #[test]
    fn test_shutdown_releases_encryptor() {
        error_support::init_for_tests();
        let encdec = Arc::new(FakeEncDec);
        let store = Arc::new(FormDraftsStore::new_memory(encdec.clone()));
        store.save(input("https://example.com/", "{}")).unwrap();
        // Sync engines only hold the store, so they don't keep the encryptor alive.
        let engine = crate::FormDraftsEngine::new(Arc::clone(&store));
        assert_eq!(Arc::strong_count(&encdec), 2);

        store.shutdown();
        assert_eq!(Arc::strong_count(&encdec), 1);
        assert!(matches!(
            store.list(),
            Err(FormDraftsApiError::UnexpectedError { .. })
        ));
        assert!(sync15::engine::SyncEngine::last_sync(&engine).is_err());
        // Shutting down twice is fine.
        store.shutdown();
    }

    #[test]
    fn test_remaining_ttl() {
        let now = now_millis();
        assert_eq!(remaining_ttl_secs(now, now), DRAFT_TTL_SECS);
        assert_eq!(remaining_ttl_secs(now - DRAFT_TTL_MS + 5000, now), 5);
        assert_eq!(remaining_ttl_secs(now - 2 * DRAFT_TTL_MS, now), 1);
        assert_eq!(remaining_ttl_secs(now + 60_000, now), DRAFT_TTL_SECS);
    }
}
