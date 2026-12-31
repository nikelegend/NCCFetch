
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::{io::Write,path::{Path,PathBuf},time::Duration};
const LATEST:&str="https://github.com/nikelegend/NCCFetch/releases/latest";
const PAGE:&str="https://github.com/nikelegend/NCCFetch/releases/tag/";
const ASSET:&str="NCCFetch-Windows-x64.zip";
const MAX_ZIP:u64=100*1024*1024;
#[derive(Clone,Debug)]
pub struct Release {pub tag:String,pub page:String,pub url:String,pub sha256:String,pub size:u64}
fn version(s:&str)->Option<[u64;3]> {
    let p:Vec<_>=s.strip_prefix('v').unwrap_or(s).split('.').collect();
    if p.len()!=3 || p.iter().any(|x| x.is_empty()||!x.bytes().all(|b|b.is_ascii_digit())||(x.len()>1&&x.starts_with('0'))) {return None;}
    Some([p[0].parse().ok()?,p[1].parse().ok()?,p[2].parse().ok()?])
}
fn new_tag(url:&str,current:&str)->Result<Option<String>> {
    if url=="https://github.com/nikelegend/NCCFetch/releases" {return Ok(None);}
    let tag=url.strip_prefix(PAGE).context("Unexpected official release page")?;
    let latest=version(tag).context("Unsupported release version")?;
    if tag!=format!("v{}.{}.{}",latest[0],latest[1],latest[2]) {bail!("Invalid stable release tag");}
    if latest<=version(current).context("Invalid installed version")? {return Ok(None);}
    Ok(Some(tag.into()))
}
fn checksum(body:&[u8])->Result<String> {
    let s=std::str::from_utf8(body)?.trim();
    if s.len()!=64||!s.bytes().all(|b|b.is_ascii_hexdigit()){bail!("Invalid published SHA-256");}
    Ok(s.to_ascii_lowercase())
}
fn asset_url(tag:&str)->String {format!("https://github.com/nikelegend/NCCFetch/releases/download/{tag}/{ASSET}")}
fn client()->Result<reqwest::Client> {
    Ok(reqwest::Client::builder().user_agent(concat!("NCCFetch/",env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10)).timeout(Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::custom(|a|{
            let u=a.url();
            if a.previous().len()>=4||u.scheme()!="https"||!u.username().is_empty()||u.password().is_some()||
                !matches!(u.host_str(),Some("github.com"|"release-assets.githubusercontent.com"|"objects.githubusercontent.com")){
                return a.error("Unexpected update redirect");
            }a.follow()
        })).build()?)
}
// The official /releases/latest link selects the latest stable release. This
// avoids GitHub's unauthenticated API quota; no credentials/telemetry are sent.
pub fn check()->Result<Option<Release>> {
    tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async{
        let client=client()?;
        let response=client.get(LATEST).send().await?.error_for_status()?;
        let tag=match new_tag(response.url().as_str(),env!("CARGO_PKG_VERSION"))?{Some(t)=>t,None=>return Ok(None)};
        drop(response);
        let url=asset_url(&tag);
        let mut sum=client.get(format!("{url}.sha256")).send().await?.error_for_status()?;
        let mut body=Vec::new();
        while let Some(b)=sum.chunk().await?{if body.len()+b.len()>256{bail!("Checksum file too large");}body.extend_from_slice(&b);}
        let sha256=checksum(&body)?;
        let response=client.head(&url).send().await?.error_for_status()?;
        let size=response.headers().get(reqwest::header::CONTENT_LENGTH).and_then(|v|v.to_str().ok()).and_then(|v|v.parse::<u64>().ok()).context("Unknown update package size")?;
        if size==0||size>MAX_ZIP{bail!("Unexpected update package size");}
        Ok(Some(Release{page:format!("{PAGE}{tag}"),tag,url,sha256,size}))
    })
}
// Download to a distinct file, verify the official checksum and size, never execute or replace files.
pub fn download(release:&Release,dir:&Path)->Result<PathBuf> {
    if release.url!=asset_url(&release.tag)||new_tag(&release.page,env!("CARGO_PKG_VERSION"))?.as_deref()!=Some(release.tag.as_str())||
        release.size==0||release.size>MAX_ZIP||checksum(release.sha256.as_bytes())?!=release.sha256{bail!("Invalid update metadata");}
    std::fs::create_dir_all(dir)?;
    tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
        let mut response=client()?.get(&release.url).send().await?.error_for_status()?;
        let mut tmp=tempfile::NamedTempFile::new_in(dir)?;
        let mut hash=Sha256::new();let mut count=0u64;
        while let Some(b)=response.chunk().await?{
            count+=b.len() as u64;
            if count>release.size||count>MAX_ZIP{bail!("Unexpected update size");}
            hash.update(&b);tmp.write_all(&b)?;
        }
        if count!=release.size||format!("{:x}",hash.finalize())!=release.sha256{bail!("Update package SHA-256 or size mismatch");}
        tmp.as_file().sync_all()?;
        let path=dir.join(format!("NCCFetch-{}-Windows-x64.zip",release.tag));
        tmp.persist_noclobber(&path).context("Update file already exists or cannot be saved")?;Ok(path)
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]fn only_newer_stable_official_release(){
        assert_eq!(new_tag(&format!("{PAGE}v0.10.0"),"0.9.0").unwrap().as_deref(),Some("v0.10.0"));
        assert!(new_tag(&format!("{PAGE}v0.4.0"),"0.4.0").unwrap().is_none());
        assert!(new_tag(&format!("{PAGE}v0.3.0"),"0.4.0").unwrap().is_none());
        assert!(new_tag("https://github.com/nikelegend/NCCFetch/releases","0.4.0").unwrap().is_none());
        for bad in ["https://example.invalid/v0.5.0","https://github.com/other/repo/releases/tag/v0.5.0","https://github.com/nikelegend/NCCFetch/releases/tag/v0.5.0-beta","https://github.com/nikelegend/NCCFetch/releases/tag/v0.5.0?x=1","https://github.com/nikelegend/NCCFetch/releases/tag/v00.5.0"]{assert!(new_tag(bad,"0.4.0").is_err());}
    }
    #[test]fn strict_published_checksum(){
        assert_eq!(checksum(format!("{}\r\n","A".repeat(64)).as_bytes()).unwrap(),"a".repeat(64));
        assert!(checksum(b"bad").is_err());assert!(checksum("z".repeat(64).as_bytes()).is_err());
        assert!(checksum(format!("{} filename","a".repeat(64)).as_bytes()).is_err());
    }
}

