/* This Source Code Form is subject to the terms of the Mozilla Public
* License, v. 2.0. If a copy of the MPL was not distributed with this
* file, You can obtain one at http://mozilla.org/MPL/2.0/.
*/

use std::fmt::Display;
use std::time::Duration;

use error_support::warn;

use super::{MozAdsCacheMode, MozAdsCachePolicy, MozAdsNimbusConfig};
use crate::bytesize::ByteSize;
use crate::client::builder::AdsClientBuilder;
use crate::client::AdsRequestOptionOverride;
use crate::http_cache::CachePolicy;
use crate::positive_integer::PositiveInteger;

impl MozAdsNimbusConfig {
    /// Applies each known key to `builder` through its usual setter, so the
    /// builder validates the value like any other setting. Unknown keys and
    /// invalid values are logged and ignored.
    pub(crate) fn apply_to(&self, builder: &mut AdsClientBuilder) {
        let booleans = self
            .boolean_flags
            .iter()
            .filter_map(|(key, &value)| NimbusSetting::from_boolean(key, value));
        let integers = self
            .integer_flags
            .iter()
            .filter_map(|(key, &value)| NimbusSetting::from_integer(key, value));
        let strings = self
            .string_flags
            .iter()
            .filter_map(|(key, value)| NimbusSetting::from_string(key, value));
        for setting in booleans.chain(integers).chain(strings) {
            setting.apply_to(builder);
        }
    }
}

/// A client setting read from a [`MozAdsNimbusConfig`] key, with a valid value.
#[derive(Debug)]
enum NimbusSetting {
    CacheMaxSize(ByteSize),
    CacheMode(MozAdsCacheMode),
    CacheTtl(Duration),
    Ohttp(bool),
    SupportsRedirectAds(bool),
}

impl NimbusSetting {
    fn from_boolean(key: &str, value: bool) -> Option<Self> {
        match key {
            "ohttp" => Some(Self::Ohttp(value)),
            "supportsRedirectAds" => Some(Self::SupportsRedirectAds(value)),
            _ => None,
        }
        .or_else(|| Self::ignored(key, value))
    }

    fn from_integer(key: &str, value: i64) -> Option<Self> {
        let positive = PositiveInteger::new(value);
        match key {
            "cacheMaxSizeMib" => positive.map(|mib| Self::CacheMaxSize(ByteSize::mib(mib.get()))),
            "cacheTtlSeconds" => {
                positive.map(|seconds| Self::CacheTtl(Duration::from_secs(seconds.get())))
            }
            _ => None,
        }
        .or_else(|| Self::ignored(key, value))
    }

    fn from_string(key: &str, value: &str) -> Option<Self> {
        match (key, value) {
            ("cacheMode", "cacheFirst") => Some(Self::CacheMode(MozAdsCacheMode::CacheFirst)),
            ("cacheMode", "networkFirst") => Some(Self::CacheMode(MozAdsCacheMode::NetworkFirst)),
            _ => None,
        }
        .or_else(|| Self::ignored(key, value))
    }

    fn ignored(key: &str, value: impl Display) -> Option<Self> {
        warn!("Ignoring unknown or invalid Nimbus flag: {key}={value}");
        None
    }

    fn apply_to(self, builder: &mut AdsClientBuilder) {
        match self {
            Self::CacheMaxSize(max_size) => {
                builder.cache_max_size(Some(max_size));
            }
            Self::CacheMode(mode) => {
                // Only the mode changes: a TTL set by the app is kept.
                let (CachePolicy::CacheFirst { ttl } | CachePolicy::NetworkFirst { ttl }) =
                    builder.request_options.cache_policy;
                let cache_policy = MozAdsCachePolicy {
                    mode,
                    ttl_seconds: ttl.map(|ttl| ttl.as_secs()),
                };
                builder.request_options(AdsRequestOptionOverride {
                    cache_policy: Some(cache_policy.into()),
                    ..Default::default()
                });
            }
            Self::CacheTtl(ttl) => {
                builder.cache_default_ttl(Some(ttl));
            }
            Self::Ohttp(ohttp) => {
                builder.request_options(AdsRequestOptionOverride {
                    ohttp: Some(ohttp),
                    ..Default::default()
                });
            }
            Self::SupportsRedirectAds(supports_redirect_ads) => {
                builder.request_options(AdsRequestOptionOverride {
                    supports_redirect_ads: Some(supports_redirect_ads),
                    ..Default::default()
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::client::AdsRequestOptions;
    use crate::telemetry;

    fn applied(nimbus_config: MozAdsNimbusConfig) -> AdsClientBuilder {
        let mut builder = AdsClientBuilder::default();
        nimbus_config.apply_to(&mut builder);
        builder
    }

    fn assert_defaults(builder: &AdsClientBuilder) {
        assert_eq!(
            builder.http_cache_settings(),
            AdsClientBuilder::default().http_cache_settings()
        );
        assert_eq!(builder.request_options, AdsRequestOptions::default());
    }

    #[test]
    fn test_empty_config_keeps_the_defaults() {
        assert_defaults(&applied(MozAdsNimbusConfig::default()));
    }

    #[test]
    fn test_known_flags_are_applied() {
        let builder = applied(MozAdsNimbusConfig {
            boolean_flags: HashMap::from([
                ("ohttp".to_string(), true),
                ("supportsRedirectAds".to_string(), true),
            ]),
            integer_flags: HashMap::from([
                ("cacheMaxSizeMib".to_string(), 20),
                ("cacheTtlSeconds".to_string(), 900),
            ]),
            string_flags: HashMap::from([("cacheMode".to_string(), "networkFirst".to_string())]),
        });

        let (_, default_ttl, max_size) = builder.http_cache_settings();
        assert_eq!(default_ttl, Duration::from_secs(900));
        assert_eq!(max_size, ByteSize::mib(20));
        assert!(builder.request_options.ohttp);
        assert!(builder.request_options.supports_redirect_ads);
        assert_eq!(
            builder.request_options.cache_policy,
            CachePolicy::NetworkFirst { ttl: None }
        );
    }

    #[test]
    fn test_unknown_flags_are_ignored() {
        // Unknown keys, and known keys in the map of another type.
        assert_defaults(&applied(MozAdsNimbusConfig {
            boolean_flags: HashMap::from([("notAFlag".to_string(), true)]),
            integer_flags: HashMap::from([("ohttp".to_string(), 1)]),
            string_flags: HashMap::from([("cacheTtlSeconds".to_string(), "900".to_string())]),
        }));
    }

    #[test]
    fn test_invalid_values_fall_back_to_the_defaults() {
        for value in [-1, 0] {
            assert_defaults(&applied(MozAdsNimbusConfig {
                integer_flags: HashMap::from([
                    ("cacheMaxSizeMib".to_string(), value),
                    ("cacheTtlSeconds".to_string(), value),
                ]),
                string_flags: HashMap::from([("cacheMode".to_string(), "sometimes".to_string())]),
                ..Default::default()
            }));
        }

        // Out of range: the builder falls back and records it, so don't race
        // the telemetry tests.
        let _lock = telemetry::test_lock();
        assert_defaults(&applied(MozAdsNimbusConfig {
            integer_flags: HashMap::from([
                ("cacheMaxSizeMib".to_string(), 101),
                ("cacheTtlSeconds".to_string(), 8 * 24 * 60 * 60),
            ]),
            ..Default::default()
        }));
    }

    #[test]
    fn test_cache_mode_keeps_the_app_ttl() {
        let mut builder = AdsClientBuilder::default();
        builder.request_options(AdsRequestOptionOverride {
            cache_policy: Some(CachePolicy::CacheFirst {
                ttl: Some(Duration::from_secs(60)),
            }),
            ..Default::default()
        });
        MozAdsNimbusConfig {
            string_flags: HashMap::from([("cacheMode".to_string(), "networkFirst".to_string())]),
            ..Default::default()
        }
        .apply_to(&mut builder);

        assert_eq!(
            builder.request_options.cache_policy,
            CachePolicy::NetworkFirst {
                ttl: Some(Duration::from_secs(60))
            }
        );
    }
}
