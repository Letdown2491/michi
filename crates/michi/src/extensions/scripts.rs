//! The scripts an extension puts into pages: the API for its own pages and
//! its content scripts, and the content scripts themselves.

use michi_engine::PageScript;
use serde_json::{Map, Value, json};

use super::{Extension, ui_language};

/// Where a background given as scripts runs.
pub const BACKGROUND_PAGE: &str = "_michi/background.html";
const SHIM: &str = include_str!("shim.js");
/// The passkey API, for extensions that keep passkeys to wrap.
const PASSKEYS: &str = include_str!("passkeys.js");
/// Images up to this size that content scripts name come inline.
const INLINE_LIMIT: u64 = 16 * 1024;

/// What WebKit lacks that extension scripts in a page's own world expect.
pub const MAIN_WORLD_SUPPORT: &str = "if (typeof requestIdleCallback !== 'function') { window.requestIdleCallback = (f) => setTimeout(() => { const s = Date.now(); f({ didTimeout: false, timeRemaining: () => Math.max(0, 50 - (Date.now() - s)) }); }, 1); window.cancelIdleCallback = (id) => clearTimeout(id); }\n";

/// The isolated world an extension's content scripts run in.
pub fn world(host: &str) -> String {
    format!("michi-{host}")
}

fn shim(extension: &Extension, kind: &str, channel: &str, token: &str, inline: Map<String, Value>) -> String {
    let config = json!({
        "inline": inline,
        "kind": kind,
        "scheme": super::SCHEME,
        "channel": channel,
        "token": token,
        "id": extension.installed.id,
        "host": extension.host(),
        "manifest": extension.manifest,
        "messages": extension.messages,
        "lang": ui_language(),
        "arch": match std::env::consts::ARCH {
            "x86_64" => "x86-64",
            "x86" => "x86-32",
            "aarch64" => "arm64",
            other => other,
        },
    });
    SHIM.replace("__MICHI_CONFIG__", &config.to_string())
}

/// Everything the extension puts into pages. `channel` is the message
/// channel its content scripts post to; its own pages post to `michi` with
/// `token`.
pub fn page_scripts(extension: &Extension, channel: &str, token: &str) -> Vec<PageScript> {
    let mut scripts = vec![PageScript {
        source: shim(extension, "page", super::PAGE_CHANNEL, token, Map::new()),
        world: None,
        all_frames: true,
        at_start: true,
        allow: vec![format!("{}://{}/*", super::SCHEME, extension.host())],
        block: Vec::new(),
    }];
    let world = world(extension.host());
    let mut content = Vec::new();
    let mut shim_allow: Vec<String> = Vec::new();

    for entry in extension.manifest["content_scripts"].as_array().into_iter().flatten() {
        let strings = |key: &str| -> Vec<String> {
            entry[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
        };
        let allow = allowed_patterns(&strings("matches"), &extension.installed);
        if allow.is_empty() {
            continue;
        }
        let mut source = String::new();
        let css: Vec<String> = strings("css").iter().filter_map(|f| read(extension, f)).collect();
        if !css.is_empty() {
            source.push_str(&format!(
                "(() => {{ const add = () => {{ const s = document.createElement('style'); s.textContent = {}; (document.head || document.documentElement).appendChild(s); }}; if (document.documentElement) add(); else document.addEventListener('readystatechange', add, {{ once: true }}); }})();\n",
                Value::String(css.join("\n"))
            ));
        }
        for file in strings("js") {
            if let Some(code) = read(extension, &file) {
                source.push_str(&code);
                source.push_str("\n;\n");
            }
        }
        let main = entry["world"].as_str() == Some("MAIN");
        if main {
            if source.contains("navigator.credentials") {
                source.insert_str(0, PASSKEYS);
            }
            source.insert_str(0, MAIN_WORLD_SUPPORT);
        } else {
            shim_allow.extend(allow.iter().cloned());
        }
        content.push(PageScript {
            source,
            world: (!main).then(|| world.clone()),
            all_frames: entry["all_frames"].as_bool().unwrap_or(false),
            at_start: entry["run_at"].as_str() == Some("document_start"),
            allow,
            block: strings("exclude_matches"),
        });
    }
    if !shim_allow.is_empty() {
        shim_allow.sort();
        shim_allow.dedup();
        scripts.push(PageScript {
            source: shim(extension, "content", channel, "", inline_images(extension)),
            world: Some(world),
            all_frames: true,
            at_start: true,
            allow: shim_allow,
            block: Vec::new(),
        });
    }
    scripts.extend(content);
    scripts
}

/// The small images the extension's content scripts name that sites may
/// load, as data URLs: sites' policies seldom let pages load from other
/// schemes. Content scripts may be any script, through `executeScript`,
/// except those its own pages and background load. They're found once for
/// each version, as every frame of every page carries them.
fn inline_images(extension: &Extension) -> Map<String, Value> {
    thread_local! {
        static FOUND: std::cell::RefCell<std::collections::HashMap<(std::path::PathBuf, String), Map<String, Value>>> =
            Default::default();
    }
    let key = (extension.dir.clone(), extension.installed.version.clone());
    if let Some(found) = FOUND.with(|found| found.borrow().get(&key).cloned()) {
        return found;
    }
    let images = find_inline_images(extension);
    FOUND.with(|found| found.borrow_mut().insert(key, images.clone()));
    images
}

/// The scripts an extension's own pages load, and its background's, which
/// never run in sites' pages.
fn page_only_scripts(extension: &Extension, pages: &[(String, std::path::PathBuf)]) -> Vec<String> {
    let mut scripts: Vec<String> = extension.manifest["background"]["scripts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(extension.manifest["background"]["service_worker"].as_str())
        .map(|s| s.trim_start_matches("./").trim_start_matches('/').to_string())
        .collect();
    for (path, file) in pages {
        let Ok(html) = std::fs::read_to_string(file) else { continue };
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let mut rest = html.as_str();
        while let Some(at) = rest.find("src=") {
            rest = &rest[at + 4..];
            let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') else { continue };
            let Some(end) = rest[1..].find(quote) else { break };
            let src = &rest[1..1 + end];
            if !src.contains(':') && src.ends_with(".js") {
                let src = match src.strip_prefix('/') {
                    Some(absolute) => absolute.to_string(),
                    None if dir.is_empty() => src.trim_start_matches("./").to_string(),
                    None => format!("{dir}/{}", src.trim_start_matches("./")),
                };
                scripts.push(src);
            }
        }
    }
    scripts
}

fn find_inline_images(extension: &Extension) -> Map<String, Value> {
    let mut candidates = Vec::new();
    let mut scripts = Vec::new();
    let mut pages = Vec::new();
    let mut dirs = vec![(extension.dir.clone(), String::new())];
    while let Some((dir, prefix)) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = format!("{prefix}{name}");
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                dirs.push((entry.path(), format!("{path}/")));
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
            let mime = match name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).as_deref() {
                Some("js") => {
                    scripts.push((path, entry.path()));
                    continue;
                }
                Some("html" | "htm") => {
                    pages.push((path, entry.path()));
                    continue;
                }
                Some("svg") => "image/svg+xml",
                Some("png") => "image/png",
                Some("gif") => "image/gif",
                Some("webp") => "image/webp",
                _ => continue,
            };
            if size <= INLINE_LIMIT && extension.web_accessible(&path, None) {
                candidates.push((path, entry.path(), mime));
            }
        }
    }
    let page_only = page_only_scripts(extension, &pages);
    scripts.retain(|(path, _)| !page_only.contains(path));
    let mut images = Map::new();
    for (_, script) in scripts {
        if candidates.is_empty() {
            break;
        }
        let Ok(text) = std::fs::read_to_string(&script) else { continue };
        candidates.retain(|(path, file, mime)| {
            if !text.contains(path.as_str()) {
                return true;
            }
            if let Ok(bytes) = std::fs::read(file) {
                images.insert(path.clone(), Value::String(format!("data:{mime};base64,{}", base64(&bytes))));
            }
            false
        });
    }
    images
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n =
            (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(DIGITS[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn read(extension: &Extension, file: &str) -> Option<String> {
    let path = extension.file(file)?;
    match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) => {
            log::warn!("{} has no {file}: {error}", extension.name);
            None
        }
    }
}

/// The patterns a content script runs on, cut down to the sites the
/// extension may use.
pub(super) fn allowed_patterns(matches: &[String], installed: &super::Installed) -> Vec<String> {
    let mut allowed = Vec::new();
    for pattern in matches {
        let pattern = if pattern == "<all_urls>" { "*://*/*" } else { pattern.as_str() };
        let Some((scheme, rest)) = pattern.split_once("://") else { continue };
        let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/*".into()));
        if !matches!(scheme, "*" | "http" | "https") {
            continue;
        }
        // A script for named sites, such as the extension maker's own, is
        // part of how the extension works; only "every site" needs asking.
        if installed.all_sites || !host.contains('*') {
            allowed.push(pattern.to_string());
            continue;
        }
        for site in &installed.sites {
            if host == "*" {
                allowed.push(format!("{scheme}://{site}{path}"));
                allowed.push(format!("{scheme}://*.{site}{path}"));
            } else if let Some(domain) = host.strip_prefix("*.") {
                if site == domain || site.ends_with(&format!(".{domain}")) {
                    allowed.push(format!("{scheme}://{site}{path}"));
                    allowed.push(format!("{scheme}://*.{site}{path}"));
                } else if domain.ends_with(&format!(".{site}")) {
                    allowed.push(pattern.to_string());
                }
            } else if host == site || host.ends_with(&format!(".{site}")) {
                allowed.push(pattern.to_string());
            }
        }
    }
    allowed.sort();
    allowed.dedup();
    allowed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::Installed;

    fn installed(all: bool, sites: &[&str]) -> Installed {
        Installed {
            host: "h".into(),
            id: "x".into(),
            name: "X".into(),
            version: "1".into(),
            source: String::new(),
            all_sites: all,
            sites: sites.iter().map(|s| s.to_string()).collect(),
            welcomed: false,
            granted: Vec::new(),
        }
    }

    #[test]
    fn encodes_base64() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn narrows_patterns_to_allowed_sites() {
        let all = vec!["https://*/*".to_string()];
        assert_eq!(allowed_patterns(&all, &installed(true, &[])), all);
        assert!(allowed_patterns(&all, &installed(false, &[])).is_empty());
        assert_eq!(
            allowed_patterns(&all, &installed(false, &["example.com"])),
            vec!["https://*.example.com/*", "https://example.com/*"]
        );
        let proton = vec!["https://account.proton.me/*".to_string()];
        assert_eq!(allowed_patterns(&proton, &installed(false, &[])), proton);
    }
}
