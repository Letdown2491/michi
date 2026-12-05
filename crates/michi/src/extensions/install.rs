//! Downloading extensions from Firefox Add-ons.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

const AMO: &str = "https://addons.mozilla.org";
/// The largest add-on Michi will download.
const MAX_SIZE: u64 = 200 << 20;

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
        !slug.is_empty() && slug.chars().all(|c| c.is_alphanumeric() || "-_.@{}".contains(c)),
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
    let text = agent
        .get(format!("{AMO}/api/v5/addons/addon/{slug}/"))
        .call()
        .context("couldn't find that add-on on Firefox Add-ons")?
        .body_mut()
        .read_to_string()?;
    let info: Value = serde_json::from_str(&text).context("Firefox Add-ons sent something unexpected")?;
    let file = &info["current_version"]["file"];
    let url = file["url"].as_str().context("Firefox Add-ons has no file for this add-on")?;
    ensure!(url.starts_with(&format!("{AMO}/")), "the add-on's file isn't on addons.mozilla.org");
    ensure!(info["type"].as_str().unwrap_or("extension") == "extension", "that add-on isn't an extension");
    let mut response = agent.get(url).call().context("couldn't download the add-on")?;
    let mut bytes = Vec::new();
    response.body_mut().as_reader().take(MAX_SIZE).read_to_end(&mut bytes)?;
    ensure!((bytes.len() as u64) < MAX_SIZE, "the add-on is too large");
    if let Some(hash) = file["hash"].as_str().and_then(|h| h.strip_prefix("sha256:")) {
        let actual = sha256_hex(&bytes);
        ensure!(actual.eq_ignore_ascii_case(hash), "the download was damaged; try again");
    }

    std::fs::create_dir_all(into)?;
    let dir = into.join(format!(".download-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let unpacked = unpack(&bytes, &dir).and_then(|()| {
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).context("the add-on has no manifest")?)?;
        let version = manifest["manifest_version"].as_u64().unwrap_or(0);
        ensure!(version == 2 || version == 3, "Michi doesn't know this kind of extension");
        let id = ["browser_specific_settings", "applications"]
            .iter()
            .find_map(|key| manifest[key]["gecko"]["id"].as_str())
            .or(info["guid"].as_str())
            .context("the extension has no ID")?
            .to_string();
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
        total += std::io::copy(&mut (&mut entry).take(MAX_SIZE), &mut out)?;
        ensure!(total < MAX_SIZE * 2, "the add-on is too large unpacked");
    }
    Ok(())
}

/// SHA-256, to check the download against the hash Firefox Add-ons gives.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut message = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bits.to_be_bytes());
    for block in message.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for (a, b) in h.iter_mut().zip(v) {
            *a = a.wrapping_add(b);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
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
