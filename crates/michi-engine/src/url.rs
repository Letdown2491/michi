//! Taking web addresses apart. Every part of Michi that needs an address's
//! host, site or origin asks here, so they all agree.

/// The parts of an address with an authority, such as `https://a.b:8080/x`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parts<'a> {
    /// In lower case.
    pub scheme: String,
    /// In lower case, without user or port; IPv6 hosts keep their brackets.
    pub host: String,
    pub port: Option<&'a str>,
    /// The path, query and fragment: everything after the host and port.
    pub rest: &'a str,
}

impl Parts<'_> {
    /// `scheme://host[:port]`.
    pub fn origin(&self) -> String {
        match self.port {
            Some(port) => format!("{}://{}:{port}", self.scheme, self.host),
            None => format!("{}://{}", self.scheme, self.host),
        }
    }

    /// The path and query, without the fragment.
    pub fn path(&self) -> &str {
        let path = self.rest.split('#').next().unwrap_or("");
        if path.is_empty() || path.starts_with('?') { "/" } else { path }
    }
}

/// Splits an address into its parts, if it has a host.
pub fn parts(uri: &str) -> Option<Parts<'_>> {
    let (scheme, after) = uri.split_once("://")?;
    if scheme.is_empty() || !scheme.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)) {
        return None;
    }
    let end = after.find(['/', '?', '#', '\\']).unwrap_or(after.len());
    let (authority, rest) = after.split_at(end);
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    let (host, port) = if authority.starts_with('[') {
        let close = authority.find(']')?;
        let port = authority[close + 1..].strip_prefix(':');
        (&authority[..=close], port)
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let port = port.filter(|p| !p.is_empty());
    if port.is_some_and(|p| !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    Some(Parts { scheme: scheme.to_ascii_lowercase(), host, port, rest })
}

/// An address's host, in lower case, without user or port.
pub fn host(uri: &str) -> Option<String> {
    parts(uri).map(|p| p.host)
}

/// An address's origin: `scheme://host[:port]`.
pub fn origin(uri: &str) -> Option<String> {
    parts(uri).map(|p| p.origin())
}

/// Whether `host` is this machine, where development servers rarely have
/// HTTPS.
pub fn is_loopback(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

/// Whether the address is a web page: `http` or `https`.
pub fn is_web(uri: &str) -> bool {
    parts(uri).is_some_and(|p| p.scheme == "http" || p.scheme == "https")
}

/// An address's site: its host without a leading `www.`, the name Michi
/// keeps a site's settings under.
pub fn site_of(uri: &str) -> Option<String> {
    host(uri).map(|host| site(&host).to_string())
}

/// The name Michi keeps a host's settings under: without a leading `www.`.
pub fn site(host: &str) -> &str {
    host.strip_prefix("www.").unwrap_or(host)
}

/// Whether `host` is `domain` or one of its subdomains.
pub fn within(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.'))
}

/// An `http` or `https` address as people read it, for the address bar:
/// percent-encoded text in other languages decoded, and hosts in Japanese,
/// Chinese, Korean or accented Latin shown in their own letters rather than
/// as punycode (`xn--…`).
///
/// Anything that could make one address look like another stays encoded:
/// ASCII escapes such as `%2F` and `%20`, spaces, control, invisible and
/// direction characters, look-alike slashes and dots, and hosts in other
/// scripts or mixing scripts. Other addresses come back unchanged. The text
/// is still a valid address, so typing it in again loads the same page.
pub fn display(uri: &str) -> String {
    let Some(p) = parts(uri) else { return uri.to_string() };
    if p.scheme != "http" && p.scheme != "https" {
        return uri.to_string();
    }
    let Some((scheme, after)) = uri.split_once("://") else { return uri.to_string() };
    let authority = &after[..after.len() - p.rest.len()];
    let (user, host_port) = match authority.rsplit_once('@') {
        Some((user, rest)) => (Some(user), rest),
        None => (None, authority),
    };
    let (host, port) = match host_port.starts_with('[') {
        true => (host_port, ""),
        false => host_port.split_at(host_port.find(':').unwrap_or(host_port.len())),
    };
    let host: Vec<String> = host
        .split('.')
        .map(|label| {
            let lower = label.to_ascii_lowercase();
            match lower.strip_prefix("xn--").and_then(punycode_decode) {
                Some(decoded) if readable_label(&decoded) => decoded,
                _ => label.to_string(),
            }
        })
        .collect();
    let user = user.map(|u| format!("{u}@")).unwrap_or_default();
    format!("{scheme}://{user}{}{port}{}", host.join("."), decode_text(p.rest))
}

/// Whether a character can reorder or hide text around it: direction
/// marks, embeddings, overrides and isolates, zero-width characters and
/// line or paragraph separators. Text a page controls loses them before
/// Michi shows it, so it can't pass for something else.
pub fn is_deceptive(c: char) -> bool {
    matches!(
        c,
        '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{061c}'
            | '\u{feff}'
    )
}

/// Query parameters that only track where a click came from, on any site.
const TRACKING: &[&str] = &[
    "fbclid",
    "gclid",
    "gclsrc",
    "dclid",
    "gbraid",
    "wbraid",
    "msclkid",
    "twclid",
    "ttclid",
    "li_fat_id",
    "yclid",
    "ysclid",
    "mc_cid",
    "mc_eid",
    "_hsenc",
    "_hsmi",
    "__hssc",
    "__hstc",
    "__hsfp",
    "mkt_tok",
    "igshid",
    "igsh",
    "oly_anon_id",
    "oly_enc_id",
    "vero_conv",
    "vero_id",
    "rb_clickid",
    "s_cid",
    "_gl",
    "srsltid",
    "irclickid",
    "wickedid",
    "epik",
];

/// Parameters that track on particular sites, and may mean something
/// elsewhere.
const TRACKING_ON: &[(&str, &[&str])] = &[
    ("youtube.com", &["si", "pp", "feature"]),
    ("youtu.be", &["si", "feature"]),
    ("spotify.com", &["si", "context"]),
    ("x.com", &["s", "t", "ref_src", "ref_url"]),
    ("twitter.com", &["s", "t", "ref_src", "ref_url"]),
    ("tiktok.com", &["_r", "_t", "is_from_webapp", "sender_device", "is_copy_url"]),
    // `img_index` stays: it says which picture of a post to show.
    ("instagram.com", &["utm_source", "igsh"]),
    ("reddit.com", &["share_id", "rdt"]),
    ("linkedin.com", &["trk", "trackingId", "lipi", "originalSubdomain"]),
    (
        "amazon.com",
        &["tag", "linkCode", "linkId", "pd_rd_r", "pd_rd_w", "pd_rd_wg", "pf_rd_p", "pf_rd_r", "ref_", "content-id"],
    ),
];

/// The address with the parameters that only track the click taken out,
/// for copying. Everything else stays exactly as it was, in its order and
/// its encoding; addresses that aren't on the web come back unchanged.
pub fn clean_link(uri: &str) -> String {
    if !is_web(uri) {
        return uri.to_string();
    }
    let (rest, fragment) = match uri.split_once('#') {
        Some((rest, fragment)) => (rest, Some(fragment)),
        None => (uri, None),
    };
    let Some((base, query)) = rest.split_once('?') else { return uri.to_string() };
    let host = host(uri).unwrap_or_default();
    let on_site: Vec<&str> = TRACKING_ON
        .iter()
        .filter(|(domain, _)| within(&host, domain))
        .flat_map(|(_, names)| names.iter().copied())
        .collect();
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            let name = pair.split('=').next().unwrap_or("");
            let utm = name.get(..4).is_some_and(|start| start.eq_ignore_ascii_case("utm_"));
            !(pair.is_empty() || utm || TRACKING.contains(&name) || on_site.contains(&name))
        })
        .collect();
    let mut clean = base.to_string();
    if !kept.is_empty() {
        clean.push('?');
        clean.push_str(&kept.join("&"));
    }
    if let Some(fragment) = fragment {
        clean.push('#');
        clean.push_str(fragment);
    }
    clean
}

/// The file name at the end of an address, decoded: `Annual Report.pdf`
/// from `https://a.example/Annual%20Report.pdf?x=1`. `None` when the
/// address ends in a folder.
pub fn file_name(uri: &str) -> Option<String> {
    let path = uri.split(['?', '#']).next()?;
    let (_, last) = path.split_once("://").map_or(("", path), |(_, rest)| rest.split_once('/').unwrap_or((rest, "")));
    let last = last.rsplit('/').next().filter(|last| !last.is_empty())?;
    let escaped = std::ffi::CString::new(last).ok()?;
    // An escaped slash can't be in a file name, so it's no name at all.
    let name = unsafe { glib_sys::g_uri_unescape_string(escaped.as_ptr(), c"/".as_ptr()) };
    if name.is_null() {
        return None;
    }
    let decoded: String = unsafe { std::ffi::CStr::from_ptr(name) }
        .to_string_lossy()
        .chars()
        .filter(|c| !c.is_control() && !is_deceptive(*c))
        .collect();
    unsafe { glib_sys::g_free(name.cast()) };
    (!decoded.trim().is_empty()).then_some(decoded)
}

/// Decodes the percent escapes that spell readable characters outside
/// ASCII, leaving every other escape as it was.
fn decode_text(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        // A run of escapes of bytes from 0x80 up, with where each starts.
        let mut run: Vec<(u8, usize)> = Vec::new();
        let mut j = i;
        while let Some(byte) = escaped_byte(bytes, j).filter(|b| *b >= 0x80) {
            run.push((byte, j));
            j += 3;
        }
        if run.is_empty() {
            let len = text[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&text[i..i + len]);
            i += len;
            continue;
        }
        let raw: Vec<u8> = run.iter().map(|(b, _)| *b).collect();
        let mut at = 0;
        while at < raw.len() {
            let valid = match std::str::from_utf8(&raw[at..]) {
                Ok(all) => all,
                Err(error) => std::str::from_utf8(&raw[at..at + error.valid_up_to()]).unwrap_or(""),
            };
            for c in valid.chars() {
                let start = run[at].1;
                let len = c.len_utf8();
                if readable_char(c) {
                    out.push(c);
                } else {
                    out.push_str(&text[start..start + 3 * len]);
                }
                at += len;
            }
            if at < raw.len() && valid.is_empty() {
                // A byte that starts no character: keep its escape.
                let start = run[at].1;
                out.push_str(&text[start..start + 3]);
                at += 1;
            }
        }
        i = j;
    }
    out
}

fn escaped_byte(bytes: &[u8], at: usize) -> Option<u8> {
    if bytes.get(at) != Some(&b'%') {
        return None;
    }
    let hex = std::str::from_utf8(bytes.get(at + 1..at + 3)?).ok()?;
    u8::from_str_radix(hex, 16).ok()
}

/// Whether a decoded character can be shown as itself: not one that's
/// invisible, changes text direction, or looks like part of an address.
fn readable_char(c: char) -> bool {
    !c.is_control()
        && !c.is_whitespace()
        && !matches!(c,
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
            | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFF}' | '\u{E0000}'..='\u{E0FFF}'
            | '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..
            // Look-alike slashes, dots, colons and the like.
            | '\u{2024}' | '\u{2044}' | '\u{2215}' | '\u{2236}' | '\u{29F8}' | '\u{3002}' | '\u{FE52}'
            | '\u{FE55}' | '\u{FF0E}' | '\u{FF0F}' | '\u{FF1A}' | '\u{FF1F}' | '\u{FF03}' | '\u{FF20}')
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Ascii,
    Latin,
    Han,
    Kana,
    Hangul,
}

fn script(c: char) -> Option<Script> {
    Some(match c {
        'a'..='z' | '0'..='9' | '-' => Script::Ascii,
        // Latin-1 and Latin Extended-A letters, and Vietnamese, without
        // the ones that pass for ASCII letters.
        '\u{00E0}'..='\u{017E}' if !matches!(c, '\u{00F7}' | '\u{0131}' | '\u{0138}' | '\u{0140}') => Script::Latin,
        '\u{1EA1}'..='\u{1EF9}' => Script::Latin,
        '\u{3041}'..='\u{3096}' | '\u{309D}' | '\u{309E}' | '\u{30A1}'..='\u{30FA}' | '\u{30FC}'..='\u{30FE}' => {
            Script::Kana
        }
        '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{3005}' => Script::Han,
        '\u{AC00}'..='\u{D7A3}' => Script::Hangul,
        _ => return None,
    })
}

/// Whether a host label can be shown in its own letters: lower-case ASCII
/// with accented Latin, or Chinese, Japanese or Korean text with ASCII
/// digits and hyphens. Every other script, and every mix of these, stays
/// punycode.
fn readable_label(label: &str) -> bool {
    let mut seen = Vec::new();
    for c in label.chars() {
        let Some(script) = script(c) else { return false };
        if !seen.contains(&script) {
            seen.push(script);
        }
    }
    let has = |s| seen.contains(&s);
    let latin = has(Script::Latin);
    let cjk = has(Script::Han) || has(Script::Kana) || has(Script::Hangul);
    if !latin && !cjk || latin && cjk || has(Script::Kana) && has(Script::Hangul) {
        return false;
    }
    // Characters that pass for a slash or a hyphen next to ASCII letters.
    let ascii_letters = label.chars().any(|c| c.is_ascii_lowercase());
    !(cjk
        && ascii_letters
        && label.chars().any(|c| {
            matches!(
                c,
                '\u{30CE}'
                    | '\u{30FC}'
                    | '\u{4E00}'
                    | '\u{4E28}'
                    | '\u{4E36}'
                    | '\u{4E3F}'
                    | '\u{4E5B}'
                    | '\u{30FD}'
                    | '\u{30FE}'
            )
        }))
}

/// Decodes a punycode label (RFC 3492), without its `xn--`.
fn punycode_decode(input: &str) -> Option<String> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    let (basic, extended) = match input.rfind('-') {
        Some(at) => (&input[..at], &input[at + 1..]),
        None => ("", input),
    };
    if !basic.is_ascii() || extended.is_empty() {
        return None;
    }
    let mut out: Vec<char> = basic.chars().collect();
    let (mut n, mut i, mut bias) = (128u32, 0u32, 72u32);
    let mut digits = extended.bytes();
    loop {
        let old_i = i;
        let mut w = 1u32;
        let mut k = BASE;
        loop {
            let digit = match digits.next()? {
                b @ b'a'..=b'z' => b - b'a',
                b @ b'A'..=b'Z' => b - b'A',
                b @ b'0'..=b'9' => b - b'0' + 26,
                _ => return None,
            } as u32;
            i = i.checked_add(digit.checked_mul(w)?)?;
            let t = k.saturating_sub(bias).clamp(TMIN, TMAX);
            if digit < t {
                break;
            }
            w = w.checked_mul(BASE - t)?;
            k += BASE;
        }
        let len = out.len() as u32 + 1;
        bias = adapt(i - old_i, len, old_i == 0);
        n = n.checked_add(i / len)?;
        i %= len;
        out.insert(i as usize, char::from_u32(n)?);
        i += 1;
        if digits.len() == 0 {
            break;
        }
    }
    Some(out.into_iter().collect())
}

fn adapt(delta: u32, points: u32, first: bool) -> u32 {
    let mut delta = if first { delta / 700 } else { delta / 2 };
    delta += delta / points;
    let mut k = 0;
    while delta > (36 - 1) * 26 / 2 {
        delta /= 36 - 1;
        k += 36;
    }
    k + 36 * delta / (delta + 38)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_links() {
        use super::clean_link;
        assert_eq!(clean_link("https://a.example/x?utm_source=n&id=4&fbclid=Ab"), "https://a.example/x?id=4");
        assert_eq!(clean_link("https://a.example/x?utm_medium=e#part"), "https://a.example/x#part");
        assert_eq!(clean_link("https://a.example/x?UTM_Source=n&id=4"), "https://a.example/x?id=4");
        assert_eq!(
            clean_link("https://www.amazon.com/dp/B0?th=1&psc=1&tag=x-20"),
            "https://www.amazon.com/dp/B0?th=1&psc=1"
        );
        assert_eq!(clean_link("https://www.youtube.com/watch?v=abc&si=XyZ"), "https://www.youtube.com/watch?v=abc");
        assert_eq!(clean_link("https://youtu.be/abc?si=XyZ&t=42"), "https://youtu.be/abc?t=42");
        // Only on the sites where it tracks.
        assert_eq!(clean_link("https://a.example/search?si=1&t=2"), "https://a.example/search?si=1&t=2");
        assert_eq!(clean_link("https://x.com/a/status/1?s=20&t=Q"), "https://x.com/a/status/1");
        // Encoding and order stay as they were.
        assert_eq!(
            clean_link("https://a.example/?q=a%20b&gclid=1&z=%E2%9C%93"),
            "https://a.example/?q=a%20b&z=%E2%9C%93"
        );
        assert_eq!(clean_link("https://a.example/?a=1&&b=2"), "https://a.example/?a=1&b=2");
        assert_eq!(clean_link("https://a.example/plain"), "https://a.example/plain");
        assert_eq!(clean_link("file:///tmp/a.html?utm_source=x"), "file:///tmp/a.html?utm_source=x");
    }

    #[test]
    fn reads_file_names() {
        assert_eq!(file_name("https://a.example/papers/Annual%20Report.pdf?x=1").as_deref(), Some("Annual Report.pdf"));
        assert_eq!(file_name("file:///src/test.PDF").as_deref(), Some("test.PDF"));
        assert_eq!(file_name("https://a.example/"), None);
        assert_eq!(file_name("https://a.example"), None);
        assert_eq!(file_name("https://a.example/a%2Fb.pdf"), None);
        // Direction overrides and zero-width characters are dropped.
        assert_eq!(file_name("https://a.example/inv%E2%80%AEfdp.exe").as_deref(), Some("invfdp.exe"));
        assert_eq!(file_name("https://a.example/%E2%80%8B"), None);
    }

    #[test]
    fn finds_hosts() {
        assert_eq!(host("https://www.Example.com/a").as_deref(), Some("www.example.com"));
        assert_eq!(host("http://user:pw@example.com:8080/").as_deref(), Some("example.com"));
        assert_eq!(host("http://[::1]:8080/x").as_deref(), Some("[::1]"));
        assert_eq!(host("https://example.com?.evil.org").as_deref(), Some("example.com"));
        assert_eq!(host("https://evil.com#@example.com").as_deref(), Some("evil.com"));
        assert_eq!(host("https://evil.com\\@example.com").as_deref(), Some("evil.com"));
        assert_eq!(host("https://example.com./").as_deref(), Some("example.com"));
        assert_eq!(host("about:blank"), None);
        assert_eq!(host("https:///x"), None);
        assert_eq!(host("http://a:b/"), None);
    }

    #[test]
    fn finds_origins_and_paths() {
        assert_eq!(origin("HTTPS://a.example:8443/x?y").as_deref(), Some("https://a.example:8443"));
        assert_eq!(origin("https://u@a.example/").as_deref(), Some("https://a.example"));
        let parts = parts("https://a.example/x/y?q=1#top").unwrap();
        assert_eq!(parts.path(), "/x/y?q=1");
        assert_eq!(super::parts("https://a.example").unwrap().path(), "/");
    }

    #[test]
    fn names_sites() {
        assert_eq!(site("www.example.com"), "example.com");
        assert!(within("a.example.com", "example.com"));
        assert!(within("example.com", "example.com"));
        assert!(!within("badexample.com", "example.com"));
    }

    #[test]
    fn decodes_punycode() {
        assert_eq!(punycode_decode("mnchen-3ya").as_deref(), Some("münchen"));
        assert_eq!(punycode_decode("wgv71a119e").as_deref(), Some("日本語"));
        assert_eq!(punycode_decode("bcher-kva").as_deref(), Some("bücher"));
        assert_eq!(punycode_decode("80ak6aa92e").as_deref(), Some("аррӏе"));
        assert_eq!(punycode_decode("!!"), None);
        assert_eq!(punycode_decode("abc-"), None);
    }

    #[test]
    fn shows_addresses_readably() {
        assert_eq!(
            display("https://en.wikipedia.org/wiki/Kumano_Kod%C5%8D"),
            "https://en.wikipedia.org/wiki/Kumano_Kodō"
        );
        assert_eq!(
            display("https://ja.wikipedia.org/wiki/%E7%86%8A%E9%87%8E?q=%E5%8F%A4#%E9%81%93"),
            "https://ja.wikipedia.org/wiki/熊野?q=古#道"
        );
        assert_eq!(display("https://xn--wgv71a119e.jp/"), "https://日本語.jp/");
        assert_eq!(display("https://www.XN--MNCHEN-3YA.de:8080/a"), "https://www.münchen.de:8080/a");
        // ASCII escapes, spaces and broken UTF-8 stay as they were.
        assert_eq!(display("https://a.org/a%20b%2Fc%3F"), "https://a.org/a%20b%2Fc%3F");
        assert_eq!(display("https://a.org/%C3%A9%E2%80%AE%C3"), "https://a.org/é%E2%80%AE%C3");
        assert_eq!(display("https://a.org/%e3%81%82%e2%81%84x"), "https://a.org/あ%e2%81%84x");
        assert_eq!(display("https://a.org/%FF%C3%A9"), "https://a.org/%FFé");
        // Look-alike and mixed-script hosts stay punycode.
        assert_eq!(display("https://xn--80ak6aa92e.com/"), "https://xn--80ak6aa92e.com/");
        assert_eq!(display("https://u:p@a.org/%C3%A9"), "https://u:p@a.org/é");
        assert_eq!(display("http://[::1]:80/%C3%A9"), "http://[::1]:80/é");
        assert_eq!(display("file:///tmp/%C3%A9"), "file:///tmp/%C3%A9");
        assert_eq!(display("about:blank"), "about:blank");
    }

    #[test]
    fn judges_host_labels() {
        assert!(readable_label("münchen"));
        assert!(readable_label("日本語"));
        assert!(readable_label("ひらがな2"));
        assert!(readable_label("한국어"));
        assert!(!readable_label("example"));
        assert!(!readable_label("аррӏе"));
        assert!(!readable_label("mün日本"));
        assert!(!readable_label("google\u{30CE}com"));
        assert!(!readable_label("ひら한"));
    }
}
