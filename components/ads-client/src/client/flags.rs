/* This Source Code Form is subject to the terms of the Mozilla Public
* License, v. 2.0. If a copy of the MPL was not distributed with this
* file, You can obtain one at http://mozilla.org/MPL/2.0/.
*/

//! Feature flags for rolling out client changes gradually through Nimbus.
//!
//! Each app declares an `enabled-flags: List<String>` variable in its own
//! feature manifest and passes its value to
//! `MozAdsClientBuilder::enabled_flags` unchanged. The names are parsed once,
//! when the client is built, so code checks a flag with
//! `self.flags.some_feature`. Unknown names are logged and ignored, so an
//! experiment can name a flag that an older client does not know yet.
//!
//! To add a flag, add a `bool` field to [`AdsClientFlags`] and a match arm in
//! [`AdsClientFlags::new`]. Name it in `snake_case`, the same as its field.

use error_support::warn;

/// The flags enabled for one client. Every flag is off by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AdsClientFlags {
    #[cfg(test)]
    pub(crate) test_flag: bool,
}

impl AdsClientFlags {
    pub(crate) fn new(enabled_flags: &[String]) -> Self {
        #[cfg_attr(
            not(test),
            expect(unused_mut, reason = "no flag is defined outside tests yet")
        )]
        let mut flags = Self::default();
        for name in enabled_flags {
            match name.as_str() {
                #[cfg(test)]
                "test_flag" => flags.test_flag = true,
                _ => warn!("Ignoring unknown ads-client flag: {name}"),
            }
        }
        flags
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(names: &[&str]) -> AdsClientFlags {
        AdsClientFlags::new(&names.iter().map(ToString::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn test_no_flags_are_the_defaults() {
        assert_eq!(flags(&[]), AdsClientFlags::default());
        assert!(!flags(&[]).test_flag);
    }

    #[test]
    fn test_known_flag_is_enabled() {
        assert!(flags(&["test_flag"]).test_flag);
    }

    #[test]
    fn test_unknown_flags_are_ignored() {
        assert_eq!(flags(&["not_a_flag", ""]), AdsClientFlags::default());
        assert!(flags(&["not_a_flag", "test_flag"]).test_flag);
    }

    #[test]
    fn test_duplicate_flags_are_fine() {
        assert!(flags(&["test_flag", "test_flag"]).test_flag);
    }
}
