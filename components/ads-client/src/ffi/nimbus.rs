/* This Source Code Form is subject to the terms of the Mozilla Public
* License, v. 2.0. If a copy of the MPL was not distributed with this
* file, You can obtain one at http://mozilla.org/MPL/2.0/.
*/

use std::fmt::Display;
use std::num::NonZeroU64;
use std::time::Duration;

use error_support::warn;

use super::MozAdsNimbusConfig;
use crate::bytesize::ByteSize;
use crate::client::builder::NimbusConfig;
use crate::http_cache::CacheMode;

impl From<MozAdsNimbusConfig> for NimbusConfig {
    fn from(nimbus_config: MozAdsNimbusConfig) -> Self {
        let mut config = Self::default();
        for (key, value) in nimbus_config.boolean_flags {
            config.set_boolean(&key, value);
        }
        for (key, value) in nimbus_config.integer_flags {
            config.set_integer(&key, value);
        }
        for (key, value) in nimbus_config.string_flags {
            config.set_string(&key, &value);
        }
        config
    }
}

impl NimbusConfig {
    fn set_boolean(&mut self, key: &str, value: bool) {
        match key {
            "ohttp" => self.ohttp = Some(value),
            "supportsRedirectAds" => self.supports_redirect_ads = Some(value),
            _ => ignore(key, value),
        }
    }

    fn set_integer(&mut self, key: &str, value: i64) {
        let positive = u64::try_from(value).ok().and_then(NonZeroU64::new);
        match (key, positive) {
            ("cacheMaxSizeMib", Some(mib)) => self.cache_max_size = Some(ByteSize::mib(mib.get())),
            ("cacheTtlSeconds", Some(seconds)) => {
                self.cache_ttl = Some(Duration::from_secs(seconds.get()))
            }
            _ => ignore(key, value),
        }
    }

    fn set_string(&mut self, key: &str, value: &str) {
        match (key, value) {
            ("cacheMode", "cacheFirst") => self.cache_mode = Some(CacheMode::CacheFirst),
            ("cacheMode", "networkFirst") => self.cache_mode = Some(CacheMode::NetworkFirst),
            _ => ignore(key, value),
        }
    }
}

fn ignore(key: &str, value: impl Display) {
    warn!("Ignoring unknown or invalid Nimbus flag: {key}={value}");
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn test_empty_config_is_default() {
        assert_eq!(
            NimbusConfig::from(MozAdsNimbusConfig::default()),
            NimbusConfig::default()
        );
    }

    #[test]
    fn test_known_flags_are_decoded() {
        let config = NimbusConfig::from(MozAdsNimbusConfig {
            boolean_flags: HashMap::from([
                ("ohttp".to_string(), true),
                ("supportsRedirectAds".to_string(), false),
            ]),
            integer_flags: HashMap::from([
                ("cacheMaxSizeMib".to_string(), 20),
                ("cacheTtlSeconds".to_string(), 900),
            ]),
            string_flags: HashMap::from([("cacheMode".to_string(), "networkFirst".to_string())]),
        });
        assert_eq!(
            config,
            NimbusConfig {
                cache_max_size: Some(ByteSize::mib(20)),
                cache_mode: Some(CacheMode::NetworkFirst),
                cache_ttl: Some(Duration::from_secs(900)),
                ohttp: Some(true),
                supports_redirect_ads: Some(false),
            }
        );
    }

    #[test]
    fn test_unknown_mistyped_and_invalid_flags_are_ignored() {
        let config = NimbusConfig::from(MozAdsNimbusConfig {
            boolean_flags: HashMap::from([("notAFlag".to_string(), true)]),
            integer_flags: HashMap::from([("ohttp".to_string(), 1)]),
            string_flags: HashMap::from([
                ("cacheMode".to_string(), "sometimes".to_string()),
                ("cacheTtlSeconds".to_string(), "900".to_string()),
            ]),
        });
        assert_eq!(config, NimbusConfig::default());
    }

    #[test]
    fn test_non_positive_integers_are_ignored() {
        for value in [i64::MIN, -1, 0] {
            let config = NimbusConfig::from(MozAdsNimbusConfig {
                integer_flags: HashMap::from([
                    ("cacheMaxSizeMib".to_string(), value),
                    ("cacheTtlSeconds".to_string(), value),
                ]),
                ..Default::default()
            });
            assert_eq!(config, NimbusConfig::default());
        }
    }
}
