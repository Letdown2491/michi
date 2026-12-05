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

#[cfg(test)]
mod tests {
    use super::*;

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
}
