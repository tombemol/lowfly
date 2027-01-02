//! Strict comparison of the page a foreground browser shows with the address that was asked for.

use std::time::Duration;

use windows::Foundation::Uri;
use windows::core::HSTRING;

/// Result of comparing two URL strings without relaxing path, query, or fragment matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlMatchDetail {
    pub matched: bool,
    pub reason: String,
}

/// Evidence returned by the browser URL verifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlVerification {
    pub verified: bool,
    pub actual_url: Option<String>,
    pub source: &'static str,
    pub detail: String,
}

struct ParsedUrl {
    scheme: String,
    host: String,
    path: String,
    query: String,
    fragment: String,
}

fn parse_url(raw: &str) -> Option<ParsedUrl> {
    let raw = raw.trim();
    // An address without a scheme is opened as https.
    let has_scheme = raw.split_once("://").is_some_and(|(scheme, _)| !scheme.contains(['/', '?', '#']));
    let raw = if has_scheme { raw.to_string() } else { format!("https://{raw}") };
    // Lower case, punycode, percent-encoding and default port the way browsers commit them.
    let url = Uri::CreateUri(&HSTRING::from(escape_lone_percent(&raw)))
        .and_then(|uri| uri.AbsoluteCanonicalUri())
        .ok()?
        .to_string();
    let (url, fragment) = url.split_once('#').unwrap_or((&url, ""));
    let (url, query) = url.split_once('?').unwrap_or((url, ""));
    let (scheme, url) = url.split_once("://")?;
    let (host, path) = url.split_once('/').unwrap_or((url, ""));
    let host = normalize_host(host);
    if host.is_empty() || host.contains('@') {
        return None;
    }
    Some(ParsedUrl {
        scheme: scheme.to_string(),
        host: host.to_string(),
        path: path.strip_suffix('/').unwrap_or(path).to_string(),
        query: normalize_query(query),
        fragment: fragment.to_string(),
    })
}

/// `www` aliases a registrable hostname, but is meaningful when removing it leaves a public suffix.
fn normalize_host(host: &str) -> &str {
    let Some(candidate) = host.strip_prefix("www.") else { return host };
    let hostname = candidate.split_once(':').map_or(candidate, |(hostname, _)| hostname);
    let mut labels = hostname.split('.');
    let first = labels.next().unwrap_or_default();
    let second = labels.next();
    let is_two_label_country_suffix = second.is_some_and(|tld| {
        labels.next().is_none()
            && tld.len() == 2
            && matches!(
                first,
                "ac" | "co" | "com" | "edu" | "firm" | "gen" | "go" | "gov" | "govt" | "id" | "ind" | "lg"
                    | "mil" | "ne" | "net" | "nom" | "or" | "org" | "sch"
            )
    });
    if second.is_none() || is_two_label_country_suffix { host } else { candidate }
}

/// Browsers keep a percent sign that encodes nothing, as in `?q=100%`. `Uri` refuses the whole address.
fn escape_lone_percent(raw: &str) -> String {
    let mut parts = raw.split('%');
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let encodes = part.as_bytes().get(..2).is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit));
        out += if encodes { "%" } else { "%25" };
        out += part;
    }
    out
}

/// The same search can be written with `%20` or `+` and with `'` or `%27`. Tracking parameters say where a visitor
/// came from, not which page this is: Google adds `sei` to its own results, Brave removes the click ids.
fn normalize_query(query: &str) -> String {
    let query = query.replace("%20", "+").replace('\'', "%27");
    let tracking = |param: &str| {
        let name = param.split('=').next().unwrap_or_default();
        name.starts_with("utm_") || matches!(name, "sei" | "gclid" | "fbclid" | "msclkid")
    };
    query.split('&').filter(|param| !tracking(param)).collect::<Vec<_>>().join("&")
}

fn paths_match(expected: &ParsedUrl, actual: &ParsedUrl) -> bool {
    // Gmail redirects its root to the default inbox path after choosing the signed-in account.
    expected.path == actual.path
        || (expected.host == "mail.google.com" && expected.path.is_empty() && actual.path == "mail/u/0")
}

/// Requires the same host, path, query and fragment. Only `www.`, an upgrade from http to https, one trailing slash,
/// equivalent encodings and tracking parameters may differ.
pub fn urls_match_strict(expected: &str, actual: &str) -> UrlMatchDetail {
    let (matched, reason) = match (parse_url(expected), parse_url(actual)) {
        (None, _) => (false, "Expected URL is invalid"),
        (_, None) => (false, "Actual URL is invalid"),
        (Some(expected), Some(actual)) => {
            let upgraded = expected.scheme == "http" && actual.scheme == "https";
            if expected.host != actual.host {
                (false, "Host or port differs")
            } else if expected.scheme != actual.scheme && !upgraded {
                (false, "Scheme differs")
            } else if !paths_match(&expected, &actual) {
                (false, "Path differs")
            } else if expected.query != actual.query {
                (false, "Query differs")
            } else if expected.fragment != actual.fragment {
                (false, "Fragment differs")
            } else {
                (true, "Scheme, host, path, query, and fragment match")
            }
        }
    };
    UrlMatchDetail { matched, reason: reason.into() }
}

/// Verifies that the foreground browser shows a page with the requested address.
///
/// The page itself reports the address the browser committed. The address bar is no evidence: it is shortened and
/// decoded for display, its name depends on the browser's language, and it holds whatever the user is typing.
pub fn verify_browser_url(expected_url: &str) -> UrlVerification {
    let expected = expected_url.to_string();
    let actual_url = crate::uia::foreground_page(
        move |actual| urls_match_strict(&expected, actual).matched,
        Duration::from_millis(500),
    );
    let verified = actual_url.is_some();
    let detail = if verified { "A visible page has the requested address" } else { "No visible page has the requested address" };
    UrlVerification { verified, actual_url, source: "uia", detail: detail.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_match(expected: &str, actual: &str) {
        let detail = urls_match_strict(expected, actual);
        assert!(detail.matched, "{}", detail.reason);
    }

    fn assert_mismatch(expected: &str, actual: &str, reason_fragment: &str) {
        let detail = urls_match_strict(expected, actual);
        assert!(!detail.matched);
        assert!(detail.reason.to_ascii_lowercase().contains(reason_fragment));
    }

    #[test]
    fn github_overview_matches_exact_destination() {
        assert_match("https://github.com/alice", "https://github.com/alice");
    }

    #[test]
    fn github_repository_query_is_rejected() {
        assert_mismatch(
            "https://github.com/alice",
            "https://github.com/alice?tab=repositories",
            "query",
        );
    }

    #[test]
    fn github_repository_path_and_extra_subpaths_are_rejected() {
        assert_mismatch(
            "https://github.com/alice",
            "https://github.com/alice/repositories",
            "path",
        );
        assert_mismatch(
            "https://github.com/alice",
            "https://github.com/alice/projects/1",
            "path",
        );
    }

    #[test]
    fn scheme_host_case_and_one_trailing_slash_are_normalized() {
        assert_match("HTTPS://GitHub.COM/Alice", "https://github.com/Alice/");
    }

    #[test]
    fn scheme_less_address_bar_is_accepted_only_for_the_same_host_and_path() {
        assert_match("https://github.com/alice", "github.com/alice/");
        assert_mismatch(
            "https://github.com/alice",
            "evil.example/alice",
            "host or port",
        );
    }

    #[test]
    fn wrong_host_port_scheme_and_query_are_rejected() {
        assert_mismatch(
            "https://github.com/alice",
            "https://github.co/alice",
            "host or port",
        );
        assert_mismatch(
            "https://github.com/alice",
            "https://github.com:444/alice",
            "host or port",
        );
        assert_mismatch(
            "https://github.com/alice",
            "http://github.com/alice",
            "scheme",
        );
        assert_mismatch(
            "https://github.com/alice?tab=overview",
            "https://github.com/alice?tab=repositories",
            "query",
        );
    }

    #[test]
    fn fragment_is_also_checked_exactly() {
        assert_mismatch(
            "https://github.com/alice",
            "https://github.com/alice#readme",
            "fragment",
        );
    }

    #[test]
    fn www_and_https_upgrade_are_the_same_site() {
        assert_match("https://youtube.com", "https://www.youtube.com/");
        assert_match("http://wikipedia.org", "https://www.wikipedia.org/");
        assert_match("www.example.com/a", "https://example.com/a");
        assert_match("https://example.com:443/a", "https://example.com/a");
    }

    #[test]
    fn a_search_matches_however_its_text_is_encoded() {
        // The model writes the first two forms, Chromium commits the third, YouTube rewrites it as the last one.
        let forms = [
            "https://www.youtube.com/results?search_query=copo d'água",
            "https://www.youtube.com/results?search_query=copo%20d'%C3%A1gua",
            "https://www.youtube.com/results?search_query=copo%20d%27%C3%A1gua",
            "https://www.youtube.com/results?search_query=copo+d%27%C3%A1gua",
        ];
        for expected in forms {
            for actual in forms {
                assert_match(expected, actual);
            }
        }
        assert_match("https://pt.wikipedia.org/wiki/São_Paulo", "https://pt.wikipedia.org/wiki/S%c3%a3o_Paulo");
        // A lone percent sign is committed as it is.
        assert_match("https://www.google.com/search?q=100% algodão", "https://www.google.com/search?q=100%%20algod%C3%A3o");
        assert_match("https://www.google.com/search?q=100%", "https://www.google.com/search?q=100%");
        assert_mismatch(
            "https://www.youtube.com/results?search_query=c%2B%2B",
            "https://www.youtube.com/results?search_query=c++",
            "query",
        );
    }

    #[test]
    fn encoded_separators_are_not_separators() {
        assert_mismatch("https://example.com/a%2Fb", "https://example.com/a/b", "path");
        assert_mismatch("https://example.com/?q=a%26b=c", "https://example.com/?q=a&b=c", "query");
    }

    #[test]
    fn tracking_parameters_do_not_change_the_page() {
        assert_match(
            "https://www.google.com/search?q=clima",
            "https://www.google.com/search?q=clima&sei=zSo4a6SvItPi2roP",
        );
        assert_match("https://example.com/a?utm_source=x&id=1", "https://example.com/a?id=1");
        assert_mismatch(
            "https://www.google.com/search?q=clima",
            "https://www.google.com/search?q=clima&tbm=isch",
            "query",
        );
    }

    #[test]
    fn international_host_matches_its_ascii_form_only() {
        assert_match("https://pão.com.br/receita", "https://xn--po-sia.com.br/receita");
        // Cyrillic "i".
        assert_mismatch("https://github.com/alice", "https://g\u{456}thub.com/alice", "host or port");
    }

    #[test]
    fn lookalike_hosts_and_credentials_are_rejected() {
        for actual in [
            "https://github.com.evil.example/alice",
            "https://evil.example/github.com/alice",
            "https://www.github.co/alice",
            "https://github.com@evil.example/alice",
            "https://evil.example@github.com/alice",
            "https:///alice",
            "chrome-error://chromewebdata/",
            "about:blank",
            "",
        ] {
            assert!(!urls_match_strict("https://github.com/alice", actual).matched, "{actual}");
        }
        assert!(!urls_match_strict("https://github.com@evil.example/", "https://evil.example/").matched);
    }

    #[test]
    fn wave_two_url_probe_tricky_cases() {
        for (expected, actual) in [
            ("http://example.com", "http://example.com/"),
            ("http://example.com", "https://example.com/"),
            ("http://www.example.com", "https://example.com/"),
            ("https://example.com/~joao", "https://example.com/%7Ejoao"),
            ("https://example.com/%7Ejoao", "https://example.com/~joao"),
            ("http://example.com:80/", "http://example.com/"),
            ("https://example.com:443/a", "https://example.com/a"),
            ("https://example.com/a/../b", "https://example.com/b"),
            ("https://example.com/a/./b", "https://example.com/a/b"),
            ("https://example.com/?q=a+b", "https://example.com/?q=a%20b"),
            ("https://example.com/?q=a b", "https://example.com/?q=a+b"),
            ("https://example.com/a b", "https://example.com/a%20b"),
            ("https://example.com/?", "https://example.com/"),
            ("https://example.com/a?", "https://example.com/a"),
            ("http://localhost:3000", "http://localhost:3000/"),
            ("https://www.example.co.uk/", "https://example.co.uk/"),
        ] {
            assert_match(expected, actual);
        }

        for (expected, actual) in [
            ("https://www.com/", "https://com/"),
            ("https://www.com.br/", "https://com.br/"),
            ("https://www.co.uk/", "https://co.uk/"),
            ("https://example.com/a/../b", "https://example.com/a/b"),
            ("https://example.com/?q=a+b", "https://example.com/?q=ab"),
            ("https://example.com/a+b", "https://example.com/a%20b"),
            ("https://example.com/?", "https://example.com/?a"),
            ("https://example.com/a?x=1&y=2", "https://example.com/a?y=2&x=1"),
            (
                "https://mail.google.com",
                "https://accounts.google.com/signin?continue=https://mail.google.com",
            ),
            (
                "https://github.com/settings",
                "https://github.com/login?return_to=https%3A%2F%2Fgithub.com%2Fsettings",
            ),
            ("https://example.com/a", "https://example.com/login?next=/a"),
            ("https://example.com", "https://example.com/#login"),
        ] {
            assert!(!urls_match_strict(expected, actual).matched, "{expected} should differ from {actual}");
        }
    }

    #[test]
    fn every_wave_two_url_probe_row_matches_only_its_expected_page() {
        for (row, line) in include_str!("../tests/fixtures/wave2-urls.tsv").lines().enumerate() {
            let mut fields = line.split('\t');
            let expected = fields.next().expect("probe row has an expected URL");
            let same = fields.next().unwrap_or_default();
            let different = fields.next().unwrap_or_default();
            if !same.is_empty() {
                let result = urls_match_strict(expected, same);
                assert!(result.matched, "row {} should match: {} ({})", row + 1, same, result.reason);
            }
            if !different.is_empty() {
                assert!(
                    !urls_match_strict(expected, different).matched,
                    "row {} should reject different page {} from {}",
                    row + 1,
                    different,
                    expected
                );
            }
        }
    }
}
