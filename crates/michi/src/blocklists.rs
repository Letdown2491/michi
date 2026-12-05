//! Ad and tracker blocking with uBlock Origin Lite's rule lists.
//!
//! uBOL publishes its lists, already converted from EasyList, EasyPrivacy and
//! uBlock's own filters, as declarativeNetRequest JSON in every release.
//! Michi downloads the lists chosen in the settings, converts them to
//! WebKit's format and compiles them into the content filter store. Startup
//! loads the compiled lists from disk; a check for a newer release runs at
//! most once a day, in the background, and whenever the choice changes.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result};
use michi_engine::{FilterStore, Profile, rules};

const REPO: &str = "uBlockOrigin/uBOL-home";
/// The lists for ads and trackers, always used when blocking is on.
pub const ADS: [&str; 3] = ["ublock-filters", "easylist", "easyprivacy"];
/// Cookie consent banners.
pub const COOKIE_NOTICES: [&str; 1] = ["annoyances-cookies"];
/// Pop-ups, newsletter prompts, notification requests and social buttons.
pub const ANNOYANCES: [&str; 5] =
    ["annoyances-overlays", "annoyances-others", "annoyances-notifications", "annoyances-widgets", "annoyances-social"];
/// Sites known for malware and scams.
pub const MALWARE: [&str; 2] = ["ublock-badware", "urlhaus-full"];
const FILTER_ID: &str = "ubol";
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Loads the stored lists into `profile`, then updates them if they're due
/// or `lists` changed. `dir` holds the compiled lists and a note of which
/// release they're from. `wanted` says whether this run's lists are still the
/// chosen ones; once it's false, nothing is applied.
pub async fn run(profile: Rc<Profile>, dir: PathBuf, lists: Vec<&'static str>, wanted: impl Fn() -> bool + 'static) {
    let wanted = Rc::new(wanted);
    let store = match FilterStore::new(&dir.join("compiled")) {
        Ok(store) => Rc::new(store),
        Err(error) => {
            log::warn!("ad blocking is off: {error:#}");
            crate::store::tell(format!("Ads aren't blocked: Michi couldn't open its block lists ({error:#})."));
            return;
        }
    };
    let stamp_path = dir.join("release");
    let stamp = std::fs::read_to_string(&stamp_path).ok();

    let updated = Rc::new(std::cell::Cell::new(false));
    {
        let profile = profile.clone();
        let updated = updated.clone();
        let stamp = stamp.clone();
        let wanted = wanted.clone();
        store.load(FILTER_ID, move |result| match result {
            // An update that finished first wins.
            Ok(filter) if !updated.get() && wanted() => {
                profile.set_content_filter(&filter);
                log::info!("blocking ads with uBlock Origin Lite {}", stamp.as_deref().unwrap_or("lists").trim());
            }
            Ok(_) => {}
            Err(_) => log::info!("no ad blocking lists stored yet"),
        });
    }

    let current = stamp.as_deref().map(str::trim).filter(|s| s.ends_with(&version_suffix(&lists)));
    if current.is_some() && !due(&stamp_path) {
        return;
    }

    let (tx, rx) = async_channel::bounded(1);
    let current = current.map(str::to_owned);
    std::thread::Builder::new()
        .name("blocklists".into())
        .spawn(move || {
            tx.send_blocking(fetch(current.as_deref(), &lists)).ok();
        })
        .expect("couldn't start a thread");

    match rx.recv().await {
        Ok(Ok(None)) => {
            // Already current: note the check so it waits another day.
            touch(&stamp_path);
        }
        // A newer run took over while this one was fetching.
        Ok(Ok(Some(_))) if !wanted() => {}
        Ok(Ok(Some(update))) => {
            log::info!(
                "compiling uBlock Origin Lite {}: {} rules ({} skipped)",
                update.stamp,
                update.rules,
                update.skipped
            );
            let started = std::time::Instant::now();
            store.compile(FILTER_ID, update.json, move |result| match result {
                Ok(_) if !wanted() => {}
                Ok(filter) => {
                    updated.set(true);
                    profile.set_content_filter(&filter);
                    if let Err(error) = std::fs::write(&stamp_path, format!("{}\n", update.stamp)) {
                        log::warn!("couldn't record the ad blocking release: {error}");
                    }
                    log::info!(
                        "blocking ads with uBlock Origin Lite {} (compiled in {:.1?})",
                        update.stamp,
                        started.elapsed()
                    );
                }
                Err(error) => {
                    log::warn!("couldn't compile the ad blocking lists: {error:#}");
                    crate::store::tell(format!("Michi couldn't update its ad block lists: {error:#}"));
                }
            });
        }
        Ok(Err(error)) => {
            log::warn!("couldn't update the ad blocking lists: {error:#}");
            // Only worth a word when there are no lists at all; otherwise
            // the old ones block ads and it tries again later.
            if stamp.is_none() {
                crate::store::tell(format!(
                    "Ads aren't blocked yet: Michi couldn't download its block lists ({error:#})."
                ));
            }
        }
        Err(_) => {}
    }
}

struct Update {
    /// The release and converter version, as recorded in the stamp file.
    stamp: String,
    json: String,
    rules: usize,
    skipped: usize,
}

/// What the stamp records besides the release: the converter's version and
/// the lists, so changing either compiles again.
fn version_suffix(lists: &[&str]) -> String {
    format!(" converter {} lists {}", rules::CONVERTER_VERSION, lists.join(","))
}

/// The release a stamp names.
pub fn release(stamp: &str) -> Option<&str> {
    stamp.split_whitespace().next()
}

fn due(stamp_path: &Path) -> bool {
    let age = std::fs::metadata(stamp_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok());
    age.is_none_or(|age| age >= CHECK_EVERY)
}

fn touch(path: &Path) {
    if let Ok(file) = std::fs::File::options().append(true).open(path) {
        file.set_modified(SystemTime::now()).ok();
    }
}

/// Finds uBOL's latest release and, unless it's `current`, downloads and
/// converts its lists. Runs on a background thread.
fn fetch(current: Option<&str>, lists: &[&str]) -> Result<Option<Update>> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(120))).user_agent("Michi").build().into();
    let get = |url: &str| -> Result<String> {
        agent
            .get(url)
            .call()
            .with_context(|| format!("couldn't fetch {url}"))?
            .body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_to_string()
            .with_context(|| format!("couldn't read {url}"))
    };

    let release: serde_json::Value =
        serde_json::from_str(&get(&format!("https://api.github.com/repos/{REPO}/releases/latest"))?)?;
    let tag = release["tag_name"].as_str().context("the release has no tag")?;
    anyhow::ensure!(
        !tag.is_empty() && tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '.'),
        "unexpected release tag {tag:?}"
    );
    let stamp = format!("{tag}{}", version_suffix(lists));
    if current == Some(stamp.as_str()) {
        return Ok(None);
    }

    let lists = lists
        .iter()
        .map(|list| get(&format!("https://raw.githubusercontent.com/{REPO}/{tag}/chromium/rulesets/main/{list}.json")))
        .collect::<Result<Vec<_>>>()?;
    let converted = rules::convert(&lists.iter().map(String::as_str).collect::<Vec<_>>())?;
    Ok(Some(Update { stamp, json: converted.json, rules: converted.rules, skipped: converted.skipped }))
}
