use anyhow::{anyhow,bail,Context,Result};
use futures_util::{stream,StreamExt};
use reqwest::{header,Client,StatusCode};
use serde::{Deserialize,Serialize};
use sha2::{Digest,Sha256};
use std::{collections::HashMap,fs::{self,File,OpenOptions},io::{Read,Write},path::{Path,PathBuf},sync::{Arc,Condvar,Mutex,atomic::{AtomicBool,AtomicU64,Ordering}},thread,time::{Duration,Instant,SystemTime,UNIX_EPOCH}};
use uuid::Uuid;

// Durable chunk geometry is fixed for each job, independent of connection
// ownership. A bounded pool gives faster connections more work automatically.
const MAX_CONNECTIONS: usize = 16;
const MAX_ACTIVE_FILES: usize = 4;
const MAX_CHUNKS: usize = MAX_CONNECTIONS * 8;
const MIN_CHUNK_BYTES: u64 = 1024 * 1024;

#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize)]
pub enum Status {Queued,Probing,Downloading,Pausing,Paused,Completed,Failed}

#[derive(Clone,Copy,Debug,Default,PartialEq,Eq,PartialOrd,Ord,Serialize,Deserialize)]
pub enum Priority {Low,#[default] Normal,High}

#[derive(Clone,Debug)]
pub struct DownloadSnapshot {
    pub id:String,pub url:String,pub filename:String,pub destination:PathBuf,
    pub status:Status,pub downloaded:u64,pub total:Option<u64>,pub speed_bps:f64,
    pub error:Option<String>,pub segments:usize,
    pub priority:Priority,pub start_at_unix:Option<u64>,
}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
struct Part {start:u64,end:u64}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
struct Plan {url:String,etag:Option<String>,total:Option<u64>,ranges:Vec<Part>}
#[derive(Clone,Debug,Serialize,Deserialize)]
struct Job {
    id:String,url:String,folder:PathBuf,filename:String,destination:PathBuf,
    status:Status,connections:usize,downloaded:u64,total:Option<u64>,
    error:Option<String>,plan:Option<Plan>,
    #[serde(default)] publish_hash:Option<String>,
    #[serde(default)] priority:Priority,
    #[serde(default)] start_at_unix:Option<u64>,
    #[serde(default)] enqueued_at_ms:u64,
    #[serde(skip)] speed:f64,
}
impl Job {
    fn part_dir(&self)->PathBuf {self.folder.join(format!(".nccfetch-{}",self.id))}
    fn snap(&self)->DownloadSnapshot {DownloadSnapshot{
        id:self.id.clone(),url:self.url.clone(),filename:self.filename.clone(),
        destination:self.destination.clone(),status:self.status,downloaded:self.downloaded,
        total:self.total,speed_bps:self.speed,error:self.error.clone(),
        segments:self.plan.as_ref().map(|p|p.ranges.len().min(self.connections).max(1)).unwrap_or(self.connections),
        priority:self.priority,start_at_unix:self.start_at_unix,
    }}
}
struct State {jobs:Vec<Job>,active:HashMap<String,Arc<AtomicBool>>,max_concurrent:usize,stop:bool}
struct RateBucket{last:Instant,tokens:f64}
struct Shared {dir:PathBuf,state:Mutex<State>,wake:Condvar,limit:AtomicU64,rate_clock:Mutex<RateBucket>}
struct Owner {shared:Arc<Shared>,workers:Mutex<Vec<thread::JoinHandle<()>>>}
impl Owner {
    fn stop(&self) {
        {let mut s=self.shared.state.lock().unwrap();s.stop=true;
         for flag in s.active.values(){flag.store(true,Ordering::Release);}
         // Explicit future scheduling survives app restarts; ordinary queued
         // and interrupted active work remain paused for safety.
         for j in &mut s.jobs {
             if j.status==Status::Queued&&j.start_at_unix.is_none(){j.status=Status::Paused;let _=save(&self.shared.dir,j);}
         }
         self.shared.wake.notify_all();}
        let mut workers=self.workers.lock().unwrap();
        for h in workers.drain(..){let _=h.join();}
    }
}
impl Drop for Owner {fn drop(&mut self){self.stop();}}
#[derive(Clone)]
pub struct DownloadManager(Arc<Owner>);
impl DownloadManager {
    pub fn new(state_dir:PathBuf)->Result<Self>{
        fs::create_dir_all(&state_dir)?;
        let mut jobs=Vec::new();
        for entry in fs::read_dir(&state_dir)? {
            let p=entry?.path();
            if p.extension().and_then(|x|x.to_str())!=Some("json"){continue;}
            let Some(id)=p.file_stem().and_then(|x|x.to_str()) else {continue};
            if !valid_id(id){continue;}
            let mut j:Job=serde_json::from_slice(&fs::read(&p)?).with_context(||format!("Invalid download record {}",p.display()))?;
            if j.id!=id || !j.folder.is_absolute() || j.destination.parent()!=Some(j.folder.as_path()) || j.destination.file_name().and_then(|x|x.to_str())!=Some(j.filename.as_str()) {
                bail!("Invalid download record paths: {}",p.display());
            }
            j.connections=j.connections.clamp(1,MAX_CONNECTIONS);
            if j.plan.as_ref().is_some_and(|p|!p.ranges.is_empty()&&!valid_range_plan(p)){
                bail!("Invalid stored range plan: {}",p.display());
            }
            if matches!(j.status,Status::Probing|Status::Downloading|Status::Pausing)||(j.status==Status::Queued&&j.start_at_unix.is_none()){j.status=Status::Paused;}
            if j.status!=Status::Completed {
                if j.destination.exists() && j.publish_hash.as_ref().is_some_and(|h|file_hash(&j.destination).ok().as_ref()==Some(h)) {
                    j.status=Status::Completed;j.error=None;
                } else {j.downloaded=part_progress(&j).unwrap_or(0);}
            }
            j.speed=0.0;save(&state_dir,&j)?;if j.status==Status::Completed&&j.destination.exists(){let _=cleanup(&j);}jobs.push(j);
        }
        let shared=Arc::new(Shared{dir:state_dir,state:Mutex::new(State{jobs,active:HashMap::new(),max_concurrent:1,stop:false}),wake:Condvar::new(),limit:AtomicU64::new(0),rate_clock:Mutex::new(RateBucket{last:Instant::now(),tokens:0.0})});
        let runtime=Arc::new(tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?);
        let client=Client::builder().connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(40))
            .redirect(reqwest::redirect::Policy::custom(|attempt|{
                if attempt.previous().len()>=10{return attempt.error("Too many redirects");}
                if !matches!(attempt.url().scheme(),"http"|"https") || (attempt.previous().last().is_some_and(|u|u.scheme()=="https") && attempt.url().scheme()!="https") || !attempt.url().username().is_empty() || attempt.url().password().is_some() {return attempt.error("Unsafe redirect");}
                attempt.follow()
            })).build()?;
        let owner=Arc::new(Owner{shared,workers:Mutex::new(Vec::new())});
        for i in 0..MAX_ACTIVE_FILES{
            let worker_shared=owner.shared.clone();let runtime=runtime.clone();let client=client.clone();
            let worker=thread::Builder::new().name(format!("nccfetch-queue-{i}")).spawn(move||worker_loop(worker_shared,runtime,client))?;
            owner.workers.lock().unwrap().push(worker);
        }
        Ok(Self(owner))
    }
    pub fn items(&self)->Vec<DownloadSnapshot>{self.0.shared.state.lock().unwrap().jobs.iter().map(Job::snap).collect()}
    pub fn add(&self,url:String,folder:PathBuf,connections:usize)->Result<String>{
        self.add_with_options(url,folder,connections,Priority::Normal,None)
    }
    pub fn add_with_options(&self,url:String,folder:PathBuf,connections:usize,priority:Priority,start_at_unix:Option<u64>)->Result<String>{
        let parsed=url::Url::parse(&url)?;
        if !matches!(parsed.scheme(),"http"|"https") || parsed.host_str().is_none() || !parsed.username().is_empty() || parsed.password().is_some(){bail!("Only HTTP(S) URLs without embedded credentials are supported");}
        fs::create_dir_all(&folder)?;
        let folder=fs::canonicalize(folder)?;
        let mut s=self.0.shared.state.lock().unwrap();
        if s.stop{bail!("Downloader is shut down");}
        let id=Uuid::new_v4().to_string();
        let candidate=parsed.path_segments().and_then(|mut i|i.next_back()).unwrap_or("download");
        let filename=unique_name(&s,&folder,&safe_name(&percent_decode(candidate)),&id);
        let j=Job{id:id.clone(),url,folder:folder.clone(),destination:folder.join(&filename),filename,status:Status::Queued,connections:connections.clamp(1,MAX_CONNECTIONS),downloaded:0,total:None,error:None,plan:None,publish_hash:None,priority,start_at_unix,enqueued_at_ms:now_ms(),speed:0.0};
        save(&self.0.shared.dir,&j)?;
        s.jobs.push(j);
        self.0.shared.wake.notify_all();Ok(id)
    }
    pub fn pause(&self,id:&str)->Result<()> {
        let mut s=self.0.shared.state.lock().unwrap();
        let i=s.jobs.iter().position(|j|j.id==id).ok_or_else(||anyhow!("Unknown download"))?;
        match s.jobs[i].status {
            Status::Queued=>{let old=s.jobs[i].clone();s.jobs[i].status=Status::Paused;s.jobs[i].start_at_unix=None;if let Err(e)=save(&self.0.shared.dir,&s.jobs[i]){s.jobs[i]=old;return Err(e);}}
            Status::Probing|Status::Downloading=>{if let Some(flag)=s.active.get(id){flag.store(true,Ordering::Release);}s.jobs[i].status=Status::Pausing;save(&self.0.shared.dir,&s.jobs[i])?;}
            Status::Paused|Status::Pausing=>{}
            _=>bail!("Download is not active"),
        }Ok(())
    }
    pub fn resume(&self,id:&str)->Result<()>{
        let mut s=self.0.shared.state.lock().unwrap();
        if s.stop{bail!("Downloader is shut down");}
        let j=s.jobs.iter_mut().find(|j|j.id==id).ok_or_else(||anyhow!("Unknown download"))?;
        if !matches!(j.status,Status::Paused|Status::Failed){bail!("Download cannot be resumed in this state");}
        if j.destination.exists(){bail!("Destination already exists; no file will be overwritten");}
        let old=j.clone();j.status=Status::Queued;j.error=None;j.start_at_unix=None;j.enqueued_at_ms=now_ms();if let Err(e)=save(&self.0.shared.dir,j){*j=old;return Err(e);}
        self.0.shared.wake.notify_all();Ok(())
    }
    pub fn remove(&self,id:&str)->Result<()>{
        let mut s=self.0.shared.state.lock().unwrap();
        let i=s.jobs.iter().position(|j|j.id==id).ok_or_else(||anyhow!("Unknown download"))?;
        if s.active.contains_key(id)||matches!(s.jobs[i].status,Status::Probing|Status::Downloading|Status::Pausing){bail!("Wait for the active transfer to stop first");}
        cleanup(&s.jobs[i])?;
        fs::remove_file(self.0.shared.dir.join(format!("{}.json",id)))?;
        s.jobs.remove(i);Ok(())
    }
    pub fn is_active(&self)->bool{self.items().iter().any(|j|matches!(j.status,Status::Queued|Status::Probing|Status::Downloading|Status::Pausing))}
    pub fn set_max_concurrent(&self,count:usize){
        let mut s=self.0.shared.state.lock().unwrap();
        s.max_concurrent=count.clamp(1,MAX_ACTIVE_FILES);
        // Lowering the limit does not interrupt existing file transfers.
        self.0.shared.wake.notify_all();
    }
    pub fn max_concurrent(&self)->usize{self.0.shared.state.lock().unwrap().max_concurrent}
    pub fn set_priority(&self,id:&str,priority:Priority)->Result<()> {
        self.edit_queue(id,|j|{j.priority=priority;Ok(())})
    }
    pub fn set_start_at(&self,id:&str,start_at_unix:Option<u64>)->Result<()> {
        self.edit_queue(id,|j|{
            if start_at_unix.is_some(){
                if j.destination.exists(){bail!("Destination already exists; no file will be overwritten");}
                j.status=Status::Queued;j.error=None;j.enqueued_at_ms=now_ms();
            }
            j.start_at_unix=start_at_unix;Ok(())
        })
    }
    fn edit_queue(&self,id:&str,edit:impl FnOnce(&mut Job)->Result<()>)->Result<()> {
        let mut s=self.0.shared.state.lock().unwrap();
        if s.stop{bail!("Downloader is shut down");}
        let j=s.jobs.iter_mut().find(|j|j.id==id).ok_or_else(||anyhow!("Unknown download"))?;
        if !matches!(j.status,Status::Queued|Status::Paused|Status::Failed){bail!("Only inactive downloads can be scheduled or reprioritized");}
        let old=j.clone();edit(j)?;
        if let Err(e)=save(&self.0.shared.dir,j){*j=old;return Err(e);}
        self.0.shared.wake.notify_all();Ok(())
    }
    pub fn set_speed_limit(&self,kib_per_sec:Option<u64>){
        let mut bucket=self.0.shared.rate_clock.lock().unwrap();
        self.0.shared.limit.store(kib_per_sec.unwrap_or(0).saturating_mul(1024),Ordering::Release);
        *bucket=RateBucket{last:Instant::now(),tokens:0.0};
    }
    pub fn update_url(&self,id:&str,new_url:String)->Result<()>{
        let parsed=url::Url::parse(&new_url)?;
        if !matches!(parsed.scheme(),"http"|"https")||parsed.host_str().is_none()||!parsed.username().is_empty()||parsed.password().is_some(){bail!("Only HTTP(S) URLs without embedded credentials are supported");}
        let mut s=self.0.shared.state.lock().unwrap();
        if s.stop{bail!("Downloader is shut down");}
        let j=s.jobs.iter_mut().find(|j|j.id==id).ok_or_else(||anyhow!("Unknown download"))?;
        if !matches!(j.status,Status::Paused|Status::Failed){bail!("Pause the download before updating its URL");}
        if j.destination.exists(){bail!("Destination already exists");}
        let old=j.clone();
        j.url=new_url;j.error=None;j.status=Status::Paused;
        if let Err(e)=save(&self.0.shared.dir,j){*j=old;return Err(e);}
        Ok(())
    }
    pub fn shutdown(&self){self.0.stop();}
}
fn now_ms()->u64{SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis().min(u64::MAX as u128) as u64}
fn next_job(state:&State,now:u64)->Option<usize>{
    if state.active.len()>=state.max_concurrent{return None;}
    state.jobs.iter().enumerate()
        .filter(|(_,j)|j.status==Status::Queued&&j.start_at_unix.is_none_or(|t|t<=now))
        .min_by_key(|(i,j)|(std::cmp::Reverse(j.priority),j.enqueued_at_ms,*i)).map(|(i,_)|i)
}
fn valid_id(s:&str)->bool{Uuid::parse_str(s).is_ok_and(|u|u.to_string()==s)}
fn save(dir:&Path,j:&Job)->Result<()>{
    let mut f=tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut f,j)?;f.as_file().sync_all()?;
    f.persist(dir.join(format!("{}.json",j.id))).map_err(|e|e.error)?;Ok(())
}
fn worker_loop(shared:Arc<Shared>,runtime:Arc<tokio::runtime::Runtime>,client:Client){
    loop{
        let (mut j,flag)={
            let mut s=shared.state.lock().unwrap();
            loop {
                if s.stop{return;}
                if let Some(i)=next_job(&s,now_ms()/1000){
                    let flag=Arc::new(AtomicBool::new(false));
                    s.jobs[i].status=Status::Probing;s.jobs[i].speed=0.0;
                    s.jobs[i].start_at_unix=None;
                    let mut j=s.jobs[i].clone();
                    // Persist activation before making network requests. An
                    // interrupted scheduled transfer must reopen paused.
                    if let Err(e)=save(&shared.dir,&j){
                        j.status=Status::Failed;j.error=Some(format!("Could not save activation: {e}"));s.jobs[i]=j;continue;
                    }
                    s.active.insert(j.id.clone(),flag.clone());break (j,flag);
                }
                s=shared.wake.wait_timeout(s,Duration::from_millis(500)).unwrap().0;
            }
        };
        let result=runtime.block_on(download(&shared,&client,&mut j,&flag));
        j.speed=0.0;
        if j.status!=Status::Completed {
            j.downloaded=part_progress(&j).unwrap_or(0);
            if flag.load(Ordering::Acquire) {j.status=Status::Paused;j.error=None;}
            else if let Err(e)=result {j.status=Status::Failed;j.error=Some(format!("{:#}",e));}
        }
        let mut s=shared.state.lock().unwrap();
        if let Err(e)=save(&shared.dir,&j){j.error=Some(format!("Could not save download state: {e}"));if j.status!=Status::Completed{j.status=Status::Failed;}}
        s.active.remove(&j.id);
        if let Some(live)=s.jobs.iter_mut().find(|x|x.id==j.id){*live=j;}
        shared.wake.notify_all();
    }
}
fn sync(shared:&Shared,j:&Job)->Result<()>{
    let mut s=shared.state.lock().unwrap();
    let live=s.jobs.iter_mut().find(|x|x.id==j.id).ok_or_else(||anyhow!("Job disappeared"))?;
    let pausing=live.status==Status::Pausing;
    *live=j.clone();
    if pausing && j.status!=Status::Completed{live.status=Status::Pausing;}
    save(&shared.dir,live)
}
fn safe_name(s:&str)->String{
    let mut n:String=s.chars().map(|c|if c.is_control()||"<>:\"/\\|?*".contains(c){'_'}else{c}).take(150).collect();
    n=n.trim_matches(|c|c==' '||c=='.').to_string();
    if n.is_empty(){n="download".into();}
    let stem=n.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if matches!(stem.as_str(),"CON"|"PRN"|"AUX"|"NUL"|"CONIN$"|"CONOUT$") ||
        ["COM","LPT"].iter().any(|p|stem.strip_prefix(*p).is_some_and(|x|matches!(x,"1"|"2"|"3"|"4"|"5"|"6"|"7"|"8"|"9"|"¹"|"²"|"³"))) {n.insert(0,'_');}
    n
}
fn percent_decode(s:&str)->String{
    let b=s.as_bytes();let mut v=Vec::new();let mut i=0;
    while i<b.len(){
        if b[i]==b'%'&&i+2<b.len(){if let (Some(a),Some(z))=((b[i+1] as char).to_digit(16),(b[i+2] as char).to_digit(16)){v.push((a*16+z) as u8);i+=3;continue;}}
        v.push(b[i]);i+=1;
    }String::from_utf8_lossy(&v).into_owned()
}
fn same_destination(a:&Path,b:&Path)->bool{
    #[cfg(windows)] {a.to_string_lossy().to_lowercase()==b.to_string_lossy().to_lowercase()}
    #[cfg(not(windows))] {a==b}
}
fn unique_name(s:&State,folder:&Path,name:&str,id:&str)->String{
    let path=Path::new(name);let stem=path.file_stem().and_then(|x|x.to_str()).unwrap_or("download");
    let ext=path.extension().and_then(|x|x.to_str()).map(|x|format!(".{x}")).unwrap_or_default();
    for i in 0..10000 {let n=if i==0{name.to_string()}else{format!("{stem} ({i}){ext}")};
        let dest=folder.join(&n);if !dest.exists()&&!s.jobs.iter().any(|j|j.id!=id&&same_destination(&j.destination,&dest)){return n;}}
    format!("download-{id}")
}
fn normal_file(p:&Path)->Result<bool>{
    match fs::symlink_metadata(p){
        Ok(m)=>{
            #[cfg(windows)] {use std::os::windows::fs::MetadataExt;if m.file_attributes()&0x400!=0{bail!("Reparse point rejected: {}",p.display());}}
            if !m.is_file()||m.file_type().is_symlink(){bail!("Unexpected file type: {}",p.display());}Ok(true)
        }Err(e) if e.kind()==std::io::ErrorKind::NotFound=>Ok(false),Err(e)=>Err(e.into())
    }
}
fn ensure_part_dir(j:&Job,create:bool)->Result<bool>{
    if !valid_id(&j.id){bail!("Invalid job identity");}let dir=j.part_dir();
    match fs::symlink_metadata(&dir){
        Ok(m)=>{#[cfg(windows)] {use std::os::windows::fs::MetadataExt;if m.file_attributes()&0x400!=0{bail!("Partial directory is a reparse point");}}
           if !m.is_dir()||m.file_type().is_symlink(){bail!("Invalid partial directory");}
           let marker=dir.join("owner");if !normal_file(&marker)?||fs::read_to_string(marker)?!=j.id{bail!("Partial directory is not owned by this download");}}
        Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{
           if !create{return Ok(false);}fs::create_dir(&dir)?;
           let mut marker=OpenOptions::new().write(true).create_new(true).open(dir.join("owner"))?;
           marker.write_all(j.id.as_bytes())?;marker.sync_all()?;
        }
        Err(e)=>return Err(e.into()),
    }Ok(true)
}
fn part_path(j:&Job,i:usize)->PathBuf{j.part_dir().join(format!("part-{i}"))}
fn part_len(p:&Path)->Result<u64>{if normal_file(p)?{Ok(fs::metadata(p)?.len())}else{Ok(0)}}
fn part_progress(j:&Job)->Result<u64>{
    if !ensure_part_dir(j,false)?{return Ok(0);}
    let n=j.plan.as_ref().map(|p|p.ranges.len().max(1)).unwrap_or(1);
    let mut sum=0u64;for i in 0..n {sum=sum.saturating_add(part_len(&part_path(j,i))?);}Ok(sum)
}
fn clear_parts(j:&Job)->Result<()>{
    if !ensure_part_dir(j,false)?{return Ok(());}
    for i in 0..MAX_CHUNKS {let p=part_path(j,i);if normal_file(&p)?{fs::remove_file(p)?;}}
    for e in fs::read_dir(j.part_dir())? {let p=e?.path();if p.file_name().and_then(|n|n.to_str()).is_some_and(|n|n.starts_with("assembled-"))&&normal_file(&p)?{fs::remove_file(p)?;}}
    Ok(())
}
fn cleanup(j:&Job)->Result<()>{
    if !ensure_part_dir(j,false)?{return Ok(());}
    clear_parts(j)?;
    let dir=j.part_dir();
    let only_owner=fs::read_dir(&dir)?.all(|e|e.is_ok_and(|e|e.file_name()=="owner"));
    if only_owner{fs::remove_file(dir.join("owner"))?;fs::remove_dir(dir)?;}
    Ok(())
}
fn file_hash(p:&Path)->Result<String>{
    if !normal_file(p)?{bail!("File is missing");}
    let mut file=File::open(p)?;let mut hash=Sha256::new();let mut b=vec![0;128*1024];
    loop{let n=file.read(&mut b)?;if n==0{break;}hash.update(&b[..n]);}Ok(format!("{:x}",hash.finalize()))
}
fn running(flag:&AtomicBool)->Result<()> {if flag.load(Ordering::Acquire){bail!("Paused");}Ok(())}
async fn cancelled(flag:&AtomicBool){while !flag.load(Ordering::Acquire){tokio::time::sleep(Duration::from_millis(50)).await;}}
async fn send(req:reqwest::RequestBuilder,flag:&AtomicBool)->Result<reqwest::Response>{
    tokio::select!{r=req.send()=>Ok(r?),_=cancelled(flag)=>Err(anyhow!("Paused"))}
}
fn strong_etag(h:&header::HeaderMap)->Option<String>{
    let s=h.get(header::ETAG)?.to_str().ok()?;
    if s.len()>=2&&s.starts_with('"')&&s.ends_with('"')&&!s[1..s.len()-1].contains('"'){Some(s.to_owned())}else{None}
}
fn content_range(h:&header::HeaderMap)->Option<(u64,u64,u64)>{
    let s=h.get(header::CONTENT_RANGE)?.to_str().ok()?.strip_prefix("bytes ")?;
    let (r,t)=s.split_once('/')?;let (a,b)=r.split_once('-')?;
    let (a,b,t)=(a.parse().ok()?,b.parse().ok()?,t.parse().ok()?);
    if a<=b&&b<t{Some((a,b,t))}else{None}
}
fn identity(r:&reqwest::Response)->Result<()>{
    if r.headers().get(header::CONTENT_ENCODING).is_some_and(|v|v.as_bytes()!=b"identity"){bail!("Unexpected compressed HTTP response");}Ok(())
}
fn suggested_name(h:&header::HeaderMap)->Option<String>{
    let text=h.get(header::CONTENT_DISPOSITION)?.to_str().ok()?;
    let mut basic=None;
    for p in text.split(';').skip(1){
        if let Some((k,v))=p.trim().split_once('='){
            if k.eq_ignore_ascii_case("filename*"){if let Some((charset,rest))=v.split_once('\''){if charset.eq_ignore_ascii_case("utf-8"){if let Some((_,name))=rest.split_once('\''){return Some(safe_name(&percent_decode(name)));}}}}
            if k.eq_ignore_ascii_case("filename"){basic=Some(safe_name(v.trim().trim_matches('"')));}
        }
    }basic
}
fn split_ranges(total:u64,connections:usize)->Vec<Part>{
    if total==0{return Vec::new();}
    // Up to eight rounds of tasks per worker, without creating thousands of
    // file handles or requests for large files. Single-connection mode stays
    // sequential within the validated range.
    let workers=connections.clamp(1,MAX_CONNECTIONS);
    let max=if workers==1{1}else{workers*8};
    let n=(max as u64).min(total.div_ceil(MIN_CHUNK_BYTES)).max(1);
    (0..n).map(|i|{
        let q=total/n;let r=total%n;
        let start=i*q+i.min(r);let len=q+u64::from(i<r);Part{start,end:start+len-1}
    }).collect()
}
fn valid_range_plan(p:&Plan)->bool{
    let Some(total)=p.total else{return false;};
    if total==0||p.etag.is_none()||p.ranges.is_empty()||p.ranges.len()>MAX_CHUNKS{return false;}
    let mut next=0;
    for part in &p.ranges{
        if part.start!=next||part.end<part.start||part.end>=total{return false;}
        next=part.end+1;
    }
    next==total
}
fn same_validated_resource(old:&Plan,new:&Plan)->bool{
    valid_range_plan(old)&&valid_range_plan(new)&&old.url==new.url&&old.etag==new.etag&&old.total==new.total
}
async fn probe(client:&Client,j:&Job,flag:&AtomicBool)->Result<(Plan,Option<String>,Option<reqwest::Response>)>{
    let r=send(client.get(&j.url).header(header::RANGE,"bytes=0-0").header(header::ACCEPT_ENCODING,"identity"),flag).await?;
    identity(&r)?;
    let name=suggested_name(r.headers());
    let url=r.url().to_string();
    if r.status()==StatusCode::PARTIAL_CONTENT {
        let (a,b,total)=content_range(r.headers()).ok_or_else(||anyhow!("Invalid probe Content-Range"))?;
        if a!=0||b!=0||r.content_length().is_some_and(|n|n!=1){bail!("Invalid probe range");}
        let etag=strong_etag(r.headers());
        let ranges=if etag.is_some()&&r.content_length()==Some(1){split_ranges(total,j.connections)}else{Vec::new()};
        return Ok((Plan{url,etag,total:Some(total),ranges},name,None));
    }
    if r.status()==StatusCode::RANGE_NOT_SATISFIABLE && r.headers().get(header::CONTENT_RANGE).and_then(|x|x.to_str().ok())==Some("bytes */0"){
        return Ok((Plan{url,etag:None,total:Some(0),ranges:Vec::new()},name,None));
    }
    if r.status()!=StatusCode::OK{bail!("HTTP probe failed: {}",r.status());}
    Ok((Plan{url,etag:strong_etag(r.headers()),total:r.content_length(),ranges:Vec::new()},name,Some(r)))
}
async fn throttle(shared:&Shared,n:usize,flag:&AtomicBool)->Result<()>{
    // One token bucket for every active file and range. Cancelled tasks
    // leave no future reservations. Bound bursts to at most 50ms or 4MiB.
    loop{
        running(flag)?;
        let wait={
            let mut bucket=shared.rate_clock.lock().unwrap();
            let limit=shared.limit.load(Ordering::Acquire);
            if limit==0{return Ok(());}
            let now=Instant::now();
            let capacity=(limit as f64/20.0).clamp(16384.0,4.0*1024.0*1024.0);
            bucket.tokens=(bucket.tokens+now.duration_since(bucket.last).as_secs_f64()*limit as f64).min(capacity);
            bucket.last=now;
            if bucket.tokens>=n as f64{bucket.tokens-=n as f64;return Ok(());}
            Duration::from_secs_f64(((n as f64-bucket.tokens)/limit as f64).min(0.05))
        };
        tokio::time::sleep(wait.max(Duration::from_millis(1))).await;
    }
}
struct Progress {base:u64,start:Instant}
fn progress(shared:&Shared,id:&str,n:u64,p:&Progress){
    let mut s=shared.state.lock().unwrap();if let Some(j)=s.jobs.iter_mut().find(|x|x.id==id){j.downloaded=j.downloaded.saturating_add(n);j.speed=j.downloaded.saturating_sub(p.base) as f64/p.start.elapsed().as_secs_f64().max(0.2);}
}
fn rewind_progress(shared:&Shared,id:&str,n:u64){
    let mut s=shared.state.lock().unwrap();
    if let Some(j)=s.jobs.iter_mut().find(|x|x.id==id){j.downloaded=j.downloaded.saturating_sub(n);}
}
async fn fetch_range(shared:&Shared,client:&Client,j:&Job,p:&Plan,i:usize,part:&Part,flag:&AtomicBool,rate:&Progress)->Result<()>{
    let path=part_path(j,i);let size=part.end-part.start+1;
    for attempt in 0..5u32{
        running(flag)?;
        let have=part_len(&path)?;
        if have>size{bail!("Invalid partial segment size");}
        if have==size{return Ok(());}
        let start=part.start+have;
        let etag=p.etag.as_ref().ok_or_else(||anyhow!("No range validator"))?;
        let request=client.get(&p.url).header(header::RANGE,format!("bytes={start}-{}",part.end)).header(header::IF_RANGE,etag.as_str()).header(header::ACCEPT_ENCODING,"identity");
        let result:Result<()>=async {
            let r=send(request,flag).await?;
            if r.status()!=StatusCode::PARTIAL_CONTENT||r.url().as_str()!=p.url||content_range(r.headers())!=Some((start,part.end,p.total.unwrap_or(0)))||strong_etag(r.headers()).as_ref()!=Some(etag){
                bail!("Remote range or validator changed; refusing to append");
            }
            identity(&r)?;let remaining=size-have;
            if r.content_length()!=Some(remaining){bail!("Missing or invalid range response length");}
            let mut f=OpenOptions::new().create(true).append(true).open(&path)?;
            let mut received=0u64;let mut stream=r.bytes_stream();
            let transfer:Result<()>=async{
                loop{
                    let next=tokio::select!{x=stream.next()=>x,_=cancelled(flag)=>bail!("Paused")};
                    let Some(chunk)=next else{break;};
                    let chunk=chunk?;
                    if chunk.len() as u64>remaining-received {
                        f.set_len(have)?;rewind_progress(shared,&j.id,received);received=0;
                        bail!("Range response exceeded expected length");
                    }
                    for bytes in chunk.chunks(16*1024){
                        throttle(shared,bytes.len(),flag).await?;
                        f.write_all(bytes)?;received+=bytes.len() as u64;progress(shared,&j.id,bytes.len() as u64,rate);
                    }
                }
                if received!=remaining{bail!("Incomplete range response");}Ok(())
            }.await;
            // Preserve a verified prefix on retry/pause, including a pause
            // during speed limiting. Never trust a fully-sized failed response.
            if transfer.is_err()&&received==remaining{
                f.set_len(have)?;rewind_progress(shared,&j.id,received);
            }
            f.sync_all()?;
            transfer
        }.await;
        match result {Ok(())=>return Ok(()),Err(e)=>{running(flag)?;if attempt==4{return Err(e);}tokio::select!{_=tokio::time::sleep(Duration::from_millis(250u64<<attempt))=>{},_=cancelled(flag)=>bail!("Paused")}}}
    }unreachable!()
}
async fn fetch_whole(shared:&Shared,client:&Client,j:&Job,p:&Plan,flag:&AtomicBool,mut first:Option<reqwest::Response>)->Result<u64>{
    // Consume a 200 probe directly: it already contains the entire file when
    // the origin ignores Range. If interrupted, restart, never append unverified bytes.
    for attempt in 0..5u32 {
        running(flag)?;
        let rate=Progress{base:0,start:Instant::now()};
        let result=fetch_whole_attempt(shared,client,j,p,flag,&rate,first.take()).await;
        match result {
            Ok(n)=>return Ok(n),
            Err(e)=>{
                running(flag)?;
                if attempt==4{return Err(e);}
                tokio::select!{_=tokio::time::sleep(Duration::from_millis(250u64<<attempt))=>{},_=cancelled(flag)=>bail!("Paused")}
            }
        }
    }
    unreachable!()
}
async fn fetch_whole_attempt(shared:&Shared,client:&Client,j:&Job,p:&Plan,flag:&AtomicBool,rate:&Progress,first:Option<reqwest::Response>)->Result<u64>{
    let path=part_path(j,0);let _=normal_file(&path)?;
    let r=match first{Some(r)=>r,None=>send(client.get(&p.url).header(header::ACCEPT_ENCODING,"identity"),flag).await?};
    identity(&r)?;
    if r.status()!=StatusCode::OK||r.url().as_str()!=p.url{bail!("Unexpected sequential response: {}",r.status());}
    if p.etag.is_some()&&strong_etag(r.headers())!=p.etag{bail!("Remote validator changed; retry to re-probe");}
    if let (Some(a),Some(b))=(p.total,r.content_length()){if a!=b{bail!("Remote size changed");}}
    let expected=p.total.or(r.content_length());
    let mut f=OpenOptions::new().create(true).write(true).truncate(true).open(&path)?;
    {let mut s=shared.state.lock().unwrap();if let Some(live)=s.jobs.iter_mut().find(|x|x.id==j.id){live.downloaded=0;live.speed=0.0;}}

    let mut stream=r.bytes_stream();let mut n=0u64;
    loop{
        let next=tokio::select!{x=stream.next()=>x,_=cancelled(flag)=>{f.sync_all()?;bail!("Paused");}};
        let Some(chunk)=next else{break;};let chunk=chunk?;
        n=n.checked_add(chunk.len() as u64).ok_or_else(||anyhow!("Download size overflow"))?;
        if expected.is_some_and(|x|n>x){bail!("Sequential response exceeds expected length");}
        for bytes in chunk.chunks(16*1024){throttle(shared,bytes.len(),flag).await?;f.write_all(bytes)?;progress(shared,&j.id,bytes.len() as u64,rate);}
    }
    f.sync_all()?;if expected.is_some_and(|x|x!=n){bail!("Incomplete response");}Ok(n)
}
async fn download(shared:&Shared,client:&Client,j:&mut Job,flag:&AtomicBool)->Result<()>{
    running(flag)?;let (mut p,name,first)=probe(client,j,flag).await?;running(flag)?;
    // Preserve the exact saved geometry when identity matches, including
    // legacy one-segment-per-worker jobs. Never reinterpret existing bytes.
    if let Some(old)=&j.plan{if same_validated_resource(old,&p){p=old.clone();}}
    if j.plan.is_none(){
        if let Some(name)=name {
            // Reserve the name under the same lock as other workers and add().
            let mut s=shared.state.lock().unwrap();
            j.filename=unique_name(&s,&j.folder,&name,&j.id);j.destination=j.folder.join(&j.filename);
            let live=s.jobs.iter_mut().find(|x|x.id==j.id).ok_or_else(||anyhow!("Job disappeared"))?;
            live.filename=j.filename.clone();live.destination=j.destination.clone();save(&shared.dir,live)?;
        }
    }
    if j.destination.exists(){bail!("Destination already exists; refusing to overwrite");}
    ensure_part_dir(j,true)?;
    // No validator means no safe resume: restart the sequential stream.
    if j.plan.as_ref()!=Some(&p)||p.ranges.is_empty(){clear_parts(j)?;}
    j.publish_hash=None;j.plan=Some(p.clone());j.total=p.total;j.downloaded=part_progress(j)?;j.status=Status::Downloading;j.error=None;sync(shared,j)?;
    let rate=Progress{base:j.downloaded,start:Instant::now()};
    let total=if p.ranges.is_empty(){fetch_whole(shared,client,j,&p,flag,first).await?}else{
        let tasks=p.ranges.iter().enumerate().filter_map(|(i,part)|{
            // Finished chunks need no connection. Retain their persisted files.
            match part_len(&part_path(j,i)){
                Ok(n) if n==part.end-part.start+1=>None,
                Ok(n) if n<part.end-part.start+1=>Some(Ok((i,part))),
                Ok(_)=>Some(Err(anyhow!("Invalid partial chunk size"))),
                Err(e)=>Some(Err(e)),
            }
        }).collect::<Result<Vec<_>>>()?;
        // No per-lane fixed assignment: each finished task immediately frees
        // its connection slot for the next unfinished durable chunk. The
        // bounded stream owns all live tasks until they finish, including pause.
        let stop_queue=AtomicBool::new(false);
        let workers=j.connections.clamp(1,MAX_CONNECTIONS);
        let job=&*j;let plan=&p;let meter=&rate;let stop=&stop_queue;
        let mut tasks=stream::iter(tasks).map(move|(i,part)|async move{
            if stop.load(Ordering::Acquire){return Ok(());}
            let result=fetch_range(shared,client,job,plan,i,part,flag,meter).await;
            if result.is_err(){stop.store(true,Ordering::Release);}
            result
        }).buffer_unordered(workers);
        let mut first_error=None;
        while let Some(result)=tasks.next().await{
            if let Err(e)=result{if first_error.is_none(){first_error=Some(e);}}
        }
        if let Some(e)=first_error{return Err(e);}
        p.total.ok_or_else(||anyhow!("Missing range total"))?
    };
    running(flag)?;
    let mut out=tempfile::Builder::new().prefix("assembled-").tempfile_in(j.part_dir())?;
    let mut hash=Sha256::new();let mut count=0u64;let mut buf=vec![0;128*1024];
    for i in 0..p.ranges.len().max(1){
        let path=part_path(j,i);if !normal_file(&path)?{bail!("Missing segment");}
        let expected=if p.ranges.is_empty(){total}else{p.ranges[i].end-p.ranges[i].start+1};
        if part_len(&path)?!=expected{bail!("Segment has wrong size");}
        let mut f=File::open(path)?;
        loop{running(flag)?;let n=f.read(&mut buf)?;if n==0{break;}out.write_all(&buf[..n])?;hash.update(&buf[..n]);count+=n as u64;}
    }
    if count!=total{bail!("Assembled file has incorrect size");}
    out.as_file().sync_all()?;j.publish_hash=Some(format!("{:x}",hash.finalize()));j.downloaded=total;j.total=Some(total);sync(shared,j)?;
    running(flag)?;
    out.persist_noclobber(&j.destination).map_err(|e|e.error)?;
    j.status=Status::Completed;j.error=None;
    // Persist before removing resumable data. If interrupted, publication hash
    // identifies the already published file on next startup.
    save(&shared.dir,j)?;let _=cleanup(j);Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn ranges_cover_file(){let p=split_ranges(10_000_003,8);assert_eq!(p[0].start,0);assert_eq!(p.last().unwrap().end,10_000_002);for w in p.windows(2){assert_eq!(w[0].end+1,w[1].start);}}
    #[test]fn names_are_safe(){assert_eq!(safe_name("CON.txt"),"_CON.txt");assert_eq!(safe_name("../a:b"),"_a_b");assert_eq!(safe_name("  . "),"download");}
}
