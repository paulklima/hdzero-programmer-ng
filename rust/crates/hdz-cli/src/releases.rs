//! Official firmware from GitHub releases (what upstream's `download.py` does), with a local
//! cache under `<out>/firmware/<repo>/<tag>/<asset>`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use serde::Deserialize;

use crate::runlog::out;
use crate::safefs;

pub const VTX_REPO: &str = "hd-zero/hdzero-vtx";
pub const MONITOR_REPO: &str = "hd-zero/monitor";
/// Name of the single asset in Monitor releases.
pub const MONITOR_ASSET: &str = "HDZero_Monitor.bin";

/// Largest asset we accept (Monitor images are ~8.3 MB).
const MAX_ASSET: u64 = 64 << 20;

#[derive(Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub published_at: Option<String>,
    pub assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub browser_download_url: String,
    /// `sha256:<hex>`, published by GitHub for release assets.
    #[serde(default)]
    pub digest: Option<String>,
}

impl Asset {
    /// Compare against GitHub's published SHA-256, if there is one. `Ok(false)` = no digest.
    pub fn check_digest(&self, data: &[u8]) -> anyhow::Result<bool> {
        use sha2::{Digest, Sha256};
        let Some(want) = self
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
        else {
            return Ok(false);
        };
        let got: String = Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if !got.eq_ignore_ascii_case(want) {
            bail!(
                "{}: SHA-256 {got} does not match GitHub's {want}",
                self.name
            );
        }
        Ok(true)
    }
}

impl Release {
    pub fn date(&self) -> &str {
        self.published_at
            .as_deref()
            .map_or("", |d| d.get(..10).unwrap_or(d))
    }

    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

fn agent() -> ureq::Agent {
    // ureq is built without a default TLS provider; use ring (installing twice is harmless).
    // ring is deliberate: it builds everywhere with just a C compiler (aws-lc needs cmake).
    // rustls deprecates it only for lacking post-quantum key exchange, which doesn't matter for
    // downloading public firmware.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    ureq::Agent::config_builder()
        .user_agent(concat!("hdz/", env!("CARGO_PKG_VERSION")))
        // Bounded, so a stalled network can't hang hdz (Ctrl-C is only checked between steps).
        .timeout_connect(Some(std::time::Duration::from_secs(15)))
        .timeout_global(Some(std::time::Duration::from_secs(300)))
        .build()
        .into()
}

fn http_context(e: ureq::Error, what: &str) -> anyhow::Error {
    match e {
        ureq::Error::StatusCode(403) | ureq::Error::StatusCode(429) => anyhow::anyhow!(
            "{what}: GitHub refused the request (rate limit: 60 requests/hour without login). \
             Try again later, or download the file in a browser and pass its path."
        ),
        other => anyhow::anyhow!("{what}: {other}"),
    }
}

/// Releases per API page (GitHub's maximum) and the most pages we fetch.
const PER_PAGE: usize = 100;
const MAX_PAGES: usize = 10;

/// All releases of `repo`, newest first (as GitHub returns them).
pub fn list(repo: &str) -> anyhow::Result<Vec<Release>> {
    let agent = agent();
    let mut releases: Vec<Release> = Vec::new();
    for page in 1..=MAX_PAGES {
        let url =
            format!("https://api.github.com/repos/{repo}/releases?per_page={PER_PAGE}&page={page}");
        let mut resp = agent
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .call()
            .map_err(|e| http_context(e, &format!("listing releases of {repo}")))?;
        let batch: Vec<Release> = resp
            .body_mut()
            .with_config()
            .limit(16 << 20)
            .read_json()
            .with_context(|| format!("parsing the release list of {repo}"))?;
        let last = batch.len() < PER_PAGE;
        releases.extend(batch);
        if last {
            break;
        }
        if page == MAX_PAGES {
            out!(
                "note: only the newest {} releases of {repo} were read",
                releases.len()
            );
        }
    }
    releases.retain(|r| !r.draft);
    Ok(releases)
}

/// `latest` = newest non-prerelease; otherwise the tag, with or without a leading `v`.
pub fn pick<'a>(releases: &'a [Release], version: &str) -> anyhow::Result<&'a Release> {
    let found = if version.eq_ignore_ascii_case("latest") {
        releases.iter().find(|r| !r.prerelease)
    } else {
        let want = version.trim_start_matches('v');
        releases
            .iter()
            .find(|r| r.tag_name.trim_start_matches('v') == want)
    };
    found.with_context(|| {
        let tags: Vec<_> = releases
            .iter()
            .take(10)
            .map(|r| r.tag_name.as_str())
            .collect();
        format!(
            "release '{version}' not found (recent: {})",
            tags.join(", ")
        )
    })
}

/// Tag and asset names become path components of the cache: allow only plain names.
fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Download `asset` of `release` into the cache (reused if it is already there with the right
/// size) and return its path.
pub fn fetch_asset(
    repo: &str,
    release: &Release,
    asset_name: &str,
    out_dir: &Path,
) -> anyhow::Result<PathBuf> {
    let asset = release.asset(asset_name).with_context(|| {
        let names: Vec<_> = release.assets.iter().map(|a| a.name.as_str()).collect();
        format!(
            "{repo} {} has no asset '{asset_name}' (has: {})",
            release.tag_name,
            names.join(", ")
        )
    })?;
    for name in [release.tag_name.as_str(), asset.name.as_str()] {
        if !safe_name(name) {
            bail!("refusing unexpected release/asset name {name:?} from GitHub");
        }
    }
    if asset.size > MAX_ASSET {
        bail!(
            "asset {asset_name} is unexpectedly large ({} bytes)",
            asset.size
        );
    }
    let repo_dir = repo.rsplit('/').next().unwrap_or(repo);
    let dir = out_dir
        .join("firmware")
        .join(repo_dir)
        .join(&release.tag_name);
    let path = dir.join(&asset.name);
    // Ownership checks first: a cache planted by another user must never be trusted.
    for d in [
        out_dir.join("firmware"),
        out_dir.join("firmware").join(repo_dir),
        dir.clone(),
    ] {
        safefs::ensure_dir(&d).with_context(|| format!("creating {}", d.display()))?;
    }
    if let Ok(cached) = fs::read(&path) {
        if cached.len() as u64 == asset.size {
            if let Ok(verified) = asset.check_digest(&cached) {
                let how = if verified {
                    "SHA-256 verified"
                } else {
                    "size only: GitHub publishes no SHA-256"
                };
                out!("firmware: {} (cached, {how})", path.display());
                return Ok(path);
            }
            out!(
                "cached {} failed the SHA-256 check; downloading again",
                asset.name
            );
        }
    }
    out!(
        "downloading {repo} {} {} ({} bytes) ...",
        release.tag_name,
        asset.name,
        asset.size
    );
    let data = agent()
        .get(&asset.browser_download_url)
        .call()
        .map_err(|e| http_context(e, &format!("downloading {}", asset.name)))?
        .body_mut()
        .with_config()
        .limit(MAX_ASSET)
        .read_to_vec()
        .with_context(|| format!("downloading {}", asset.name))?;
    if data.len() as u64 != asset.size {
        bail!(
            "download of {} is {} bytes, GitHub says {}",
            asset.name,
            data.len(),
            asset.size
        );
    }
    if asset.check_digest(&data)? {
        out!("SHA-256 matches GitHub's published digest");
    } else {
        out!("note: GitHub publishes no SHA-256 for this asset; only the size was checked");
    }
    safefs::write_atomic(&path, &data).with_context(|| format!("writing {}", path.display()))?;
    out!("firmware: {}", path.display());
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(tag: &str, pre: bool) -> Release {
        Release {
            tag_name: tag.into(),
            prerelease: pre,
            draft: false,
            published_at: Some("2026-11-23T10:00:00Z".into()),
            assets: vec![],
        }
    }

    #[test]
    fn pick_versions() {
        let rs = vec![
            rel("v1.3.0-rc1", true),
            rel("v1.2.1", false),
            rel("v1.2.0", false),
        ];
        assert_eq!(pick(&rs, "latest").unwrap().tag_name, "v1.2.1");
        assert_eq!(pick(&rs, "1.2.0").unwrap().tag_name, "v1.2.0");
        assert_eq!(pick(&rs, "v1.3.0-rc1").unwrap().tag_name, "v1.3.0-rc1");
        assert!(pick(&rs, "9.9").is_err());
        assert_eq!(rs[1].date(), "2026-11-23");
        let mut odd = rel("v1", false);
        odd.published_at = Some("2026-11-2\u{e9}xx".into());
        assert_eq!(odd.date(), "2026-11-2\u{e9}xx"); // no panic on a char boundary
    }

    #[test]
    fn cache_names_are_plain() {
        for ok in [
            "v1.7.0",
            "hdzero_whoop.zip",
            "HDZero_Monitor.bin",
            "v1.3.0-rc1",
        ] {
            assert!(safe_name(ok), "{ok}");
        }
        for bad in ["", "..", ".hidden", "a/b", "..\\x", "v1 0", "x\0"] {
            assert!(!safe_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn parses_github_json() {
        let json = r#"[{"tag_name":"v1.7.0","prerelease":false,"draft":false,
            "published_at":"2026-03-02T00:00:00Z","extra":1,
            "assets":[{"name":"hdzero_whoop.zip","size":25042,
            "browser_download_url":"https://example/hdzero_whoop.zip","id":5,
            "digest":"sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"}]}]"#;
        let rs: Vec<Release> = serde_json::from_str(json).unwrap();
        let a = rs[0].asset("hdzero_whoop.zip").unwrap();
        assert_eq!(a.size, 25042);
        assert!(a.check_digest(b"hello").unwrap());
        assert!(a.check_digest(b"hellO").is_err());
    }
}
