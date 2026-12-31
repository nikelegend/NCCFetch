
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{io::Write, path::{Path,PathBuf}, time::Duration};
const API: &str = "https://api.github.com/repos/nikelegend/NCCFetch/releases/latest";
const PAGE: &str = "https://github.com/nikelegend/NCCFetch/releases/tag/";
const ASSET: &str = "NCCFetch-Windows-x64.zip";
const MAX_ZIP: u64 = 100 * 1024 * 1024;
#[derive(Clone, Debug)]
pub struct Release { pub tag: String, pub page: String, pub url: String, pub sha256: String, pub size: u64 }
#[derive(Deserialize)]
struct Metadata { tag_name: String, draft: bool, prerelease: bool, assets: Vec<Asset> }
#[derive(Deserialize)]
struct Asset { name: String, browser_download_url: String, digest: Option<String>, size: u64 }
fn version(s: &str) -> Option<[u64;3]> {
    let s = s.strip_prefix('v').unwrap_or(s);
    let p: Vec<_> = s.split('.').collect();
    if p.len()!=3 || p.iter().any(|x|x.is_empty() || !x.bytes().all(|b|b.is_ascii_digit()) || (x.len()>1 && x.starts_with('0'))) { return None; }
    Some([p[0].parse().ok()?,p[1].parse().ok()?,p[2].parse().ok()?])
}
fn select(meta: Metadata, current: &str) -> Result<Option<Release>> {
    if meta.draft || meta.prerelease { return Ok(None); }
    let latest=version(&meta.tag_name).context("Unsupported release version")?;
    if latest<=version(current).context("Invalid local version")? {return Ok(None);}
    let tag=format!("v{}.{}.{}",latest[0],latest[1],latest[2]);
    if tag!=meta.tag_name {bail!("Invalid release tag");}
    let a=meta.assets.into_iter().find(|a|a.name==ASSET).context("Release package not ready")?;
    let expected=format!("https://github.com/nikelegend/NCCFetch/releases/download/{tag}/{ASSET}");
    if a.browser_download_url!=expected || a.size==0 || a.size>MAX_ZIP {bail!("Invalid release asset");}
    let digest=a.digest.as_deref().and_then(|d|d.strip_prefix("sha256:")).context("Release has no SHA-256 digest")?;
    if digest.len()!=64 || !digest.bytes().all(|b|b.is_ascii_hexdigit()) {bail!("Invalid release digest");}
    Ok(Some(Release{page:format!("{PAGE}{tag}"),tag,url:expected,sha256:digest.to_ascii_lowercase(),size:a.size}))
}
fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().user_agent(concat!("NCCFetch/",env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10)).timeout(Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::custom(|a|{
            let u=a.url();
            if a.previous().len()>=4 || u.scheme()!="https" || !u.username().is_empty() || u.password().is_some() ||
                !matches!(u.host_str(),Some("github.com"|"api.github.com"|"release-assets.githubusercontent.com"|"objects.githubusercontent.com")) {
                return a.error("Unexpected update redirect");
            } a.follow()
        })).build()?)
}
pub fn check() -> Result<Option<Release>> {
    tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
        let mut response=client()?.get(API).header("Accept","application/vnd.github+json").send().await?;
        if response.status()==reqwest::StatusCode::NOT_FOUND { return Ok(None); }
        response=response.error_for_status()?;
        let mut body=Vec::new();
        while let Some(b)=response.chunk().await? { if body.len()+b.len()>1024*1024 {bail!("Release metadata too large");} body.extend_from_slice(&b); }
        select(serde_json::from_slice(&body)?,env!("CARGO_PKG_VERSION"))
    })
}
// Download to a distinct file, verify GitHub's digest and size, never execute or replace files.
pub fn download(release:&Release, dir:&Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
        let mut response=client()?.get(&release.url).send().await?.error_for_status()?;
        let mut tmp=tempfile::NamedTempFile::new_in(dir)?;
        let mut hash=Sha256::new();
        let mut count=0u64;
        while let Some(b)=response.chunk().await? {
            count+=b.len() as u64;
            if count>release.size || count>MAX_ZIP {bail!("Unexpected update size");}
            hash.update(&b); tmp.write_all(&b)?;
        }
        if count!=release.size || format!("{:x}",hash.finalize())!=release.sha256 {bail!("Update package SHA-256 or size mismatch");}
        tmp.as_file().sync_all()?;
        let path=dir.join(format!("NCCFetch-{}-Windows-x64.zip",release.tag));
        tmp.persist_noclobber(&path).context("Update file already exists or cannot be saved")?;
        Ok(path)
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn meta(tag:&str) -> Metadata { Metadata{tag_name:tag.into(),draft:false,prerelease:false,assets:vec![Asset{name:ASSET.into(),browser_download_url:format!("https://github.com/nikelegend/NCCFetch/releases/download/{tag}/{ASSET}"),digest:Some(format!("sha256:{}","a".repeat(64))),size:200}]} }
    #[test] fn only_newer_stable_official_asset(){
        assert!(select(meta("v0.10.0"),"0.9.0").unwrap().is_some());
        assert!(select(meta("v0.4.0"),"0.4.0").unwrap().is_none());
        assert!(select(meta("v0.3.0"),"0.4.0").unwrap().is_none());
        let mut m=meta("v0.5.0"); m.prerelease=true; assert!(select(m,"0.4.0").unwrap().is_none());
    }
    #[test] fn rejects_missing_hash_untrusted_url_and_size(){
        let mut m=meta("v0.5.0");m.assets[0].digest=None;assert!(select(m,"0.4.0").is_err());
        let mut m=meta("v0.5.0");m.assets[0].browser_download_url="https://example.invalid/pkg.zip".into();assert!(select(m,"0.4.0").is_err());
        let mut m=meta("v0.5.0");m.assets[0].size=MAX_ZIP+1;assert!(select(m,"0.4.0").is_err());
        assert!(select(meta("v0.5.0-beta"),"0.4.0").is_err());
    }
}

