use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::UpdateError;

const API_URL: &str = "https://api.github.com/repos/LeoBorai/hozd/releases/latest";
const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RELEASE_BYTES: usize = 4 * 1024 * 1024;
const MAX_ASSET_BYTES: usize = 256 * 1024 * 1024;

/// The release asset to install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub asset_name: String,
    pub url: String,
    /// Lowercase hex SHA-256 reported by GitHub.
    pub sha256: String,
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

/// Picks `hozd-<tag>-<triple>.tar.gz` from a release JSON body.
pub fn parse_release(body: &[u8], triple: &str) -> Result<Release, UpdateError> {
    let raw: RawRelease =
        serde_json::from_slice(body).map_err(|e| UpdateError::Response(e.to_string()))?;
    let name = format!("hozd-{}-{triple}.tar.gz", raw.tag_name);
    let asset = raw
        .assets
        .into_iter()
        .find(|a| a.name == name)
        .ok_or_else(|| UpdateError::NoAsset(name.clone()))?;
    let sha256 = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| UpdateError::NoDigest(name.clone()))?;
    Ok(Release {
        tag: raw.tag_name,
        asset_name: name,
        url: asset.browser_download_url,
        sha256,
    })
}

/// Hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Returns `bytes` only when their SHA-256 equals `expected`.
pub fn verify(bytes: Vec<u8>, expected: &str) -> Result<Vec<u8>, UpdateError> {
    let actual = sha256_hex(&bytes);
    if actual.eq_ignore_ascii_case(expected) {
        Ok(bytes)
    } else {
        Err(UpdateError::Mismatch {
            expected: expected.to_owned(),
            actual,
        })
    }
}

fn client() -> Result<reqwest::Client, UpdateError> {
    reqwest::Client::builder()
        .https_only(true)
        .timeout(TIMEOUT)
        .user_agent(concat!("hozd/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| UpdateError::Network(e.to_string()))
}

async fn fetch(url: &str, limit: usize, accept: &str) -> Result<Vec<u8>, UpdateError> {
    let net = |e: reqwest::Error| UpdateError::Network(e.to_string());
    let mut res = client()?
        .get(url)
        .header("Accept", accept)
        .send()
        .await
        .map_err(net)?
        .error_for_status()
        .map_err(net)?;
    let mut buf = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(net)? {
        if buf.len() + chunk.len() > limit {
            return Err(UpdateError::TooLarge(limit));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Looks up the latest release and its asset for `triple`.
pub async fn latest(triple: &str) -> Result<Release, UpdateError> {
    let body = fetch(API_URL, MAX_RELEASE_BYTES, "application/vnd.github+json").await?;
    parse_release(&body, triple)
}

/// Downloads the asset and returns its bytes only if the digest matches.
pub async fn download(release: &Release) -> Result<Vec<u8>, UpdateError> {
    let bytes = fetch(&release.url, MAX_ASSET_BYTES, "application/octet-stream").await?;
    verify(bytes, &release.sha256)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

    fn body(digest: Option<&str>, name: &str) -> Vec<u8> {
        let digest = digest.map_or("null".to_owned(), |d| format!("\"{d}\""));
        format!(
            r#"{{"tag_name":"v0.3.0","assets":[{{"name":"{name}","browser_download_url":"https://x/y","digest":{digest}}}]}}"#
        )
        .into_bytes()
    }

    const NAME: &str = "hozd-v0.3.0-x86_64-unknown-linux-gnu.tar.gz";
    const TRIPLE: &str = "x86_64-unknown-linux-gnu";

    #[test]
    fn picks_asset() {
        let r = parse_release(&body(Some(&format!("sha256:{HASH}")), NAME), TRIPLE).unwrap();
        assert_eq!(r.tag, "v0.3.0");
        assert_eq!(r.asset_name, NAME);
        assert_eq!(r.sha256, HASH);
    }

    #[test]
    fn missing_or_bad_digest() {
        assert!(matches!(
            parse_release(&body(None, NAME), TRIPLE),
            Err(UpdateError::NoDigest(_))
        ));
        assert!(matches!(
            parse_release(&body(Some("sha256:abc"), NAME), TRIPLE),
            Err(UpdateError::NoDigest(_))
        ));
        assert!(matches!(
            parse_release(&body(Some(&format!("md5:{HASH}")), NAME), TRIPLE),
            Err(UpdateError::NoDigest(_))
        ));
    }

    #[test]
    fn missing_asset() {
        assert!(matches!(
            parse_release(
                &body(Some(&format!("sha256:{HASH}")), "other.tar.gz"),
                TRIPLE
            ),
            Err(UpdateError::NoAsset(_))
        ));
    }

    #[test]
    fn checksum_match_and_mismatch() {
        let data = b"hello".to_vec();
        let good = sha256_hex(&data);
        assert_eq!(verify(data.clone(), &good).unwrap(), data);
        assert!(matches!(
            verify(data, HASH),
            Err(UpdateError::Mismatch { .. })
        ));
    }
}
