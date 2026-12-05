/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

use error_support::{ErrorHandling, GetErrorHandling};

/// Result enum for the public API
pub type ApiResult<T> = std::result::Result<T, FormDraftsApiError>;

/// Result enum for internal functions
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FormDraftsApiError {
    #[error("Error executing SQL: {reason}")]
    SqlError { reason: String },

    #[error("Crypto Error: {reason}")]
    CryptoError { reason: String },

    /// The form data is too large.
    #[error("Invalid input: {reason}")]
    InvalidInput { reason: String },

    #[error("Unexpected Error: {reason}")]
    UnexpectedError { reason: String },
}

// The bridged engine wraps `sync15` methods returning `anyhow::Result`.
impl From<anyhow::Error> for FormDraftsApiError {
    fn from(value: anyhow::Error) -> Self {
        FormDraftsApiError::UnexpectedError {
            reason: value.to_string(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Error opening database: {0}")]
    OpenDatabaseError(#[from] sql_support::open_database::Error),

    #[error("Error executing SQL: {0}")]
    SqlError(#[from] rusqlite::Error),

    #[error("JSON Error: {0}")]
    JsonError(#[from] serde_json::Error),

    #[error("Encryption Error: {0}")]
    EncryptionError(#[from] db_crypto::DbCryptoApiError),

    #[error("Decrypted data is not valid UTF-8")]
    CryptoNotUtf8,

    #[error("Form data is {0} bytes, more than the limit")]
    FormDataTooLarge(usize),

    #[error("The store is shut down")]
    DatabaseClosed,
}

// See `support/error/README.md`, especially the warning about PII.
impl GetErrorHandling for Error {
    type ExternalError = FormDraftsApiError;

    fn get_error_handling(&self) -> ErrorHandling<Self::ExternalError> {
        match self {
            Self::OpenDatabaseError(e) => ErrorHandling::convert(FormDraftsApiError::SqlError {
                reason: e.to_string(),
            })
            .report_error("formdrafts-open-database-error"),

            Self::SqlError(e) => ErrorHandling::convert(FormDraftsApiError::SqlError {
                reason: e.to_string(),
            })
            .report_error("formdrafts-sql-error"),

            Self::JsonError(e) => ErrorHandling::convert(FormDraftsApiError::UnexpectedError {
                reason: e.to_string(),
            })
            .report_error("formdrafts-json-error"),

            Self::EncryptionError(e) => ErrorHandling::convert(FormDraftsApiError::CryptoError {
                reason: e.to_string(),
            })
            .report_error("formdrafts-encryption-error"),

            Self::CryptoNotUtf8 => ErrorHandling::convert(FormDraftsApiError::CryptoError {
                reason: self.to_string(),
            })
            .report_error("formdrafts-crypto-not-utf8"),

            Self::DatabaseClosed => ErrorHandling::convert(FormDraftsApiError::UnexpectedError {
                reason: self.to_string(),
            })
            .log_warning(),

            Self::FormDataTooLarge(_) => ErrorHandling::convert(FormDraftsApiError::InvalidInput {
                reason: self.to_string(),
            })
            .log_warning(),
        }
    }
}
