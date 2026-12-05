/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

//! Form drafts: a half-filled form, stored per page so it can be continued on
//! another device.
//!
//! The form data is an opaque JSON string from
//! `SessionStoreUtils.collectFormData()`; this component encrypts, stores
//! and syncs it but never looks inside. Whether to save at all (private
//! browsing, the pref, per-site exceptions) is up to the caller.

#![allow(unknown_lints)]
#![warn(rust_2018_idioms)]

mod error;
mod schema;
mod store;
mod sync;
mod url;

pub use crate::error::{ApiResult, Error, FormDraftsApiError, Result};
pub use crate::store::{FormDraft, FormDraftInfo, FormDraftInput, FormDraftsStore};
pub use crate::sync::{get_registered_sync_engine, FormDraftsBridgedEngine, FormDraftsEngine};

use db_crypto::{EncryptorDecryptor, ManagedEncryptorDecryptor, StaticKeyManager};
use error_support::handle_error;
use std::sync::Arc;

#[cfg(feature = "keydb")]
use db_crypto::{NSSKeyManager, PrimaryPasswordAuthenticator};

/// The name the formdrafts key is stored under in NSS.
#[cfg(feature = "keydb")]
const KEY_NAME: &str = "as-formdrafts-key";

uniffi::setup_scaffolding!("formdrafts");

/// Create a new, random, encryption key.
#[uniffi::export]
#[handle_error(Error)]
pub fn create_formdrafts_key() -> ApiResult<String> {
    Ok(db_crypto::create_key()?)
}

/// Create a store whose encryption key is given directly. Exists because
/// UniFFI's JavaScript bindings can't pass a foreign `EncryptorDecryptor`.
#[uniffi::export]
pub fn create_formdrafts_store_with_static_key_manager(
    path: String,
    key: String,
) -> ApiResult<Arc<FormDraftsStore>> {
    let encdec = ManagedEncryptorDecryptor::new(Arc::new(StaticKeyManager::new(key)));
    check_key(&encdec)?;
    Ok(Arc::new(FormDraftsStore::new(path, Arc::new(encdec))?))
}

/// Create a store whose key is kept in NSS's `key4.db`, behind the primary
/// password if one is set. Unlike the static-key version this doesn't check
/// the key up front, since getting it may prompt for the primary password.
#[cfg(feature = "keydb")]
#[uniffi::export]
pub fn create_formdrafts_store_with_nss_keymanager(
    path: String,
    primary_password_authenticator: Arc<dyn PrimaryPasswordAuthenticator>,
) -> ApiResult<Arc<FormDraftsStore>> {
    let key_manager = NSSKeyManager::new(KEY_NAME.to_string(), primary_password_authenticator);
    let encdec = ManagedEncryptorDecryptor::new(Arc::new(key_manager));
    Ok(Arc::new(FormDraftsStore::new(path, Arc::new(encdec))?))
}

/// Reject a key that can't round-trip, instead of failing on first use.
#[handle_error(Error)]
fn check_key(encdec: &dyn EncryptorDecryptor) -> ApiResult<()> {
    let canary = encdec.encrypt(b"formdrafts".to_vec())?;
    encdec.decrypt(canary)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_static_key_store_roundtrip() {
        nss_as::ensure_initialized();
        let dir = std::env::temp_dir().join(format!("formdrafts-{}", sync_guid::Guid::random()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("formdrafts.db").to_string_lossy().into_owned();

        let key = create_formdrafts_key().unwrap();
        let store = create_formdrafts_store_with_static_key_manager(path.clone(), key).unwrap();
        store
            .save(FormDraftInput {
                url: "https://example.com/".into(),
                format_version: "1".into(),
                form_data: r#"{"id":{"q":"hello"}}"#.into(),
            })
            .unwrap();
        let got = store.get("https://example.com/").unwrap().unwrap();
        assert_eq!(got.form_data, r#"{"id":{"q":"hello"}}"#);
        drop(store);

        // A different key can't read the drafts.
        let other =
            create_formdrafts_store_with_static_key_manager(path, create_formdrafts_key().unwrap())
                .unwrap();
        assert_eq!(other.list().unwrap().len(), 1);
        assert!(matches!(
            other.get("https://example.com/"),
            Err(FormDraftsApiError::CryptoError { .. })
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn test_rejects_bad_key() {
        nss_as::ensure_initialized();
        assert!(
            create_formdrafts_store_with_static_key_manager(":memory:".into(), "nope".into())
                .is_err()
        );
    }
}
