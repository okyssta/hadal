//! Self-update support for the Hadal binary.
//!
//! `hadal update` and the TUI `/update` command check the latest GitHub release,
//! verify the published SHA-256 checksum, and atomically replace the running
//! executable. The running process keeps the old code until restarted.

use std::cmp::Ordering;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use flate2::read::GzDecoder;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_API_URL: &str = "https://api.github.com/repos/okyssta/hadal/releases/latest";
const LATEST_PAGE: &str = "https://github.com/okyssta/hadal/releases/latest";
const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<String>,
}

impl Version {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim().trim_start_matches(['v', 'V']);
        let s = s.split('+').next().unwrap_or(s);
        let (core, prerelease) = match s.split_once('-') {
            Some((core, pre)) => (core, Some(pre.to_string()).filter(|p| !p.is_empty())),
            None => (s, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        let patch = parts.next().unwrap_or("0").parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                // A release is newer than any prerelease of the same version.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: String,
    pub html_url: String,
    pub asset: ReleaseAsset,
    pub checksum: ReleaseAsset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate { current: String, latest: String },
    Available(ReleaseInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateRun {
    UpToDate {
        version: String,
    },
    Available {
        current: String,
        latest: String,
    },
    Updated {
        from: String,
        to: String,
        path: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    pub target: &'static str,
    pub archive: &'static str,
}

pub fn current_platform() -> Result<Platform> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Ok(Platform {
            target: "x86_64-unknown-linux-gnu",
            archive: "tar.gz",
        })
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        Ok(Platform {
            target: "aarch64-unknown-linux-gnu",
            archive: "tar.gz",
        })
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        Ok(Platform {
            target: "x86_64-apple-darwin",
            archive: "tar.gz",
        })
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        Ok(Platform {
            target: "aarch64-apple-darwin",
            archive: "tar.gz",
        })
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Ok(Platform {
            target: "x86_64-pc-windows-msvc",
            archive: "zip",
        })
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64"),
    )))]
    {
        bail!(
            "self-update is not available for this platform; reinstall from the Hadal releases page"
        )
    }
}

fn build_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(format!("hadal/{CURRENT_VERSION}"))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(180))
        .build()
        .context("build HTTP client for update")
}

fn with_github_auth(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    for name in ["GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(token) = std::env::var(name) {
            let token = token.trim();
            if !token.is_empty() {
                return req.bearer_auth(token);
            }
        }
    }
    req
}

fn api_url() -> String {
    std::env::var("HADAL_UPDATE_API")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_API_URL.to_string())
}

fn status_error(status: reqwest::StatusCode, body: &str, what: &str) -> anyhow::Error {
    let detail = body.trim();
    let detail = if detail.chars().count() > 200 {
        let cut: String = detail.chars().take(200).collect();
        format!("{cut}…")
    } else {
        detail.to_string()
    };
    let mut msg = format!("{what} failed (HTTP {status})");
    if status.as_u16() == 403 || status.as_u16() == 429 {
        msg.push_str("; GitHub rate limit reached, set GITHUB_TOKEN to raise it");
    }
    if !detail.is_empty() {
        msg.push_str(": ");
        msg.push_str(&detail);
    }
    anyhow::anyhow!(msg)
}

pub async fn fetch_latest_for(
    client: &reqwest::Client,
    url: &str,
    platform: Platform,
) -> Result<ReleaseInfo> {
    let resp = with_github_auth(client.get(url))
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .context("check for Hadal updates")?;
    let status = resp.status();
    if !status.is_success() {
        // GitHub's API allows few unsigned requests per address. The releases
        // page is not counted, and it redirects to the latest tag.
        if url == DEFAULT_API_URL && matches!(status.as_u16(), 403 | 429) {
            let page = client
                .head(LATEST_PAGE)
                .timeout(Duration::from_secs(15))
                .send()
                .await
                .context("check for Hadal updates")?;
            return release_from_page(page.url().as_str(), platform);
        }
        let body = resp.text().await.unwrap_or_default();
        return Err(status_error(status, &body, "update check"));
    }
    let body: Value = resp.json().await.context("parse GitHub release response")?;
    let tag = body
        .get("tag_name")
        .and_then(Value::as_str)
        .context("release response has no tag_name")?
        .to_string();
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    ensure!(
        Version::parse(&version).is_some(),
        "release tag '{tag}' is not a version"
    );
    let html_url = body
        .get("html_url")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://github.com/okyssta/hadal/releases/tag/{tag}"));

    let mut assets = Vec::new();
    if let Some(list) = body.get("assets").and_then(Value::as_array) {
        for a in list {
            let (Some(name), Some(url)) = (
                a.get("name").and_then(Value::as_str),
                a.get("browser_download_url").and_then(Value::as_str),
            ) else {
                continue;
            };
            assets.push(ReleaseAsset {
                name: name.to_string(),
                url: url.to_string(),
            });
        }
    }

    let suffix = format!("-{}.{}", platform.target, platform.archive);
    let asset = assets
        .iter()
        .find(|a| a.name.starts_with("hadal-") && a.name.ends_with(&suffix))
        .cloned()
        .with_context(|| {
            format!(
                "release {tag} has no asset for {}/{}",
                platform.target, platform.archive
            )
        })?;
    let checksum_name = format!("{}.sha256", asset.name);
    let checksum = assets
        .iter()
        .find(|a| a.name == checksum_name)
        .cloned()
        .with_context(|| format!("release {tag} has no checksum asset {checksum_name}"))?;
    Ok(ReleaseInfo {
        tag,
        version,
        html_url,
        asset,
        checksum,
    })
}

/// The release behind a `…/releases/tag/<tag>` page, with its assets named as
/// the release workflow names them.
fn release_from_page(page: &str, platform: Platform) -> Result<ReleaseInfo> {
    let (repo, tag) = page
        .split_once("/releases/tag/")
        .context("could not find the latest release")?;
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    ensure!(
        Version::parse(&version).is_some(),
        "release tag '{tag}' is not a version"
    );
    let asset = |name: String| ReleaseAsset {
        url: format!("{repo}/releases/download/{tag}/{name}"),
        name,
    };
    let archive = format!("hadal-{tag}-{}.{}", platform.target, platform.archive);
    Ok(ReleaseInfo {
        tag: tag.to_string(),
        version,
        html_url: page.to_string(),
        checksum: asset(format!("{archive}.sha256")),
        asset: asset(archive),
    })
}

pub async fn check_latest_with(
    client: &reqwest::Client,
    current: &str,
    url: &str,
    platform: Platform,
) -> Result<CheckOutcome> {
    let release = fetch_latest_for(client, url, platform).await?;
    let current_v = Version::parse(current).context("current version is not semver")?;
    let latest_v = Version::parse(&release.version).context("latest version is not semver")?;
    if latest_v > current_v {
        Ok(CheckOutcome::Available(release))
    } else {
        Ok(CheckOutcome::UpToDate {
            current: current.to_string(),
            latest: release.version,
        })
    }
}

/// Check the configured release feed against the binary's compiled version.
pub async fn check_latest() -> Result<CheckOutcome> {
    let client = build_client()?;
    let platform = current_platform()?;
    let url = api_url();
    check_latest_with(&client, CURRENT_VERSION, &url, platform).await
}

async fn download_asset(client: &reqwest::Client, asset: &ReleaseAsset) -> Result<Vec<u8>> {
    let resp = with_github_auth(client.get(&asset.url))
        .header("Accept", "application/octet-stream")
        .send()
        .await
        .with_context(|| format!("download {}", asset.name))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(status_error(status, &body, "update download"));
    }
    if let Some(len) = resp.content_length()
        && len as usize > MAX_ARCHIVE_BYTES
    {
        bail!("{} is unexpectedly large ({len} bytes)", asset.name);
    }
    let bytes = resp
        .bytes()
        .await
        .with_context(|| format!("read {}", asset.name))?;
    ensure!(
        bytes.len() <= MAX_ARCHIVE_BYTES,
        "{} is unexpectedly large ({} bytes)",
        asset.name,
        bytes.len()
    );
    Ok(bytes.to_vec())
}

fn parse_checksum(text: &str) -> Result<String> {
    let token = text
        .split_whitespace()
        .next()
        .context("checksum file is empty")?;
    ensure!(
        token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()),
        "invalid SHA-256 checksum file"
    );
    Ok(token.to_ascii_lowercase())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn extract_binary(archive_path: &Path, archive_name: &str, dest: &Path) -> Result<()> {
    let bin_name = if cfg!(windows) { "hadal.exe" } else { "hadal" };
    if archive_name.ends_with(".tar.gz") || archive_name.ends_with(".tgz") {
        let file = File::open(archive_path).context("open update archive")?;
        let decoder = GzDecoder::new(file);
        let mut archive = tar::Archive::new(decoder);
        for entry in archive.entries().context("read update archive")? {
            let mut entry = entry.context("read update archive entry")?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry.path().context("read update archive path")?;
            if path.file_name().and_then(|s| s.to_str()) != Some(bin_name) {
                continue;
            }
            let mut out = File::create(dest).context("write update binary")?;
            io::copy(&mut entry, &mut out).context("extract update binary")?;
            return Ok(());
        }
        bail!("{bin_name} not found in {}", archive_name);
    }
    if archive_name.ends_with(".zip") {
        let file = File::open(archive_path).context("open update archive")?;
        let mut archive = zip::ZipArchive::new(file).context("read update zip")?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).context("read update zip entry")?;
            if !entry.is_file() {
                continue;
            }
            let name = entry.name().unwrap_or_default();
            if Path::new(name.as_ref())
                .file_name()
                .and_then(|s| s.to_str())
                != Some(bin_name)
            {
                continue;
            }
            let mut out = File::create(dest).context("write update binary")?;
            io::copy(&mut entry, &mut out).context("extract update binary")?;
            return Ok(());
        }
        bail!("{bin_name} not found in {}", archive_name);
    }
    bail!("unsupported update archive format: {archive_name}")
}

fn replace_executable(new_bin: &Path, exe: &Path) -> Result<()> {
    let parent = exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = exe.file_name().and_then(|n| n.to_str()).unwrap_or("hadal");
    let staged = parent.join(format!(".{name}.new-{}", std::process::id()));
    let _ = fs::remove_file(&staged);
    fs::copy(new_bin, &staged).with_context(|| {
        format!(
            "stage update in {} (is the install directory writable? reinstall with scripts/install.sh)",
            parent.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .context("mark updated binary executable")?;
    }

    #[cfg(not(windows))]
    {
        fs::rename(&staged, exe).with_context(|| {
            let _ = fs::remove_file(&staged);
            format!(
                "replace {} (is the install directory writable? reinstall with scripts/install.sh)",
                exe.display()
            )
        })?;
    }

    #[cfg(windows)]
    {
        // Windows cannot delete a running program, so an earlier update left
        // the binary it replaced. Clear those out now.
        let prefix = format!("{name}.old-");
        for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = fs::remove_file(entry.path());
            }
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let backup = parent.join(format!("{prefix}{}-{nanos}", std::process::id()));
        let had_old = exe.exists();
        if had_old {
            fs::rename(exe, &backup).with_context(|| {
                let _ = fs::remove_file(&staged);
                format!("move {} aside for update", exe.display())
            })?;
        }
        if let Err(e) = fs::rename(&staged, exe) {
            if had_old {
                let _ = fs::rename(&backup, exe);
            }
            let _ = fs::remove_file(&staged);
            return Err(e).with_context(|| {
                format!(
                    "replace {} (is the install directory writable? reinstall with scripts/install.ps1)",
                    exe.display()
                )
            });
        }
        let _ = fs::remove_file(&backup);
    }
    Ok(())
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("hadal-update-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).context("create update temp directory")?;
        Ok(Self { path })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub async fn install_release_with(
    client: &reqwest::Client,
    release: &ReleaseInfo,
    exe_path: &Path,
) -> Result<()> {
    let archive_bytes = download_asset(client, &release.asset).await?;
    let checksum_bytes = download_asset(client, &release.checksum).await?;
    let checksum_text =
        String::from_utf8(checksum_bytes).context("checksum file is not valid UTF-8")?;
    let expected = parse_checksum(&checksum_text)?;
    let actual = hex(&Sha256::digest(&archive_bytes));
    ensure!(
        actual.eq_ignore_ascii_case(&expected),
        "SHA-256 checksum mismatch for {}; refusing to install",
        release.asset.name
    );

    let tmp = TempDir::new()?;
    let archive_path = tmp.path.join(&release.asset.name);
    fs::write(&archive_path, &archive_bytes).context("save update archive")?;
    let extracted = tmp
        .path
        .join(if cfg!(windows) { "hadal.exe" } else { "hadal" });
    extract_binary(&archive_path, &release.asset.name, &extracted)?;
    let len = fs::metadata(&extracted)
        .context("inspect extracted binary")?
        .len();
    ensure!(len > 0, "extracted update binary is empty");
    replace_executable(&extracted, exe_path)?;
    Ok(())
}

/// Check, optionally download and install, the latest release in place.
pub async fn run_update(check_only: bool, force: bool) -> Result<UpdateRun> {
    let client = build_client()?;
    let platform = current_platform()?;
    let url = api_url();
    let release = fetch_latest_for(&client, &url, platform).await?;
    let current_v = Version::parse(CURRENT_VERSION).context("current version is not semver")?;
    let latest_v = Version::parse(&release.version).context("latest version is not semver")?;
    let newer = latest_v > current_v;
    if !newer && !force {
        // A build from source can be ahead of the latest release.
        return Ok(UpdateRun::UpToDate {
            version: CURRENT_VERSION.to_string(),
        });
    }
    if check_only {
        return Ok(UpdateRun::Available {
            current: CURRENT_VERSION.to_string(),
            latest: release.version,
        });
    }
    let exe = std::env::current_exe().context("locate the running hadal binary")?;
    install_release_with(&client, &release, &exe).await?;
    Ok(UpdateRun::Updated {
        from: CURRENT_VERSION.to_string(),
        to: release.version,
        path: exe,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::Write;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn tar_archive(platform: Platform, binary: &[u8]) -> Vec<u8> {
        if platform.archive == "zip" {
            let mut cursor = std::io::Cursor::new(Vec::new());
            {
                let mut zip = zip::ZipWriter::new(&mut cursor);
                let opts = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .unix_permissions(0o755);
                let name = if platform.archive == "zip" && cfg!(windows) {
                    "hadal-test/hadal.exe"
                } else {
                    "hadal-test/hadal"
                };
                zip.start_file(name, opts).unwrap();
                zip.write_all(binary).unwrap();
                zip.finish().unwrap();
            }
            cursor.into_inner()
        } else {
            let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            let mut builder = tar::Builder::new(encoder);
            let mut header = tar::Header::new_gnu();
            header.set_size(binary.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "hadal-test/hadal", binary)
                .unwrap();
            let encoder = builder.into_inner().unwrap();
            encoder.finish().unwrap()
        }
    }

    fn mock_archive(platform: Platform) -> (String, Vec<u8>, String) {
        let bin = if cfg!(windows) {
            b"new binary contents".to_vec()
        } else {
            b"#!/bin/sh\necho new hadal\n".to_vec()
        };
        let archive = tar_archive(platform, &bin);
        let name = format!("hadal-v9.9.9-{}.{}", platform.target, platform.archive);
        let checksum = hex(&Sha256::digest(&archive));
        (name, archive, checksum)
    }

    fn mock_responses(
        base: &str,
        _platform: Platform,
        archive_name: &str,
        archive: &[u8],
        checksum: &str,
        version: &str,
    ) -> HashMap<String, (String, Vec<u8>)> {
        let json = serde_json::json!({
            "tag_name": format!("v{version}"),
            "html_url": "https://example.test/release",
            "assets": [
                {
                    "name": archive_name,
                    "browser_download_url": format!("{base}/archive")
                },
                {
                    "name": format!("{archive_name}.sha256"),
                    "browser_download_url": format!("{base}/checksum")
                }
            ]
        });
        let mut map = HashMap::new();
        map.insert(
            "/latest".to_string(),
            (
                "application/json".to_string(),
                json.to_string().into_bytes(),
            ),
        );
        map.insert(
            "/archive".to_string(),
            ("application/octet-stream".to_string(), archive.to_vec()),
        );
        map.insert(
            "/checksum".to_string(),
            (
                "text/plain".to_string(),
                format!("{checksum}  {archive_name}\n").into_bytes(),
            ),
        );
        map
    }

    #[tokio::test]
    async fn version_ordering_handles_prefixes_and_prereleases() {
        assert!(Version::parse("v0.2.0") > Version::parse("0.1.0"));
        assert!(Version::parse("0.10.0") > Version::parse("0.9.9"));
        assert!(Version::parse("1.0.0") > Version::parse("1.0.0-rc.1"));
        assert!(Version::parse("1.0.0-rc.2") > Version::parse("1.0.0-rc.1"));
        assert_eq!(Version::parse("v0.1.0"), Version::parse("0.1.0"));
        assert!(Version::parse("not-a-version").is_none());
    }

    #[test]
    fn a_release_page_names_the_assets_to_download() {
        let platform = Platform {
            target: "x86_64-pc-windows-msvc",
            archive: "zip",
        };
        let page = "https://github.com/okyssta/hadal/releases/tag/v0.3.0";
        let release = release_from_page(page, platform).unwrap();
        assert_eq!(release.version, "0.3.0");
        assert_eq!(
            release.asset.url,
            "https://github.com/okyssta/hadal/releases/download/v0.3.0/hadal-v0.3.0-x86_64-pc-windows-msvc.zip"
        );
        assert_eq!(
            release.checksum.url,
            format!("{}.sha256", release.asset.url)
        );
        assert!(release_from_page("https://github.com/okyssta/hadal/releases", platform).is_err());
    }

    #[test]
    fn checksum_parser_rejects_garbage() {
        let ok = "a".repeat(64);
        assert_eq!(
            parse_checksum(&format!("{ok}  hadal.tar.gz\n")).unwrap(),
            ok
        );
        assert!(parse_checksum("deadbeef").is_err());
        assert!(parse_checksum("").is_err());
    }

    #[tokio::test]
    async fn check_reports_available_and_up_to_date() {
        let Ok(platform) = current_platform() else {
            return;
        };
        let (name, archive, checksum) = mock_archive(platform);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let responses = mock_responses(&base, platform, &name, &archive, &checksum, "9.9.9");
        let server = spawn_mock(listener, responses).await;
        let client = build_client().unwrap();
        let outcome = check_latest_with(&client, "0.1.0", &format!("{base}/latest"), platform)
            .await
            .unwrap();
        let CheckOutcome::Available(rel) = outcome else {
            panic!("expected an available update");
        };
        assert_eq!(rel.version, "9.9.9");
        assert_eq!(rel.asset.name, name);
        let up = check_latest_with(&client, "9.9.9", &format!("{base}/latest"), platform)
            .await
            .unwrap();
        assert!(matches!(up, CheckOutcome::UpToDate { .. }));
        server.abort();
    }

    async fn spawn_mock(
        listener: TcpListener,
        responses: HashMap<String, (String, Vec<u8>)>,
    ) -> tokio::task::JoinHandle<()> {
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let res = responses.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (ctype, body) = res
                        .get(path)
                        .cloned()
                        .unwrap_or_else(|| ("text/plain".into(), b"not found".to_vec()));
                    let status = if res.contains_key(path) {
                        "200 OK"
                    } else {
                        "404 Not Found"
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                });
            }
        });
        handle
    }

    #[tokio::test]
    async fn install_replaces_binary_after_checksum_check() {
        let Ok(platform) = current_platform() else {
            return;
        };
        let (name, archive, checksum) = mock_archive(platform);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let responses = mock_responses(&base, platform, &name, &archive, &checksum, "9.9.9");
        let server = spawn_mock(listener, responses).await;
        let client = build_client().unwrap();
        let release = fetch_latest_for(&client, &format!("{base}/latest"), platform)
            .await
            .unwrap();
        let dir = std::env::temp_dir().join(format!(
            "hadal-update-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(if cfg!(windows) { "hadal.exe" } else { "hadal" });
        fs::write(&exe, b"old binary").unwrap();
        install_release_with(&client, &release, &exe).await.unwrap();
        let installed = fs::read(&exe).unwrap();
        assert!(!installed.is_empty());
        if cfg!(windows) {
            assert_eq!(installed, b"new binary contents");
        } else {
            assert!(String::from_utf8_lossy(&installed).contains("new hadal"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&exe).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o755);
            }
        }
        fs::remove_dir_all(&dir).ok();
        server.abort();
    }

    #[tokio::test]
    async fn checksum_mismatch_refuses_to_install() {
        let Ok(platform) = current_platform() else {
            return;
        };
        let (name, archive, _) = mock_archive(platform);
        let bad = "0".repeat(64);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let responses = mock_responses(&base, platform, &name, &archive, &bad, "9.9.9");
        let server = spawn_mock(listener, responses).await;
        let client = build_client().unwrap();
        let release = fetch_latest_for(&client, &format!("{base}/latest"), platform)
            .await
            .unwrap();
        let dir = std::env::temp_dir().join(format!(
            "hadal-update-bad-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(if cfg!(windows) { "hadal.exe" } else { "hadal" });
        fs::write(&exe, b"old binary").unwrap();
        let err = install_release_with(&client, &release, &exe)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"));
        assert_eq!(fs::read(&exe).unwrap(), b"old binary");
        fs::remove_dir_all(&dir).ok();
        server.abort();
    }
}
