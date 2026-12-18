/* This Source Code Form is subject to the terms of the Mozilla Public
* License, v. 2.0. If a copy of the MPL was not distributed with this
* file, You can obtain one at http://mozilla.org/MPL/2.0/.
*/

use std::time::Duration;

use error_support::warn;

use super::MozAdsNimbusConfig;
use crate::bytesize::ByteSize;
use crate::client::builder::AdsClientBuilder;
use crate::client::AdsRequestOptionOverride;
use crate::http_cache::CachePolicy;

impl MozAdsNimbusConfig {
    /// Applies each known key to `builder` through its usual setter, so the
    /// builder validates the value like any other setting. Unknown keys and
    /// values the setter cannot take are logged and ignored.
    pub(crate) fn apply_to(&self, builder: &mut AdsClientBuilder) {
        let mut request_options = AdsRequestOptionOverride::default();

        for (key, &value) in &self.boolean_flags {
            match key.as_str() {
                "ohttp" => request_options.ohttp = Some(value),
                "supportsRedirectAds" => request_options.supports_redirect_ads = Some(value),
                _ => warn!("Ignoring unknown Nimbus boolean flag: {key}={value}"),
            }
        }

        for (key, &value) in &self.integer_flags {
            match key.as_str() {
                "cacheMaxSizeMib" => {
                    if let Some(mib) = non_negative(key, value) {
                        builder.cache_max_size(Some(ByteSize::mib(mib)));
                    }
                }
                "cacheTtlSeconds" => {
                    if let Some(seconds) = non_negative(key, value) {
                        builder.cache_default_ttl(Some(Duration::from_secs(seconds)));
                    }
                }
                _ => warn!("Ignoring unknown Nimbus integer flag: {key}={value}"),
            }
        }

        for (key, value) in &self.string_flags {
            match key.as_str() {
                "cacheMode" => {
                    // Only the mode changes: a TTL set by the app is kept.
                    let (CachePolicy::CacheFirst { ttl } | CachePolicy::NetworkFirst { ttl }) =
                        builder.request_options.cache_policy;
                    match value.as_str() {
                        "cacheFirst" => {
                            request_options.cache_policy = Some(CachePolicy::CacheFirst { ttl })
                        }
                        "networkFirst" => {
                            request_options.cache_policy = Some(CachePolicy::NetworkFirst { ttl })
                        }
                        _ => warn!("Ignoring invalid Nimbus string flag: {key}={value}"),
                    }
                }
                _ => warn!("Ignoring unknown Nimbus string flag: {key}={value}"),
            }
        }

        builder.request_options(request_options);
    }
}

fn non_negative(key: &str, value: i64) -> Option<u64> {
    u64::try_from(value)
        .inspect_err(|_| warn!("Ignoring negative Nimbus integer flag: {key}={value}"))
        .ok()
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
        assert_defaults(&applied(MozAdsNimbusConfig {
            integer_flags: HashMap::from([
                ("cacheMaxSizeMib".to_string(), -1),
                ("cacheTtlSeconds".to_string(), -1),
            ]),
            string_flags: HashMap::from([("cacheMode".to_string(), "sometimes".to_string())]),
            ..Default::default()
        }));

        // Out of range: the builder falls back and records it, so don't race
        // the telemetry tests.
        let _lock = telemetry::test_lock();
        assert_defaults(&applied(MozAdsNimbusConfig {
            integer_flags: HashMap::from([
                ("cacheMaxSizeMib".to_string(), 0),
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
