//! Downloading extensions from Firefox Add-ons.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

const AMO: &str = "https://addons.mozilla.org";
/// The largest add-on Michi will download.
const MAX_SIZE: u64 = 200 << 20;
/// The most files an add-on may hold.
const MAX_FILES: usize = 20_000;
/// Where downloads are unpacked, beside the installed extensions.
pub const STAGING_PREFIX: &str = ".download-";

/// An extension unpacked into a folder beside the installed ones, ready to
/// move into place.
pub struct Downloaded {
    pub dir: PathBuf,
    pub id: String,
    pub name: String,
    pub version: String,
    pub source: String,
}

/// The add-on's short name from its Firefox Add-ons address, or the name itself.
fn slug(input: &str) -> Result<String> {
    let input = input.trim();
    let slug = if input.contains("://") || input.starts_with("addons.mozilla.org") {
        let path = input.split("://").last().unwrap_or(input);
        let (host, path) = path.split_once('/').unwrap_or((path, ""));
        ensure!(host == "addons.mozilla.org", "Michi installs extensions from addons.mozilla.org");
        let parts: Vec<&str> = path.split(['?', '#']).next().unwrap_or("").split('/').collect();
        let at = parts.iter().position(|p| *p == "addon").context("that isn't an add-on's page")?;
        parts.get(at + 1).copied().unwrap_or("").to_string()
    } else {
        input.to_string()
    };
    ensure!(
        !slug.is_empty()
            && !slug.starts_with('.')
            && slug.chars().all(|c| c.is_ascii_alphanumeric() || "-_.@{}".contains(c)),
        "that isn't an add-on's page or name"
    );
    Ok(slug)
}

/// Downloads the add-on named by `input`, an addons.mozilla.org address or
/// name, and unpacks it into `into`. Blocks; run it off the main thread.
pub fn download(input: &str, into: &Path) -> Result<Downloaded> {
    let slug = slug(input)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(300)))
        .user_agent("Michi")
        .https_only(true)
        .build()
        .into();
    let mut response = agent.get(format!("{AMO}/api/v5/addons/addon/{slug}/")).call().map_err(|error| match error {
        ureq::Error::StatusCode(404) => anyhow::anyhow!("there's no add-on called {slug} on Firefox Add-ons"),
        error => anyhow::Error::new(error).context("couldn't reach Firefox Add-ons"),
    })?;
    let text = response.body_mut().read_to_string()?;
    let info: Value = serde_json::from_str(&text).context("Firefox Add-ons sent something unexpected")?;
    let file = &info["current_version"]["file"];
    let url = file["url"].as_str().context("Firefox Add-ons has no file for this add-on")?;
    ensure!(url.starts_with(&format!("{AMO}/")), "the add-on's file isn't on addons.mozilla.org");
    ensure!(info["type"].as_str().unwrap_or("extension") == "extension", "that add-on isn't an extension");
    let mut response = agent.get(url).call().context("couldn't download the add-on")?;
    let mut bytes = Vec::new();
    response.body_mut().as_reader().take(MAX_SIZE).read_to_end(&mut bytes)?;
    ensure!((bytes.len() as u64) < MAX_SIZE, "the add-on is too large");
    let hash = file["hash"]
        .as_str()
        .and_then(|h| h.strip_prefix("sha256:"))
        .context("Firefox Add-ons gave no checksum for the add-on, so Michi can't check it")?;
    ensure!(sha256_hex(&bytes).eq_ignore_ascii_case(hash), "the download was damaged; try again");

    std::fs::create_dir_all(into)?;
    let dir = into.join(format!("{STAGING_PREFIX}{}", super::random_hex()));
    std::fs::create_dir_all(&dir)?;
    let unpacked = unpack(&bytes, &dir).and_then(|()| {
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).context("the add-on has no manifest")?)?;
        let version = manifest["manifest_version"].as_u64().unwrap_or(0);
        ensure!(version == 2 || version == 3, "Michi doesn't know this kind of extension");
        let declared =
            ["browser_specific_settings", "applications"].iter().find_map(|key| manifest[key]["gecko"]["id"].as_str());
        let listed = info["guid"].as_str();
        if let (Some(declared), Some(listed)) = (declared, listed) {
            ensure!(declared == listed, "the extension's ID doesn't match its Firefox Add-ons listing");
        }
        let id = declared.or(listed).context("the extension has no ID")?.to_string();
        let name = info["name"]
            .as_object()
            .and_then(|names| names.get("en-US").or_else(|| names.values().next()))
            .and_then(Value::as_str)
            .or(info["name"].as_str())
            .or(manifest["name"].as_str())
            .unwrap_or(&slug)
            .to_string();
        let version = manifest["version"].as_str().unwrap_or("").to_string();
        Ok(Downloaded { dir: dir.clone(), id, name, version, source: format!("{AMO}/firefox/addon/{slug}/") })
    });
    if unpacked.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    unpacked
}

fn unpack(bytes: &[u8], dir: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("the add-on isn't a valid package")?;
    ensure!(archive.len() <= MAX_FILES, "the add-on has too many files");
    let mut total = 0u64;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let Some(path) = entry.enclosed_name() else { bail!("the add-on has a file outside its folder") };
        let target = dir.join(path);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&target)?;
        let room = (MAX_SIZE * 2).saturating_sub(total);
        total += std::io::copy(&mut (&mut entry).take(room), &mut out)?;
        ensure!(total < MAX_SIZE * 2, "the add-on is too large unpacked");
    }
    Ok(())
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_addresses() {
        assert_eq!(slug("https://addons.mozilla.org/en-US/firefox/addon/proton-pass/").unwrap(), "proton-pass");
        assert_eq!(slug("addons.mozilla.org/firefox/addon/ublock-origin?src=x").unwrap(), "ublock-origin");
        assert_eq!(slug("proton-pass").unwrap(), "proton-pass");
        assert!(slug("https://evil.example/firefox/addon/x/").is_err());
        assert!(slug("..").is_err());
        assert!(slug(".hidden").is_err());
    }

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in files {
            writer.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("michi-unpack-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn unpacks() {
        let dir = scratch("ok");
        unpack(&zip(&[("manifest.json", b"{}"), ("a/b.js", b"x")]), &dir).unwrap();
        assert_eq!(std::fs::read(dir.join("a/b.js")).unwrap(), b"x");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_files_outside_the_folder() {
        let dir = scratch("escape");
        assert!(unpack(&zip(&[("../evil.js", b"x")]), &dir).is_err());
        assert!(!dir.parent().unwrap().join("evil.js").exists());
        assert!(unpack(b"not a zip", &dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Downloads a real add-on: `cargo test -- --ignored downloads_from_firefox_add_ons`.
    #[test]
    #[ignore = "uses the network"]
    fn downloads_from_firefox_add_ons() {
        let into = std::env::temp_dir().join("michi-install-test");
        let downloaded = download("https://addons.mozilla.org/en-US/firefox/addon/proton-pass/", &into).unwrap();
        assert_eq!(downloaded.id, "78272b6fa58f4a1abaac99321d503a20@proton.me");
        assert!(downloaded.dir.join("manifest.json").exists());
        std::fs::remove_dir_all(&into).unwrap();
    }

    #[test]
    fn hashes() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }
}
