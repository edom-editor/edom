//! The rule list that keeps public pages off this machine and the owner's networks (P-17,
//! F-19; `docs/design/decisions/security.md` SEC-0070).
//!
//! A page on the public web may not make the browser send requests to `localhost`, the
//! local network or a tailnet: such requests reach `helia serve`, edom's own servers,
//! dev servers, routers and self-hosted apps with the owner's cookies, and with DNS rebinding a page can read the answers. Every view of every
//! profile gets this list, whatever the blocker says about the site. It blocks
//! subresources (scripts, styles, images, fonts, fetches, sockets, beacons, frames) whose
//! URL names a local or private host ([`LOCAL_HOSTS`]), unless the top-level page is on
//! such a host itself: the owner's home stack and dev servers keep working, between their
//! own hosts as well. A top-level navigation is never blocked, so a local address the
//! owner types, bookmarks or restores loads as before.
//!
//! Only the schemes that reach a network are matched (`http`, `https`, `ws`, `wss`). An
//! extension's own resources (`webkit-extension://<uuid>/`) have a host of one label, as
//! a name on the home network has, but are served by WebKit from the extension's bundle:
//! matching every scheme blocked a password manager's frames on public pages (WV-0046).
//!
//! WebKit's URL filters are regular expressions without alternation, so each kind of
//! host is a rule of its own, for each scheme; the hosts are the same as the core's
//! `edom_core::net::is_local_host`.

/// What the URL of a request that goes over the network starts with: its scheme, and an
/// optional user part. One rule each, as filters have no alternation.
const PREFIXES: [&str; 2] = ["^https?://([^/@]*@)?", "^wss?://([^/@]*@)?"];

/// Every URL filter of a local or private host: each of [`PREFIXES`] with each of
/// [`LOCAL_HOSTS`].
fn local_filters() -> impl Iterator<Item = String> {
    PREFIXES.iter().flat_map(|prefix| {
        LOCAL_HOSTS
            .iter()
            .map(move |host| format!("{prefix}{host}"))
    })
}

/// The local and private hosts, as WebKit URL-filter patterns that follow [`PREFIXES`] and
/// end where the host ends.
pub const LOCAL_HOSTS: &[&str] = &[
    // localhost and *.localhost, and names of one label (nas, printer)
    "([^/:@]*\\.)?localhost\\.?[:/]",
    "[^./:@\\[]+\\.?[:/]",
    // mDNS, home networks, internal names, Tailscale's MagicDNS
    "[^/:@]*\\.local\\.?[:/]",
    "[^/:@]*\\.home\\.arpa\\.?[:/]",
    "[^/:@]*\\.internal\\.?[:/]",
    "[^/:@]*\\.ts\\.net\\.?[:/]",
    // IPv4: loopback, RFC 1918, link-local, Tailscale's CGNAT range, 0.0.0.0
    "127\\.[0-9]+\\.[0-9]+\\.[0-9]+[:/]",
    "10\\.[0-9]+\\.[0-9]+\\.[0-9]+[:/]",
    "172\\.1[6-9]\\.[0-9]+\\.[0-9]+[:/]",
    "172\\.2[0-9]\\.[0-9]+\\.[0-9]+[:/]",
    "172\\.3[01]\\.[0-9]+\\.[0-9]+[:/]",
    "192\\.168\\.[0-9]+\\.[0-9]+[:/]",
    "169\\.254\\.[0-9]+\\.[0-9]+[:/]",
    "100\\.6[4-9]\\.[0-9]+\\.[0-9]+[:/]",
    "100\\.[7-9][0-9]\\.[0-9]+\\.[0-9]+[:/]",
    "100\\.1[01][0-9]\\.[0-9]+\\.[0-9]+[:/]",
    "100\\.12[0-7]\\.[0-9]+\\.[0-9]+[:/]",
    "0\\.0\\.0\\.0[:/]",
    // IPv6: loopback, unspecified, unique local (fc00::/7), link-local (fe80::/10),
    // IPv4-mapped
    "\\[::1?\\][:/]",
    "\\[f[cd][0-9a-f]*:",
    "\\[fe[89ab][0-9a-f]*:",
    "\\[::ffff:",
];

/// The identifier of the list in the rule store: changes with its text, so a changed list
/// is compiled again. Not under the blocker's prefix, whose lists are pruned.
pub fn local_network_rules_id() -> String {
    // FNV-1a: stable across runs and builds, unlike std's hasher.
    let hash = local_network_rules()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("edom-guard-local-network-{hash:016x}")
}

/// Whether `host` (a name, an IPv4 address, or an IPv6 address with or without brackets)
/// is local or private, as [`LOCAL_HOSTS`] says and `edom_core::net::is_local_host` does:
/// the hosts whose certificate the owner may pin (SEC-0076).
pub fn is_local_host(host: &str) -> bool {
    use std::net::{Ipv4Addr, Ipv6Addr};
    fn v4(ip: Ipv4Addr) -> bool {
        let [a, b, ..] = ip.octets();
        ip.is_loopback()
            || ip.is_private()
            || ip.is_link_local()
            || a == 0
            || ip.is_broadcast()
            || ip.is_multicast()
            || (a == 198 && (b & 0xfe) == 18)
            || (a == 100 && (64..128).contains(&b))
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<Ipv4Addr>() {
        return v4(ip);
    }
    if let Ok(ip) = bare.parse::<Ipv6Addr>() {
        let first = ip.segments()[0];
        return ip.is_loopback()
            || ip.is_unspecified()
            || (first & 0xfe00) == 0xfc00
            || (first & 0xffc0) == 0xfe80
            || ip.to_ipv4_mapped().is_some_and(v4);
    }
    let name = host.trim_end_matches('.').to_ascii_lowercase();
    !name.contains('.')
        || [".localhost", ".local", ".home.arpa", ".internal", ".ts.net"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

/// Whether a view may load `url` while the local network rule list could not be made: only
/// a page on a local host (and `about:`), since nothing would keep a public page off the
/// local network (fail closed, spec/web/browser.md#R164).
pub fn may_load_without_guard(url: &str) -> bool {
    if url.starts_with("about:") {
        return true;
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        match bracketed.split_once(']') {
            Some((host, _)) => host,
            None => return false,
        }
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    !host.is_empty() && is_local_host(host)
}

/// The refusal of a load [`may_load_without_guard`] does not allow.
pub fn no_guard_refusal(why: &str) -> String {
    format!("Web pages are off in this run: the local network guard could not be made: {why}")
}

/// What a request for a subresource may be.
const SUBRESOURCES: &[&str] = &[
    "image",
    "style-sheet",
    "script",
    "font",
    "raw",
    "svg-document",
    "media",
    "popup",
    "ping",
    "websocket",
    "other",
];

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The rule list, as WebKit's content blocker JSON.
pub fn local_network_rules() -> String {
    let tops: Vec<String> = local_filters().map(|filter| quoted(&filter)).collect();
    let unless = format!("[{}]", tops.join(","));
    let types = format!(
        "[{}]",
        SUBRESOURCES
            .iter()
            .map(|t| quoted(t))
            .collect::<Vec<_>>()
            .join(",")
    );
    let mut rules = Vec::new();
    for filter in local_filters() {
        let filter = quoted(&filter);
        rules.push(format!(
            "{{\"trigger\":{{\"url-filter\":{filter},\"resource-type\":{types},\
             \"unless-top-url\":{unless}}},\"action\":{{\"type\":\"block\"}}}}"
        ));
        // A frame of the page is a document loaded in a child frame.
        rules.push(format!(
            "{{\"trigger\":{{\"url-filter\":{filter},\"resource-type\":[\"document\"],\
             \"load-context\":[\"child-frame\"],\"unless-top-url\":{unless}}},\
             \"action\":{{\"type\":\"block\"}}}}"
        ));
    }
    format!("[{}]", rules.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: web/browser#R164
    #[test]
    fn without_the_guard_only_local_pages_load() {
        for url in [
            "http://localhost:8080/",
            "https://192.168.1.10/admin",
            "http://[::1]:3000/",
            "http://user@nas.local/",
            "about:blank",
        ] {
            assert!(may_load_without_guard(url), "{url}");
        }
        for url in [
            "https://example.org/",
            "http://localhost.example.org/",
            "https://evil.example@example.org/",
            "data:text/html,<script>fetch('http://192.168.1.1')</script>",
            "file:///Users/me/x.html",
            "not a url",
        ] {
            assert!(!may_load_without_guard(url), "{url}");
        }
    }

    /// WebKit's URL filters are a subset of regular expressions; `regex` reads them the
    /// same way for these patterns (no alternation, no counted repetition, no lookaround).
    fn matches(pattern: &str, url: &str) -> bool {
        regex::Regex::new(&format!("(?i){pattern}"))
            .unwrap()
            .is_match(url)
    }

    fn local(url: &str) -> bool {
        local_filters().any(|filter| matches(&filter, url))
    }

    #[test]
    fn only_requests_that_go_over_the_network_are_matched() {
        for url in [
            "wss://localhost:8443/socket",
            "ws://nas/",
            "https://printer.local/",
        ] {
            assert!(local(url), "{url} should be matched");
        }
        // An extension's frames, scripts and images come from its bundle, not from a
        // host of one label on the home network (WV-0046).
        for url in [
            "webkit-extension://1e2d3c4b-0000-4000-8000-00000000e417/popup/index.html",
            "webkit-extension://1E2D3C4B-0000-4000-8000-00000000E417/webui.html?type=x",
            "safari-web-extension://1e2d3c4b-0000-4000-8000-00000000e417/icon.png",
            "blob:https://example.com/0f6c2c1e-7d1a-4e9e-9f0a-1b2c3d4e5f60",
            "about:blank",
            "data:text/html,hello",
        ] {
            assert!(!local(url), "{url} should not be matched");
        }
    }

    #[test]
    fn the_patterns_use_only_what_webkit_reads() {
        for host in LOCAL_HOSTS {
            assert!(!host.contains('|'), "{host}: no alternation");
            assert!(!host.contains('{'), "{host}: no counted repetition");
            assert!(host.is_ascii());
        }
    }

    #[test]
    fn local_private_and_tailnet_hosts_are_matched() {
        for url in [
            "http://localhost/",
            "http://localhost:8080/api",
            "ws://app.localhost:3000/socket",
            "http://user:pw@localhost/",
            "http://nas/",
            "http://nas:5000/",
            "http://printer.local/",
            "http://router.home.arpa/",
            "https://media.tail1234.ts.net/web",
            "http://127.0.0.1/",
            "http://127.1.2.3:9000/",
            "http://10.1.2.3/",
            "http://172.16.0.1/",
            "http://172.24.9.9/",
            "http://172.31.0.1/",
            "http://192.168.1.10:8096/",
            "http://169.254.169.254/latest",
            "http://100.64.0.1/",
            "http://100.101.102.103/",
            "http://100.127.0.1/",
            "http://0.0.0.0:8000/",
            "http://[::1]/",
            "http://[::]/",
            "http://[fd7a:115c:a1e0::1]:8080/",
            "http://[fe80::1]/",
            "http://[::ffff:c0a8:1]/",
        ] {
            assert!(local(url), "{url} should be matched");
        }
    }

    #[test]
    fn host_names_are_told_apart_as_the_patterns_do() {
        for host in [
            "localhost",
            "nas",
            "printer.local",
            "media.tail1.ts.net",
            "10.0.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "::1",
            "[::1]",
            "fd7a:115c:a1e0::1",
        ] {
            assert!(is_local_host(host), "{host}");
        }
        for host in [
            "example.com",
            "8.8.8.8",
            "100.128.0.1",
            "2001:db8::1",
            "172.32.0.1",
        ] {
            assert!(!is_local_host(host), "{host}");
        }
    }

    #[test]
    fn public_hosts_are_not_matched() {
        for url in [
            "https://example.com/",
            "https://example.com/localhost/",
            "https://localhost.example.com/",
            "https://www.local.example/",
            "https://ts.net.example.org/",
            "http://172.15.0.1/",
            "http://172.32.0.1/",
            "http://100.63.0.1/",
            "http://100.128.0.1/",
            "http://8.8.8.8/",
            "http://192.169.0.1/",
            "http://[2001:db8::1]/",
            "https://example.com/?next=http://127.0.0.1/",
        ] {
            assert!(!local(url), "{url} should not be matched");
        }
    }

    #[test]
    fn the_list_is_json_with_a_block_and_an_exception_for_local_pages() {
        let json: serde_json::Value = serde_json::from_str(&local_network_rules()).unwrap();
        let rules = json.as_array().unwrap();
        assert_eq!(rules.len(), LOCAL_HOSTS.len() * PREFIXES.len() * 2);
        for rule in rules {
            assert_eq!(rule["action"]["type"], "block");
            let trigger = &rule["trigger"];
            let unless = trigger["unless-top-url"].as_array().unwrap();
            assert_eq!(unless.len(), LOCAL_HOSTS.len() * PREFIXES.len());
            // Top-level documents are never blocked: a typed local address loads.
            let types: Vec<&str> = trigger["resource-type"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t.as_str().unwrap())
                .collect();
            if types.contains(&"document") {
                assert_eq!(trigger["load-context"], serde_json::json!(["child-frame"]));
            }
        }
        assert!(local_network_rules_id().starts_with("edom-guard-local-network-"));
        assert_eq!(local_network_rules_id(), local_network_rules_id());
    }
}
