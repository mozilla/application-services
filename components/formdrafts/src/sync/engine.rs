/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

//! Syncs drafts as whole records, last writer wins: no mirror, no merging.
//!
//! There's at most one draft per page. When two devices each created one for
//! the same page, every device keeps the newer one and deletes the other.

use super::record::FormDraftRecord;
use crate::schema::{COLLECTION_SYNCID_META_KEY, GLOBAL_SYNCID_META_KEY, LAST_SYNC_META_KEY};
use crate::store::{self, FormDraftsStore, DRAFT_TTL_SECS};
use anyhow::Result;
use db_crypto::EncryptorDecryptor;
use error_support::{info, warn};
use parking_lot::Mutex;
use rusqlite::{named_params, Connection, OptionalExtension, ToSql};
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use sync15::bso::{IncomingBso, IncomingKind, OutgoingBso, OutgoingEnvelope};
use sync15::engine::{
    CollSyncIds, CollectionRequest, EngineSyncAssociation, SyncEngine, SyncEngineId,
};
use sync15::{telemetry, ClientData, CollectionName, ServerTimestamp};
use sync_guid::Guid;

const COLLECTION_NAME: &str = "formdrafts";

lazy_static::lazy_static! {
    // What the sync manager will use, see `register_with_sync_manager()`.
    static ref STORE_FOR_MANAGER: Mutex<Weak<FormDraftsStore>> = Mutex::new(Weak::new());
}

/// Called by the sync manager to get a sync engine via the store previously
/// registered with the sync manager.
pub fn get_registered_sync_engine(engine_id: &SyncEngineId) -> Option<Box<dyn SyncEngine>> {
    let store = STORE_FOR_MANAGER.lock().upgrade()?;
    match engine_id {
        SyncEngineId::FormDrafts => Some(Box::new(FormDraftsEngine::new(store))),
        // A static error, not something runtime conditions can influence.
        _ => unreachable!("can't provide unknown engine: {}", engine_id),
    }
}

#[uniffi::export]
impl FormDraftsStore {
    /// Makes this store available to the sync manager.
    pub fn register_with_sync_manager(self: Arc<Self>) {
        *STORE_FOR_MANAGER.lock() = Arc::downgrade(&self);
    }
}

pub struct FormDraftsEngine {
    store: Arc<FormDraftsStore>,
    // Drafts are few, so incoming records are simply held until `apply()`.
    staged: Mutex<Vec<IncomingBso>>,
    // The change counter of each draft we're uploading, as of `apply()`, so
    // that a draft changed again before `set_uploaded()` still syncs next time.
    uploading: Mutex<HashMap<Guid, i64>>,
    // Our Sync device name, from `set_clients()`, stamped on drafts we upload.
    local_device_name: Mutex<Option<String>>,
}

impl FormDraftsEngine {
    pub fn new(store: Arc<FormDraftsStore>) -> Self {
        Self {
            store,
            staged: Default::default(),
            uploading: Default::default(),
            local_device_name: Default::default(),
        }
    }
}

impl SyncEngine for FormDraftsEngine {
    fn collection_name(&self) -> CollectionName {
        COLLECTION_NAME.into()
    }

    /// The store owns the encryptor; a key handed over by the sync manager is unused.
    fn set_local_encryption_key(&mut self, _key: &str) -> Result<()> {
        warn!("set_local_encryption_key: ignored, the store owns the encryptor");
        Ok(())
    }

    fn set_clients(&self, get_client_data: &dyn Fn() -> ClientData) -> Result<()> {
        let client_data = get_client_data();
        *self.local_device_name.lock() = client_data
            .recent_clients
            .get(&client_data.local_client_id)
            .map(|client| client.device_name.clone());
        Ok(())
    }

    fn sync_started(&self) -> Result<()> {
        self.staged.lock().clear();
        self.uploading.lock().clear();
        Ok(())
    }

    fn stage_incoming(
        &self,
        inbound: Vec<IncomingBso>,
        _telem: &mut telemetry::Engine,
    ) -> Result<()> {
        self.staged.lock().extend(inbound);
        Ok(())
    }

    fn apply(
        &self,
        timestamp: ServerTimestamp,
        telem: &mut telemetry::Engine,
    ) -> Result<Vec<OutgoingBso>> {
        let incoming = std::mem::take(&mut *self.staged.lock());
        let db = self.store.lock_db()?;
        let (conn, encdec) = (&db.conn, db.encdec.as_ref());
        let tx = conn.unchecked_transaction()?;
        let now = store::now_millis();

        let mut incoming_telemetry = telemetry::EngineIncoming::new();
        // Tombstones carry no time, so they go last: a draft for the same page
        // under another guid must first be merged, or its newer edit is lost.
        let (tombstones, contents): (Vec<_>, Vec<_>) = incoming
            .into_iter()
            .map(|bso| bso.into_content::<FormDraftRecord>())
            .partition(|content| matches!(content.kind, IncomingKind::Tombstone));
        for content in contents.into_iter().chain(tombstones) {
            match content.kind {
                IncomingKind::Tombstone => {
                    let guid = content.envelope.id;
                    tx.execute(
                        "DELETE FROM drafts WHERE guid = :guid",
                        named_params! { ":guid": guid },
                    )?;
                    tx.execute(
                        "DELETE FROM tombstones WHERE guid = :guid",
                        named_params! { ":guid": guid },
                    )?;
                    incoming_telemetry.applied(1);
                }
                IncomingKind::Content(record) => {
                    if apply_incoming(&tx, encdec, record, now)? {
                        incoming_telemetry.applied(1);
                    } else {
                        incoming_telemetry.failed(1);
                    }
                }
                IncomingKind::Malformed => {
                    warn!("Ignoring malformed incoming form draft");
                    incoming_telemetry.failed(1);
                }
            }
        }
        telem.incoming(incoming_telemetry);

        // Desktop's bridged engine passes zero and tracks the timestamp itself.
        if timestamp != ServerTimestamp(0) {
            put_meta(&tx, LAST_SYNC_META_KEY, &timestamp.as_millis())?;
        }

        let (outgoing, uploading) =
            fetch_outgoing(&tx, encdec, self.local_device_name.lock().as_deref(), now)?;
        tx.commit()?;
        *self.uploading.lock() = uploading;
        info!("formdrafts: uploading {} records", outgoing.len());
        Ok(outgoing)
    }

    fn set_uploaded(&self, new_timestamp: ServerTimestamp, ids: Vec<Guid>) -> Result<()> {
        let uploading = self.uploading.lock();
        let db = self.store.lock_db()?;
        let conn = &db.conn;
        let tx = conn.unchecked_transaction()?;
        put_meta(&tx, LAST_SYNC_META_KEY, &new_timestamp.as_millis())?;
        for guid in ids {
            match uploading.get(&guid) {
                Some(counter) => tx.execute(
                    "UPDATE drafts SET sync_change_counter = MAX(sync_change_counter - :counter, 0)
                     WHERE guid = :guid",
                    named_params! { ":counter": counter, ":guid": guid },
                )?,
                None => tx.execute(
                    "DELETE FROM tombstones WHERE guid = :guid",
                    named_params! { ":guid": guid },
                )?,
            };
        }
        tx.commit()?;
        Ok(())
    }

    fn get_collection_request(
        &self,
        server_timestamp: ServerTimestamp,
    ) -> Result<Option<CollectionRequest>> {
        let since = self.last_sync()?.unwrap_or_default();
        Ok(if since == server_timestamp {
            None
        } else {
            Some(
                CollectionRequest::new(COLLECTION_NAME.into())
                    .full()
                    .newer_than(since),
            )
        })
    }

    fn get_sync_assoc(&self) -> Result<EngineSyncAssociation> {
        let db = self.store.lock_db()?;
        let conn = &db.conn;
        let global = get_meta::<String>(conn, GLOBAL_SYNCID_META_KEY)?;
        let coll = get_meta::<String>(conn, COLLECTION_SYNCID_META_KEY)?;
        Ok(match (global, coll) {
            (Some(global), Some(coll)) => EngineSyncAssociation::Connected(CollSyncIds {
                global: Guid::from_string(global),
                coll: Guid::from_string(coll),
            }),
            _ => EngineSyncAssociation::Disconnected,
        })
    }

    /// Prepares for a first sync: everything local gets uploaded again, and
    /// unsynced deletions are forgotten since we can't know what the server has.
    fn reset(&self, assoc: &EngineSyncAssociation) -> Result<()> {
        let db = self.store.lock_db()?;
        let conn = &db.conn;
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            "UPDATE drafts SET sync_change_counter = 1;
             DELETE FROM tombstones;",
        )?;
        put_meta(&tx, LAST_SYNC_META_KEY, &0)?;
        match assoc {
            EngineSyncAssociation::Disconnected => {
                delete_meta(&tx, GLOBAL_SYNCID_META_KEY)?;
                delete_meta(&tx, COLLECTION_SYNCID_META_KEY)?;
            }
            EngineSyncAssociation::Connected(ids) => {
                put_meta(&tx, GLOBAL_SYNCID_META_KEY, &ids.global.as_str())?;
                put_meta(&tx, COLLECTION_SYNCID_META_KEY, &ids.coll.as_str())?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn wipe(&self) -> Result<()> {
        self.store
            .lock_db()?
            .conn
            .execute_batch("DELETE FROM drafts; DELETE FROM tombstones;")?;
        Ok(())
    }

    fn last_sync(&self) -> Result<Option<ServerTimestamp>> {
        let db = self.store.lock_db()?;
        let conn = &db.conn;
        Ok(get_meta::<i64>(conn, LAST_SYNC_META_KEY)?.map(ServerTimestamp))
    }

    fn reset_last_sync(&self) -> Result<()> {
        let db = self.store.lock_db()?;
        let conn = &db.conn;
        put_meta(conn, LAST_SYNC_META_KEY, &0)
    }
}

struct LocalDraft {
    guid: String,
    time_modified: i64,
}

/// Applies one incoming draft, last writer wins. Returns false if the record
/// was unusable and ignored.
fn apply_incoming(
    conn: &Connection,
    encdec: &dyn EncryptorDecryptor,
    record: FormDraftRecord,
    now: i64,
) -> Result<bool> {
    if store::check_form_data_size(&record.form_data).is_err() {
        warn!("Ignoring incoming form draft with oversized form data");
        return Ok(false);
    }
    if record.time_modified < store::expiry_cutoff(now) {
        // The server should have expired it already.
        return Ok(true);
    }
    let guid = record.id.as_str();

    // A newer local deletion wins, and its tombstone stays queued.
    let time_deleted: Option<i64> = conn
        .query_row(
            "SELECT time_deleted FROM tombstones WHERE guid = :guid",
            named_params! { ":guid": guid },
            |row| row.get(0),
        )
        .optional()?;
    if time_deleted.is_some_and(|t| t >= record.time_modified) {
        return Ok(true);
    }

    // A newer local version of the same draft wins; make sure it uploads.
    if let Some(local) = find_draft(conn, guid)? {
        if local.time_modified > record.time_modified {
            conn.execute(
                "UPDATE drafts SET sync_change_counter = MAX(sync_change_counter, 1)
                 WHERE guid = :guid",
                named_params! { ":guid": guid },
            )?;
            return Ok(true);
        }
    }

    // Another draft for the same page, begun on another device: every device
    // keeps the smaller guid, so they agree whatever synced when, and the
    // newer content. The other guid is deleted everywhere.
    if let Some(other) = find_other_draft_for_url(conn, &record.url, guid)? {
        let local_is_newer = other.time_modified > record.time_modified;
        if other.guid.as_str() < guid {
            if !local_is_newer {
                conn.execute(
                    "UPDATE drafts SET format_version = :format_version,
                                       form_data_enc = :form_data_enc,
                                       device_name = :device_name,
                                       time_modified = :time_modified,
                                       sync_change_counter = MAX(sync_change_counter, 1)
                     WHERE guid = :guid",
                    named_params! {
                        ":guid": other.guid,
                        ":format_version": record.format_version,
                        ":form_data_enc": store::encrypt(encdec, &record.form_data)?,
                        ":device_name": record.device_name,
                        ":time_modified": record.time_modified,
                    },
                )?;
            }
            store::insert_tombstone(conn, guid, now)?;
            return Ok(true);
        }
        if local_is_newer {
            conn.execute(
                "DELETE FROM tombstones WHERE guid = :guid",
                named_params! { ":guid": guid },
            )?;
            conn.execute(
                "UPDATE drafts SET guid = :guid,
                                   sync_change_counter = MAX(sync_change_counter, 1)
                 WHERE guid = :other",
                named_params! { ":guid": guid, ":other": other.guid },
            )?;
            store::insert_tombstone(conn, &other.guid, now)?;
            return Ok(true);
        }
        store::delete_with_tombstones(conn, &[other.guid])?;
    }

    conn.execute(
        "DELETE FROM tombstones WHERE guid = :guid",
        named_params! { ":guid": guid },
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO drafts (guid, url, format_version, form_data_enc, device_name,
                                        time_created, time_modified, sync_change_counter)
         VALUES (:guid, :url, :format_version, :form_data_enc, :device_name,
                 :time_created, :time_modified, 0)",
        named_params! {
            ":guid": guid,
            ":url": record.url,
            ":format_version": record.format_version,
            ":form_data_enc": store::encrypt(encdec, &record.form_data)?,
            ":device_name": record.device_name,
            ":time_created": record.time_created,
            ":time_modified": record.time_modified,
        },
    )?;
    Ok(true)
}

fn find_draft(conn: &Connection, guid: &str) -> Result<Option<LocalDraft>> {
    query_local_draft(
        conn,
        "SELECT guid, time_modified FROM drafts WHERE guid = :guid",
        named_params! { ":guid": guid },
    )
}

/// A draft for `url` other than `guid`.
fn find_other_draft_for_url(
    conn: &Connection,
    url: &str,
    guid: &str,
) -> Result<Option<LocalDraft>> {
    query_local_draft(
        conn,
        "SELECT guid, time_modified FROM drafts WHERE url = :url AND guid != :guid",
        named_params! { ":url": url, ":guid": guid },
    )
}

fn query_local_draft(
    conn: &Connection,
    sql: &str,
    params: &[(&str, &dyn ToSql)],
) -> Result<Option<LocalDraft>> {
    Ok(conn
        .query_row(sql, params, |row| {
            Ok(LocalDraft {
                guid: row.get(0)?,
                time_modified: row.get(1)?,
            })
        })
        .optional()?)
}

/// Changed drafts and unsynced deletions, plus the change counter of each draft.
fn fetch_outgoing(
    conn: &Connection,
    encdec: &dyn EncryptorDecryptor,
    local_device_name: Option<&str>,
    now: i64,
) -> Result<(Vec<OutgoingBso>, HashMap<Guid, i64>)> {
    let mut outgoing = vec![];
    let mut uploading = HashMap::new();

    let mut stmt = conn.prepare(
        "SELECT guid, url, format_version, form_data_enc, device_name, time_created,
                time_modified, sync_change_counter
         FROM drafts WHERE sync_change_counter > 0 AND time_modified >= :cutoff",
    )?;
    let mut rows = stmt.query(named_params! { ":cutoff": store::expiry_cutoff(now) })?;
    while let Some(row) = rows.next()? {
        let record = FormDraftRecord {
            id: Guid::from_string(row.get("guid")?),
            url: row.get("url")?,
            format_version: row.get("format_version")?,
            form_data: store::decrypt(encdec, &row.get::<_, String>("form_data_enc")?)?,
            // A draft changed elsewhere keeps its device, eg when re-uploaded after a reset.
            device_name: row
                .get::<_, Option<String>>("device_name")?
                .or_else(|| local_device_name.map(str::to_owned)),
            time_created: row.get("time_created")?,
            time_modified: row.get("time_modified")?,
        };
        let envelope = OutgoingEnvelope {
            id: record.id.clone(),
            // The server expires the draft when we do.
            ttl: Some(store::remaining_ttl_secs(record.time_modified, now)),
            ..Default::default()
        };
        uploading.insert(record.id.clone(), row.get("sync_change_counter")?);
        outgoing.push(OutgoingBso::from_content(envelope, record)?);
    }

    let mut stmt = conn.prepare("SELECT guid FROM tombstones")?;
    let guids = stmt.query_map([], |row| row.get::<_, String>(0))?;
    for guid in guids {
        outgoing.push(OutgoingBso::new_tombstone(OutgoingEnvelope {
            id: Guid::from_string(guid?),
            ttl: Some(DRAFT_TTL_SECS),
            ..Default::default()
        }));
    }
    Ok((outgoing, uploading))
}

fn put_meta(conn: &Connection, key: &str, value: &dyn ToSql) -> Result<()> {
    conn.execute(
        "REPLACE INTO meta (key, value) VALUES (:key, :value)",
        &[(":key", &key as &dyn ToSql), (":value", value)],
    )?;
    Ok(())
}

fn get_meta<T: rusqlite::types::FromSql>(conn: &Connection, key: &str) -> Result<Option<T>> {
    Ok(conn
        .query_row(
            "SELECT value FROM meta WHERE key = :key",
            named_params! { ":key": key },
            |row| row.get(0),
        )
        .optional()?)
}

fn delete_meta(conn: &Connection, key: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM meta WHERE key = :key",
        named_params! { ":key": key },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::test::{input, new_store, set_time_modified, tombstones};
    use crate::FormDraft;
    use serde_json::Value;

    /// Just enough of a server: the latest record per guid.
    #[derive(Default)]
    struct Server {
        records: HashMap<Guid, OutgoingBso>,
        timestamp: i64,
    }

    impl Server {
        fn sync(&mut self, store: &Arc<FormDraftsStore>, device_name: &str) {
            let engine = FormDraftsEngine::new(Arc::clone(store));
            let mut telem = telemetry::Engine::new("formdrafts");
            engine.sync_started().unwrap();
            engine
                .set_clients(&|| ClientData {
                    local_client_id: "me".into(),
                    recent_clients: HashMap::from([(
                        "me".into(),
                        sync15::RemoteClient {
                            fxa_device_id: None,
                            device_name: device_name.into(),
                            device_type: sync15::DeviceType::Desktop,
                        },
                    )]),
                })
                .unwrap();
            let incoming = self
                .records
                .values()
                .map(|r| r.to_test_incoming())
                .collect();
            engine.stage_incoming(incoming, &mut telem).unwrap();
            self.timestamp += 1;
            let outgoing = engine
                .apply(ServerTimestamp(self.timestamp), &mut telem)
                .unwrap();
            let ids = outgoing.iter().map(|r| r.envelope.id.clone()).collect();
            for record in outgoing {
                self.records.insert(record.envelope.id.clone(), record);
            }
            engine
                .set_uploaded(ServerTimestamp(self.timestamp), ids)
                .unwrap();
            engine.sync_finished().unwrap();
        }

        fn payload(&self, guid: &str) -> Value {
            serde_json::from_str(&self.records[&Guid::new(guid)].payload).unwrap()
        }
    }

    fn form_data(store: &FormDraftsStore, url: &str) -> Option<String> {
        store.get(url).unwrap().map(|d| d.form_data)
    }

    fn change_counter(store: &FormDraftsStore, guid: &str) -> i64 {
        store
            .lock_db()
            .unwrap()
            .conn
            .query_row(
                "SELECT sync_change_counter FROM drafts WHERE guid = ?",
                [guid],
                |r| r.get(0),
            )
            .unwrap()
    }

    #[test]
    fn test_draft_moves_to_other_device() {
        let (a, b) = (Arc::new(new_store()), Arc::new(new_store()));
        let mut server = Server::default();
        let draft = a
            .save(input("https://example.com/form", r#"{"id":{"q":"hi"}}"#))
            .unwrap();

        server.sync(&a, "Laptop");
        // The record carries the form data as an opaque string, with a TTL.
        let payload = server.payload(&draft.guid);
        assert_eq!(payload["formData"], r#"{"id":{"q":"hi"}}"#);
        assert_eq!(payload["formatVersion"], "1");
        let ttl = server.records[&Guid::new(&draft.guid)]
            .envelope
            .ttl
            .unwrap();
        assert!(ttl > DRAFT_TTL_SECS - 60 && ttl <= DRAFT_TTL_SECS);
        assert_eq!(change_counter(&a, &draft.guid), 0);

        assert_eq!(payload["deviceName"], "Laptop");
        // Locally it's still "this device".
        assert_eq!(a.list().unwrap()[0].device_name, None);

        server.sync(&b, "Phone");
        let got = b.get("https://example.com/form").unwrap().unwrap();
        assert_eq!(got.device_name.as_deref(), Some("Laptop"));
        assert_eq!(b.list().unwrap()[0].device_name.as_deref(), Some("Laptop"));
        assert_eq!(
            got,
            FormDraft {
                device_name: Some("Laptop".into()),
                ..draft.clone()
            }
        );
        // Applying an incoming draft doesn't queue it for upload again.
        assert_eq!(change_counter(&b, &draft.guid), 0);
    }

    #[test]
    fn test_newer_edit_wins() {
        let (a, b) = (Arc::new(new_store()), Arc::new(new_store()));
        let mut server = Server::default();
        let draft = a.save(input("https://example.com/", "{}")).unwrap();
        set_time_modified(&a, &draft.guid, draft.time_modified - 10_000);
        server.sync(&a, "Laptop");
        server.sync(&b, "Phone");

        b.save(input("https://example.com/", r#"{"from":"b"}"#))
            .unwrap();
        // Changing a draft locally makes it this device's again.
        assert_eq!(b.list().unwrap()[0].device_name, None);
        server.sync(&b, "Phone");
        server.sync(&a, "Laptop");
        assert_eq!(
            form_data(&a, "https://example.com/").unwrap(),
            r#"{"from":"b"}"#
        );

        // An older incoming version doesn't overwrite a newer local one.
        let stale = a
            .save(input("https://example.com/", r#"{"from":"a"}"#))
            .unwrap();
        set_time_modified(&a, &stale.guid, stale.time_modified - 20_000);
        server.sync(&a, "Laptop");
        server.sync(&b, "Phone");
        assert_eq!(
            form_data(&b, "https://example.com/").unwrap(),
            r#"{"from":"b"}"#
        );
        // ...and the newer local version is uploaded again, so A catches up.
        server.sync(&b, "Phone");
        server.sync(&a, "Laptop");
        assert_eq!(
            form_data(&a, "https://example.com/").unwrap(),
            r#"{"from":"b"}"#
        );
        assert_eq!(a.list().unwrap()[0].device_name.as_deref(), Some("Phone"));
    }

    #[test]
    fn test_reupload_keeps_device() {
        let (a, b) = (Arc::new(new_store()), Arc::new(new_store()));
        let mut server = Server::default();
        let draft = b.save(input("https://example.com/", "{}")).unwrap();
        server.sync(&b, "Phone");
        server.sync(&a, "Laptop");

        // After a reset A uploads everything again, but the draft is still B's.
        FormDraftsEngine::new(Arc::clone(&a))
            .reset(&EngineSyncAssociation::Disconnected)
            .unwrap();
        server.sync(&a, "Laptop");
        assert_eq!(server.payload(&draft.guid)["deviceName"], "Phone");
    }

    #[test]
    fn test_deletion_syncs() {
        let (a, b) = (Arc::new(new_store()), Arc::new(new_store()));
        let mut server = Server::default();
        a.save(input("https://example.com/", "{}")).unwrap();
        server.sync(&a, "Laptop");
        server.sync(&b, "Phone");

        // Eg the form was submitted on B.
        assert!(b.delete_by_url("https://example.com/").unwrap());
        assert_eq!(tombstones(&b).len(), 1);
        server.sync(&b, "Phone");
        assert!(tombstones(&b).is_empty(), "uploaded tombstones are dropped");

        server.sync(&a, "Laptop");
        assert!(a.list().unwrap().is_empty());
        assert!(tombstones(&a).is_empty());
    }

    #[test]
    fn test_newer_local_deletion_wins() {
        let (a, b) = (Arc::new(new_store()), Arc::new(new_store()));
        let mut server = Server::default();
        let draft = a.save(input("https://example.com/", "{}")).unwrap();
        set_time_modified(&a, &draft.guid, draft.time_modified - 10_000);
        server.sync(&a, "Laptop");
        server.sync(&b, "Phone");
        b.delete(&draft.guid).unwrap();

        // B hasn't uploaded its deletion yet when it sees the (older) draft again.
        server.sync(&b, "Phone");
        assert!(b.list().unwrap().is_empty());
        server.sync(&a, "Laptop");
        assert!(a.list().unwrap().is_empty());
    }

    #[test]
    fn test_two_drafts_for_one_page() {
        let (a, b) = (Arc::new(new_store()), Arc::new(new_store()));
        let mut server = Server::default();
        let older = a
            .save(input("https://example.com/", r#"{"from":"a"}"#))
            .unwrap();
        set_time_modified(&a, &older.guid, older.time_modified - 10_000);
        let newer = b
            .save(input("https://example.com/", r#"{"from":"b"}"#))
            .unwrap();
        assert_ne!(older.guid, newer.guid);

        server.sync(&a, "Laptop");
        server.sync(&b, "Phone");
        server.sync(&a, "Laptop");
        // Both keep the smaller guid, with the newer content.
        let (kept, dropped) = if older.guid < newer.guid {
            (&older.guid, &newer.guid)
        } else {
            (&newer.guid, &older.guid)
        };
        for store in [&a, &b] {
            let drafts = store.list().unwrap();
            assert_eq!(drafts.len(), 1);
            assert_eq!(&drafts[0].guid, kept);
            assert_eq!(
                form_data(store, "https://example.com/").unwrap(),
                r#"{"from":"b"}"#
            );
        }
        // The other record was deleted on the server too.
        assert_eq!(server.payload(dropped)["deleted"], true);
    }

    /// Both devices started a draft for the same page, and one keeps editing
    /// while the other syncs: the latest edit must survive on both.
    #[test]
    fn test_two_drafts_for_one_page_while_editing() {
        for _ in 0..20 {
            let (a, b) = (Arc::new(new_store()), Arc::new(new_store()));
            let mut server = Server::default();
            let url = "https://example.com/";
            let first = a.save(input(url, r#"{"from":"a1"}"#)).unwrap();
            set_time_modified(&a, &first.guid, first.time_modified - 20_000);
            let other = b.save(input(url, r#"{"from":"b1"}"#)).unwrap();
            set_time_modified(&b, &other.guid, other.time_modified - 10_000);

            server.sync(&a, "Laptop");
            server.sync(&b, "Phone");
            a.save(input(url, r#"{"from":"a2"}"#)).unwrap();
            server.sync(&a, "Laptop");
            server.sync(&b, "Phone");

            for store in [&a, &b] {
                assert_eq!(store.list().unwrap().len(), 1);
                assert_eq!(form_data(store, url).as_deref(), Some(r#"{"from":"a2"}"#));
            }
        }
    }

    #[test]
    fn test_change_during_upload_stays_dirty() {
        let a = Arc::new(new_store());
        let engine = FormDraftsEngine::new(Arc::clone(&a));
        let mut telem = telemetry::Engine::new("formdrafts");
        let draft = a.save(input("https://example.com/", "{}")).unwrap();

        let outgoing = engine.apply(ServerTimestamp(1), &mut telem).unwrap();
        a.save(input("https://example.com/", r#"{"x":1}"#)).unwrap();
        let ids = outgoing.into_iter().map(|r| r.envelope.id).collect();
        engine.set_uploaded(ServerTimestamp(2), ids).unwrap();
        assert_eq!(change_counter(&a, &draft.guid), 1);
    }

    #[test]
    fn test_ignores_bad_incoming() {
        let a = Arc::new(new_store());
        let engine = FormDraftsEngine::new(Arc::clone(&a));
        let mut telem = telemetry::Engine::new("formdrafts");
        let now = store::now_millis();
        let record = |url: &str, form_data: String, time_modified: i64| {
            IncomingBso::from_test_content(FormDraftRecord {
                id: Guid::random(),
                url: url.into(),
                format_version: "1".into(),
                form_data,
                device_name: None,
                time_created: time_modified,
                time_modified,
            })
        };
        let incoming = vec![
            record("https://example.com/big", "x".repeat(70_000), now),
            record(
                "https://example.com/old",
                "{}".into(),
                store::expiry_cutoff(now) - 1,
            ),
            record("https://example.com/ok", "{}".into(), now),
        ];
        engine.stage_incoming(incoming, &mut telem).unwrap();
        let outgoing = engine.apply(ServerTimestamp(1), &mut telem).unwrap();
        assert!(outgoing.is_empty());
        let urls: Vec<_> = a.list().unwrap().into_iter().map(|d| d.url).collect();
        assert_eq!(urls, vec!["https://example.com/ok"]);
    }

    #[test]
    fn test_reset_and_wipe() {
        let a = Arc::new(new_store());
        let mut server = Server::default();
        let kept = a.save(input("https://example.com/a", "{}")).unwrap();
        let gone = a.save(input("https://example.com/b", "{}")).unwrap();
        server.sync(&a, "Laptop");
        a.delete(&gone.guid).unwrap();

        let engine = FormDraftsEngine::new(Arc::clone(&a));
        let ids = CollSyncIds {
            global: Guid::random(),
            coll: Guid::random(),
        };
        engine
            .reset(&EngineSyncAssociation::Connected(ids.clone()))
            .unwrap();
        assert_eq!(change_counter(&a, &kept.guid), 1);
        assert!(tombstones(&a).is_empty());
        assert_eq!(engine.last_sync().unwrap(), Some(ServerTimestamp(0)));
        assert_eq!(
            engine.get_sync_assoc().unwrap(),
            EngineSyncAssociation::Connected(ids)
        );

        engine.reset(&EngineSyncAssociation::Disconnected).unwrap();
        assert_eq!(
            engine.get_sync_assoc().unwrap(),
            EngineSyncAssociation::Disconnected
        );

        engine.wipe().unwrap();
        assert!(a.list().unwrap().is_empty());
    }
}
