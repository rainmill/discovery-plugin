//! IndexNow: telling search engines which addresses changed.
//!
//! The protocol is one POST of the site's host, its key, where the key is
//! published, and the addresses. This module is the pure half: the key's
//! rules and the body of that request. Sending it is the `admin` feature's.

use serde::Serialize;

/// The service that passes a submission on to every engine taking part.
pub const ENDPOINT: &str = "https://api.indexnow.org/indexnow";

/// Where the key is published on the site.
pub const KEY_PATH: &str = "/indexnow-key.txt";

/// The most addresses one request may carry.
pub const BATCH: usize = 10_000;

/// Whether `key` is one the protocol accepts: 8 to 128 letters, digits or
/// hyphens.
pub fn valid_key(key: &str) -> bool {
    (8..=128).contains(&key.len()) && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The body of one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Submission {
    /// The site's host, with its port when it has one.
    pub host: String,
    /// The site's key.
    pub key: String,
    /// The address the key is published at.
    pub key_location: String,
    /// The addresses that changed, absolute.
    pub url_list: Vec<String>,
}

/// `url` made absolute on `base` when it is a path. An address that is
/// neither a path nor an `http` address is `None`.
pub fn absolute(base: Option<&str>, url: &str) -> Option<String> {
    let url = url.trim();
    if url.starts_with("https://") || url.starts_with("http://") {
        return Some(url.to_string());
    }
    let base = base?.trim_end_matches('/');
    url.starts_with('/').then(|| format!("{base}{url}"))
}

/// The scheme and host of an absolute address: `https://acme.example`.
fn origin(url: &str) -> Option<&str> {
    let after = url.find("://")? + 3;
    let end = url[after..].find('/').map_or(url.len(), |at| after + at);
    (end > after).then(|| &url[..end])
}

/// The requests that announce `urls` under `key`: the addresses of the first
/// one's site, without repeats, at most [`BATCH`] to a request. Addresses on
/// another site are left out, because a key speaks for one host.
pub fn submissions(key: &str, urls: &[String]) -> Vec<Submission> {
    let Some(site) = urls.first().and_then(|url| origin(url)) else {
        return Vec::new();
    };
    let host = site.split("://").nth(1).unwrap_or_default().to_string();
    let mut seen = std::collections::BTreeSet::new();
    let own: Vec<String> = urls
        .iter()
        .filter(|url| origin(url) == Some(site))
        .filter(|url| seen.insert(url.as_str()))
        .cloned()
        .collect();
    own.chunks(BATCH)
        .map(|part| Submission {
            host: host.clone(),
            key: key.to_string(),
            key_location: format!("{site}{KEY_PATH}"),
            url_list: part.to_vec(),
        })
        .collect()
}

/// The addresses to announce, given what was seen last time (`before`) and
/// what the sitemap holds now (`now`), each an address with the moment it
/// last changed: the new ones, the changed ones, and the ones that are gone.
pub fn changed(
    before: &std::collections::BTreeMap<String, String>,
    now: &std::collections::BTreeMap<String, String>,
) -> Vec<String> {
    let moved = now
        .iter()
        .filter(|(url, at)| before.get(*url) != Some(*at))
        .map(|(url, _)| url.clone());
    let gone = before.keys().filter(|url| !now.contains_key(*url)).cloned();
    moved.chain(gone).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_eight_to_128_letters_digits_or_hyphens() {
        assert!(valid_key("a1b2c3d4"));
        assert!(valid_key(&"f".repeat(128)));
        assert!(!valid_key("short"));
        assert!(!valid_key(&"f".repeat(129)));
        assert!(!valid_key("has space1"));
        assert!(!valid_key("under_score1"));
    }

    #[test]
    fn a_path_is_made_absolute_and_an_address_is_kept() {
        assert_eq!(
            absolute(Some("https://acme.example/"), "/news/first").as_deref(),
            Some("https://acme.example/news/first")
        );
        assert_eq!(
            absolute(None, "https://acme.example/news").as_deref(),
            Some("https://acme.example/news")
        );
        // A path with no site to put it on, and anything else, is dropped.
        assert_eq!(absolute(None, "/news"), None);
        assert_eq!(absolute(Some("https://acme.example"), "news"), None);
    }

    #[test]
    fn a_submission_names_the_host_the_key_and_where_the_key_is() {
        let urls = vec![
            "https://acme.example/news/first".to_string(),
            "https://acme.example/news/first".to_string(),
            "https://other.example/page".to_string(),
            "https://acme.example/".to_string(),
        ];
        let out = submissions("a1b2c3d4", &urls);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].host, "acme.example");
        assert_eq!(out[0].key_location, "https://acme.example/indexnow-key.txt");
        // Once each, and only this site's.
        assert_eq!(
            out[0].url_list,
            vec!["https://acme.example/news/first", "https://acme.example/"]
        );
        let body = serde_json::to_string(&out[0]).unwrap();
        assert!(body.contains("\"keyLocation\""), "{body}");
        assert!(body.contains("\"urlList\""), "{body}");
    }

    #[test]
    fn a_long_list_is_sent_in_parts() {
        let urls: Vec<String> = (0..BATCH + 1)
            .map(|n| format!("https://acme.example/p/{n}"))
            .collect();
        let out = submissions("a1b2c3d4", &urls);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].url_list.len(), 1);
        assert!(submissions("a1b2c3d4", &[]).is_empty());
    }

    #[test]
    fn new_changed_and_removed_addresses_are_announced() {
        let seen = |pairs: &[(&str, &str)]| -> std::collections::BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(url, at)| (url.to_string(), at.to_string()))
                .collect()
        };
        let before = seen(&[("/kept", "1"), ("/edited", "1"), ("/removed", "1")]);
        let now = seen(&[("/kept", "1"), ("/edited", "2"), ("/added", "")]);
        assert_eq!(
            changed(&before, &now),
            vec!["/added", "/edited", "/removed"]
        );
        assert!(changed(&now, &now).is_empty());
        // The first look announces everything.
        assert_eq!(changed(&seen(&[]), &now).len(), 3);
    }
}
