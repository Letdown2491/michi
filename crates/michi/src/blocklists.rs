//! Ad and tracker blocking with uBlock Origin Lite's rule lists.
//!
//! uBOL publishes its lists, already converted from EasyList, EasyPrivacy and
//! uBlock's own filters, as declarativeNetRequest JSON in every release.
//! Michi downloads the lists chosen in the settings, converts them to
//! WebKit's format and compiles them into the content filter store. Startup
//! loads the compiled lists from disk; a check for a newer release runs at
//! most once a day, in the background, and whenever the choice changes.
//!
//! The malware lists are compiled apart, into a filter no site is let off,
//! so they hold even while a page loads from a site that is let off the
//! blocker. WebKit doesn't say whether a load is the page's own or a
//! frame's until it has started, too late to change the blocker for it.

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
const MALWARE_ID: &str = "ubol-malware";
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

    let malware = lists.iter().any(|list| MALWARE.contains(list));
    // Set once an update has applied a filter, so the stored one, loading
    // more slowly, doesn't replace it.
    let updated = Rc::new([std::cell::Cell::new(false), std::cell::Cell::new(false)]);
    // Says whether each stored list loaded, so one that didn't is fetched
    // again now rather than tomorrow.
    let (loaded_tx, loaded_rx) = async_channel::unbounded();
    let mut loading = 0;
    for (index, id) in [FILTER_ID, MALWARE_ID].into_iter().enumerate() {
        if index == 1 && !malware {
            profile.set_guard_filter(None);
            continue;
        }
        let profile = profile.clone();
        let updated = updated.clone();
        let stamp = stamp.clone();
        let wanted = wanted.clone();
        let loaded_tx = loaded_tx.clone();
        loading += 1;
        store.load(id, move |result| {
            loaded_tx.try_send(result.is_ok()).ok();
            match result {
                Ok(filter) if !updated[index].get() && wanted() => {
                    if index == 0 {
                        profile.set_content_filter(&filter);
                        log::info!(
                            "blocking ads with uBlock Origin Lite {}",
                            stamp.as_deref().unwrap_or("lists").trim()
                        );
                    } else {
                        profile.set_guard_filter(Some(&filter));
                    }
                }
                Ok(_) => {}
                Err(error) => log::info!("couldn't load the stored {id} lists: {error:#}"),
            }
        });
    }
    let mut all_loaded = true;
    for _ in 0..loading {
        all_loaded &= loaded_rx.recv().await.unwrap_or(false);
    }

    let current = stamp.as_deref().map(str::trim).filter(|s| all_loaded && s.ends_with(&version_suffix(&lists)));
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
            // The release is recorded once every list compiled.
            let pending = Rc::new(std::cell::Cell::new(1 + usize::from(update.malware.is_some())));
            let stamp_text = format!("{}\n", update.stamp);
            let compiled = [(FILTER_ID, Some(update.json)), (MALWARE_ID, update.malware)];
            for (index, (id, json)) in compiled.into_iter().enumerate() {
                let Some(json) = json else { continue };
                let (profile, updated, wanted) = (profile.clone(), updated.clone(), wanted.clone());
                let (pending, stamp_path, stamp_text) = (pending.clone(), stamp_path.clone(), stamp_text.clone());
                let release = update.stamp.clone();
                store.compile(id, json, move |result| match result {
                    Ok(_) if !wanted() => {}
                    Ok(filter) => {
                        updated[index].set(true);
                        if index == 0 {
                            profile.set_content_filter(&filter);
                        } else {
                            profile.set_guard_filter(Some(&filter));
                        }
                        pending.set(pending.get() - 1);
                        if pending.get() > 0 {
                            return;
                        }
                        if let Err(error) = std::fs::write(&stamp_path, stamp_text) {
                            log::warn!("couldn't record the ad blocking release: {error}");
                        }
                        log::info!(
                            "blocking ads with uBlock Origin Lite {release} (compiled in {:.1?})",
                            started.elapsed()
                        );
                    }
                    Err(error) => {
                        log::warn!("couldn't compile the {id} lists: {error:#}");
                        crate::store::tell(format!("Michi couldn't update its ad block lists: {error:#}"));
                    }
                });
            }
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
    /// The malware lists, compiled apart, when chosen.
    malware: Option<String>,
    rules: usize,
    skipped: usize,
}

/// What the stamp records besides the release: the converter's version and
/// the lists, so changing either compiles again.
fn version_suffix(lists: &[&str]) -> String {
    // "apart" since the malware lists became a filter of their own.
    format!(" converter {} lists {} apart", rules::CONVERTER_VERSION, lists.join(","))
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
    let agent = crate::fetch::agent(Duration::from_secs(120));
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

    let (malware, blocker): (Vec<&str>, Vec<&str>) = lists.iter().partition(|list| MALWARE.contains(list));
    let convert = |lists: &[&str]| -> Result<rules::Converted> {
        let lists = lists
            .iter()
            .map(|list| {
                get(&format!("https://raw.githubusercontent.com/{REPO}/{tag}/chromium/rulesets/main/{list}.json"))
            })
            .collect::<Result<Vec<_>>>()?;
        rules::convert(&lists.iter().map(String::as_str).collect::<Vec<_>>())
    };
    let converted = convert(&blocker)?;
    let guard = if malware.is_empty() { None } else { Some(convert(&malware)?) };
    Ok(Some(Update {
        stamp,
        json: converted.json,
        rules: converted.rules + guard.as_ref().map_or(0, |g| g.rules),
        skipped: converted.skipped + guard.as_ref().map_or(0, |g| g.skipped),
        malware: guard.map(|g| g.json),
    }))
}
