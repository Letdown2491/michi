//! Converts declarativeNetRequest rule lists (the format uBlock Origin Lite
//! publishes) into WebKit content blocker rules.
//!
//! The two formats differ in a few ways that matter here:
//!
//! - WebKit's `url-filter` is a restricted regular expression: no `|`, no
//!   `{n,m}`, `^` only at the start, ASCII only. DNR's `urlFilter` is the
//!   simpler Adblock syntax, which translates cleanly. DNR `regexFilter` rules
//!   mostly use what WebKit lacks, so they're skipped.
//! - WebKit can't match a request's domain on its own, so `requestDomains`
//!   becomes one rule per domain with an anchored `url-filter`.
//! - DNR picks the highest priority matching rule. WebKit applies rules in
//!   order, and `ignore-previous-rules` cancels what came before. Sorting by
//!   priority, blocks before allows at equal priority, gives the same result.
//! - WebKit can't redirect to uBlock's script stand-ins. Redirects to empty
//!   stubs become blocks, and the rest are skipped so pages that need the
//!   stand-in keep working.

use serde::Deserialize;
use serde_json::{Value, json};

/// WebKit refuses lists longer than this.
pub const MAX_RULES: usize = 150_000;

/// Bump when the conversion changes, so stored lists get rebuilt.
pub const CONVERTER_VERSION: u32 = 1;

#[derive(Debug, Default, PartialEq)]
pub struct Converted {
    /// The WebKit rule list, as JSON.
    pub json: String,
    pub rules: usize,
    /// DNR rules that had no faithful WebKit equivalent.
    pub skipped: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DnrRule {
    #[serde(default = "one")]
    priority: i64,
    action: DnrAction,
    condition: DnrCondition,
}

fn one() -> i64 {
    1
}

#[derive(Deserialize)]
struct DnrAction {
    #[serde(rename = "type")]
    kind: String,
    redirect: Option<DnrRedirect>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DnrRedirect {
    extension_path: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DnrCondition {
    url_filter: Option<String>,
    regex_filter: Option<String>,
    is_url_filter_case_sensitive: Option<bool>,
    request_domains: Option<Vec<String>>,
    excluded_request_domains: Option<Vec<String>>,
    initiator_domains: Option<Vec<String>>,
    excluded_initiator_domains: Option<Vec<String>>,
    resource_types: Option<Vec<String>>,
    excluded_resource_types: Option<Vec<String>>,
    domain_type: Option<String>,
    request_methods: Option<Vec<String>>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Block,
    Allow,
}

/// Empty stand-ins: blocking the request has the same effect.
const EMPTY_STUBS: &[&str] = &[
    "1x1.gif",
    "2x2.png",
    "3x2.png",
    "32x32.png",
    "empty",
    "noop.css",
    "noop.html",
    "noop.js",
    "noop.json",
    "noop.txt",
    "noop-0.1s.mp3",
    "noop-1s.mp4",
    "noop-vast2.xml",
    "noop-vast3.xml",
    "noop-vast4.xml",
    "noop-vmap1.xml",
];

/// WebKit resource types a DNR rule covers when it names none: everything but
/// top-level pages, which DNR also leaves out.
const DEFAULT_TYPES: &[&str] = &[
    "child-document",
    "image",
    "style-sheet",
    "script",
    "font",
    "raw",
    "fetch",
    "websocket",
    "other",
    "svg-document",
    "media",
    "ping",
    "csp-report",
];

fn webkit_types(dnr: &str) -> &'static [&'static str] {
    match dnr {
        "main_frame" => &["top-document"],
        "sub_frame" => &["child-document"],
        "stylesheet" => &["style-sheet"],
        "script" => &["script"],
        "image" => &["image", "svg-document"],
        "font" => &["font"],
        "xmlhttprequest" => &["raw", "fetch"],
        "ping" => &["ping"],
        "csp_report" => &["csp-report"],
        "media" => &["media"],
        "websocket" => &["websocket"],
        "object" | "other" => &["other"],
        _ => &[],
    }
}

/// Converts DNR rule lists (JSON arrays) into one WebKit rule list.
pub fn convert(lists: &[&str]) -> anyhow::Result<Converted> {
    let mut out: Vec<(i64, Kind, Value)> = Vec::new();
    let mut skipped = 0;
    for list in lists {
        let rules: Vec<Value> = serde_json::from_str(list)?;
        for rule in rules {
            // Rules with conditions this converter doesn't know are skipped.
            let Ok(rule) = serde_json::from_value::<DnrRule>(rule) else {
                skipped += 1;
                continue;
            };
            match convert_rule(&rule) {
                Some(converted) => out.extend(converted),
                None => skipped += 1,
            }
        }
    }
    // Stable, so rules keep their list order within a priority.
    out.sort_by_key(|(priority, kind, _)| (*priority, *kind));
    anyhow::ensure!(out.len() <= MAX_RULES, "{} rules is more than WebKit's limit of {MAX_RULES}", out.len());
    let rules = out.len();
    let json = serde_json::to_string(&out.into_iter().map(|(.., rule)| rule).collect::<Vec<_>>())?;
    Ok(Converted { json, rules, skipped })
}

fn convert_rule(rule: &DnrRule) -> Option<Vec<(i64, Kind, Value)>> {
    let kind = match rule.action.kind.as_str() {
        "block" => Kind::Block,
        "allow" => Kind::Allow,
        "redirect" => {
            let path = rule.action.redirect.as_ref()?.extension_path.as_deref()?;
            let stub = path.rsplit('/').next()?;
            EMPTY_STUBS.contains(&stub).then_some(Kind::Block)?
        }
        _ => return None,
    };
    let c = &rule.condition;
    if c.regex_filter.is_some() || c.is_url_filter_case_sensitive == Some(true) {
        return None;
    }

    let mut trigger = serde_json::Map::new();

    let types: Vec<&str> = match (&c.resource_types, &c.excluded_resource_types) {
        (Some(_), Some(_)) => return None,
        (Some(types), None) => {
            let mapped: Vec<&str> = types.iter().flat_map(|t| webkit_types(t)).copied().collect();
            if mapped.is_empty() {
                return None;
            }
            mapped
        }
        (None, Some(excluded)) => {
            let excluded: Vec<&str> = excluded.iter().flat_map(|t| webkit_types(t)).copied().collect();
            DEFAULT_TYPES.iter().copied().filter(|t| !excluded.contains(t)).collect()
        }
        (None, None) => DEFAULT_TYPES.to_vec(),
    };
    trigger.insert("resource-type".into(), json!(dedup(types)));

    match c.domain_type.as_deref() {
        None => {}
        Some("firstParty") => {
            trigger.insert("load-type".into(), json!(["first-party"]));
        }
        Some("thirdParty") => {
            trigger.insert("load-type".into(), json!(["third-party"]));
        }
        Some(_) => return None,
    }

    match &c.request_methods {
        None => {}
        Some(methods) if methods.len() == 1 => {
            trigger.insert("request-method".into(), json!(methods[0]));
        }
        Some(_) => return None,
    }

    match (&c.initiator_domains, &c.excluded_initiator_domains) {
        (Some(_), Some(_)) => return None,
        (Some(domains), None) => {
            trigger.insert("if-domain".into(), json!(domain_list(domains)?));
        }
        (None, Some(domains)) => {
            trigger.insert("unless-domain".into(), json!(domain_list(domains)?));
        }
        (None, None) => {}
    }

    let filters: Vec<String> = match (&c.request_domains, &c.url_filter) {
        (Some(_), Some(_)) => return None,
        (Some(domains), None) => domains.iter().map(|d| domain_filter(d)).collect::<Option<_>>()?,
        (None, Some(filter)) => vec![url_filter(filter)?],
        (None, None) => vec![".*".into()],
    };

    let action = match kind {
        Kind::Block => json!({ "type": "block" }),
        Kind::Allow => json!({ "type": "ignore-previous-rules" }),
    };
    let mut out: Vec<(i64, Kind, Value)> = filters
        .into_iter()
        .map(|filter| {
            let mut trigger = trigger.clone();
            trigger.insert("url-filter".into(), json!(filter));
            (rule.priority, kind, json!({ "trigger": trigger, "action": action }))
        })
        .collect();

    // "Block this, except from these domains": the exceptions follow as
    // allows at the same priority.
    if let Some(excluded) = &c.excluded_request_domains {
        if kind != Kind::Block {
            return None;
        }
        for domain in excluded {
            let mut trigger = trigger.clone();
            trigger.insert("url-filter".into(), json!(domain_filter(domain)?));
            out.push((
                rule.priority,
                Kind::Allow,
                json!({ "trigger": trigger, "action": { "type": "ignore-previous-rules" } }),
            ));
        }
    }
    Some(out)
}

fn dedup(mut types: Vec<&str>) -> Vec<&str> {
    let mut seen = Vec::new();
    types.retain(|t| {
        let new = !seen.contains(t);
        seen.push(*t);
        new
    });
    types
}

/// `example.com` becomes `*example.com`: the domain and its subdomains.
fn domain_list(domains: &[String]) -> Option<Vec<String>> {
    domains.iter().map(|d| valid_domain(d).then(|| format!("*{d}"))).collect()
}

fn valid_domain(domain: &str) -> bool {
    !domain.is_empty() && domain.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.:[]_".contains(&b))
}

/// Start of a URL whose host is `domain` or one of its subdomains.
const DOMAIN_ANCHOR: &str = r"^[a-z][a-z0-9+.-]*://([^/?#]*\.)?";

/// A character that ends a token in a URL: DNR's `^`.
const SEPARATOR: &str = r"[^a-z0-9_.%-]";

/// Any URL on `domain` or a subdomain of it.
fn domain_filter(domain: &str) -> Option<String> {
    valid_domain(domain).then(|| format!("{DOMAIN_ANCHOR}{}{SEPARATOR}", escape(domain)))
}

/// Translates an Adblock-style `urlFilter` into WebKit's regular expression.
fn url_filter(filter: &str) -> Option<String> {
    if !filter.is_ascii() {
        return None;
    }
    let mut rest = filter;
    let mut out = String::new();
    if let Some(r) = rest.strip_prefix("||") {
        out.push_str(DOMAIN_ANCHOR);
        rest = r;
    } else if let Some(r) = rest.strip_prefix('|') {
        out.push('^');
        rest = r;
    } else {
        rest = rest.trim_start_matches('*');
    }
    let anchored_end = rest.ends_with('|');
    if anchored_end {
        rest = &rest[..rest.len() - 1];
    }
    if !anchored_end {
        rest = rest.trim_end_matches('*');
    }
    let chars: Vec<char> = rest.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        match ch {
            '*' => out.push_str(".*"),
            '^' if i + 1 == chars.len() && !anchored_end => {
                // A separator or the end of the URL. WebKit has no `|` and
                // only allows `$` at the end, so: a separator followed by
                // anything, or nothing at all.
                out.push_str(&format!("({SEPARATOR}.*)?$"));
            }
            '^' => out.push_str(SEPARATOR),
            '|' => return None,
            c => out.push_str(&escape(&c.to_string())),
        }
    }
    if anchored_end {
        out.push('$');
    }
    if out.is_empty() {
        out.push_str(".*");
    }
    Some(out)
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if r"\.^$|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(json: &str) -> Vec<Value> {
        serde_json::from_str(&convert(&[json]).unwrap().json).unwrap()
    }

    #[test]
    fn translates_url_filters() {
        assert_eq!(
            url_filter("||ads.example.com^").unwrap(),
            format!(r"{DOMAIN_ANCHOR}ads\.example\.com({SEPARATOR}.*)?$")
        );
        assert_eq!(url_filter("/banner/*/img^x").unwrap(), format!(r"/banner/.*/img{SEPARATOR}x"));
        assert_eq!(url_filter("|https://x.org/a.js|").unwrap(), r"^https://x\.org/a\.js$");
        assert_eq!(url_filter("*ad?*").unwrap(), r"ad\?");
        assert_eq!(url_filter("*").unwrap(), ".*");
        assert_eq!(url_filter("a|b"), None);
        assert_eq!(url_filter("caf\u{e9}"), None);
    }

    #[test]
    fn maps_conditions() {
        let out = rules(
            r#"[{"id":1,"priority":10,"action":{"type":"block"},"condition":{
                "urlFilter":"/ads.js","resourceTypes":["script","xmlhttprequest"],
                "domainType":"thirdParty","initiatorDomains":["example.com"]}}]"#,
        );
        assert_eq!(
            out,
            vec![json!({
                "trigger": {
                    "url-filter": r"/ads\.js",
                    "resource-type": ["script", "raw", "fetch"],
                    "load-type": ["third-party"],
                    "if-domain": ["*example.com"],
                },
                "action": { "type": "block" },
            })]
        );
    }

    #[test]
    fn leaves_top_level_pages_alone_by_default() {
        let out = rules(r#"[{"id":1,"action":{"type":"block"},"condition":{"urlFilter":"/ads/"}}]"#);
        let types = out[0]["trigger"]["resource-type"].as_array().unwrap();
        assert!(!types.contains(&json!("top-document")));
        assert!(types.contains(&json!("child-document")));
    }

    #[test]
    fn splits_request_domains_and_orders_by_priority() {
        let out = rules(
            r#"[
              {"id":1,"priority":30,"action":{"type":"allow"},"condition":{"urlFilter":"||good.com^"}},
              {"id":2,"priority":40,"action":{"type":"block"},"condition":{"urlFilter":"||good.com/track"}},
              {"id":3,"priority":10,"action":{"type":"block"},"condition":{"requestDomains":["a.com","b.net"]}}
            ]"#,
        );
        let summary: Vec<(String, String)> = out
            .iter()
            .map(|r| {
                (r["action"]["type"].as_str().unwrap().into(), r["trigger"]["url-filter"].as_str().unwrap().into())
            })
            .collect();
        assert_eq!(summary.len(), 4);
        assert!(summary[0].1.contains(r"a\.com") && summary[1].1.contains(r"b\.net"));
        assert_eq!(summary[2].0, "ignore-previous-rules");
        assert_eq!(summary[3].0, "block");
    }

    #[test]
    fn excluded_request_domains_become_exceptions() {
        let out = rules(
            r#"[{"id":1,"action":{"type":"block"},"condition":{
                "initiatorDomains":["site.com"],"domainType":"thirdParty",
                "resourceTypes":["script"],"excludedRequestDomains":["cdn.net"]}}]"#,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["trigger"]["url-filter"], ".*");
        assert_eq!(out[1]["action"]["type"], "ignore-previous-rules");
        assert_eq!(out[1]["trigger"]["if-domain"], json!(["*site.com"]));
    }

    #[test]
    fn handles_redirects_and_skips_the_untranslatable() {
        let converted = convert(&[r#"[
          {"id":1,"action":{"type":"redirect","redirect":{"extensionPath":"/web_accessible_resources/noop.js"}},"condition":{"urlFilter":"/a.js"}},
          {"id":2,"action":{"type":"redirect","redirect":{"extensionPath":"/web_accessible_resources/google-ima.js"}},"condition":{"urlFilter":"/ima3.js"}},
          {"id":3,"action":{"type":"block"},"condition":{"regexFilter":"^https?://x"}},
          {"id":4,"action":{"type":"block"},"condition":{"urlFilter":"/x","tabIds":[1]}},
          {"id":5,"action":{"type":"modifyHeaders"},"condition":{"urlFilter":"/y"}}
        ]"#])
        .unwrap();
        assert_eq!((converted.rules, converted.skipped), (1, 4));
    }
}
