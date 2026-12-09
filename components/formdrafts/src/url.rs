/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

//! Drafts are keyed by their page URL exactly as the caller passes it; we
//! don't normalize. URLs are only parsed to match them against a site.

use url::Url;

/// Whether `url`'s host is `site` or one of its subdomains. Unparseable URLs
/// are on no host.
pub(crate) fn is_on_host(url: &str, site: &str) -> bool {
    let Some(host) = Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
    else {
        return false;
    };
    let site = site.trim_start_matches('.').to_ascii_lowercase();
    host == site
        || host
            .strip_suffix(&site)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_on_host() {
        assert!(is_on_host("https://example.com/a?b#c", "example.com"));
        assert!(is_on_host("https://www.example.com/", "example.com"));
        assert!(is_on_host("https://WWW.Example.com:8080/", "example.COM"));
        assert!(is_on_host("https://user:pw@example.com/", "example.com"));
        assert!(!is_on_host("https://badexample.com/", "example.com"));
        assert!(!is_on_host("https://example.com/", "www.example.com"));
        assert!(!is_on_host("https://example.com.evil.org/", "example.com"));
        assert!(!is_on_host("not a url", "example.com"));
    }
}
