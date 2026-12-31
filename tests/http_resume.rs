//! Deterministic local HTTP fixture: no external files or services.
use nccfetch::engine::{DownloadManager, Priority, Status};
use sha2::{Digest, Sha256};
use std::{fs, io::{Read, Write}, net::{Shutdown, TcpListener, TcpStream}, path::Path, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, thread, time::{Duration, Instant}};

#[derive(Clone, Copy)]
enum Behavior { Ranges, IgnoreRanges, IgnoreRangesDropFirst, MalformedRange, UnevenRanges, DropRangeFirst }
struct Server { url: String, stop: Arc<AtomicBool>, changed: Arc<AtomicBool>, dropped: Arc<AtomicBool>, starts: Arc<Mutex<Vec<(u64,u64)>>>, worker: Option<thread::JoinHandle<()>>, payload: Arc<Vec<u8>>, alternate: Arc<Vec<u8>> }
impl Server {
    fn new(size:usize, behavior:Behavior, throttle: bool)->Self {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address=listener.local_addr().unwrap();
        let stop=Arc::new(AtomicBool::new(false));let changed=Arc::new(AtomicBool::new(false));let starts=Arc::new(Mutex::new(Vec::new()));
        let dropped=Arc::new(AtomicBool::new(false));let payload=Arc::new((0..size).map(|i|((i*37+17)%251) as u8).collect::<Vec<_>>());
        let alternate=Arc::new(payload.iter().map(|v|v^0x55).collect::<Vec<_>>());
        let (st,ch,sr,p,a,d)=(stop.clone(),changed.clone(),starts.clone(),payload.clone(),alternate.clone(),dropped.clone());
        let worker=thread::spawn(move||{while !st.load(Ordering::Relaxed) {
            match listener.accept() { Ok((socket,_))=>{let (c,s,p,a,d)=(ch.clone(),sr.clone(),p.clone(),a.clone(),d.clone());thread::spawn(move||{if let Err(e)=serve(socket,behavior,throttle,c,s,p,a,d){eprintln!("fixture connection: {e}");}});}, Err(e) if e.kind()==std::io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(3)),Err(_)=>break }
        }});
        Self{url:format!("http://{address}/fixture.bin"),stop,changed,dropped,starts,worker:Some(worker),payload,alternate}
    }
}
impl Drop for Server {fn drop(&mut self){self.stop.store(true, Ordering::Relaxed);if let Some(j)=self.worker.take(){let _=j.join();}}}

fn serve(mut socket:TcpStream, behavior:Behavior, throttle:bool, changed:Arc<AtomicBool>, starts:Arc<Mutex<Vec<(u64,u64)>>>, payload:Arc<Vec<u8>>, alternate:Arc<Vec<u8>>,dropped:Arc<AtomicBool>)->std::io::Result<()> {
    // Winsock accepts may inherit the listener's nonblocking mode. The fixture's synchronous read/write expects a blocking socket.
    socket.set_nonblocking(false)?;
    socket.set_nodelay(true)?;socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut headers=Vec::new();let mut chunk=[0u8;1024];
    loop {let n=socket.read(&mut chunk)?;if n==0{return Ok(())} headers.extend_from_slice(&chunk[..n]);if headers.windows(4).any(|w|w==b"\r\n\r\n"){break} if headers.len()>65536{return Ok(())}}
    let request=String::from_utf8_lossy(&headers);
    let mut lines=request.lines();let method=lines.next().unwrap_or("").split_whitespace().next().unwrap_or("");
    let mut range=None;let mut if_range=None;
    for line in lines {if let Some((key,value))=line.split_once(':'){let k=key.to_ascii_lowercase();if k=="range"{range=Some(value.trim().to_owned())}if k=="if-range"{if_range=Some(value.trim().to_owned())}}}
    let version=changed.load(Ordering::Relaxed);let data=if version {alternate}else{payload};let etag=if version {"\"fixture-v2\""}else{"\"fixture-v1\""};let total=data.len();
    let accepts=!matches!(behavior,Behavior::IgnoreRanges|Behavior::IgnoreRangesDropFirst);
    let mut start=0usize;let mut end=total-1;let mut partial=false;
    if method!="HEAD"&&accepts&&if_range.as_deref().map(|x|x==etag).unwrap_or(true){
        if let Some(spec)=range.as_deref().and_then(|x|x.strip_prefix("bytes=")){
            if let Some((a,b))=spec.split_once('-'){if let Ok(n)=a.parse::<usize>(){if n<total {start=n;end=b.parse::<usize>().unwrap_or(total-1).min(total-1);partial=end>=start;}}}
        }
    }
    let (status,content_range)=if partial{
        starts.lock().unwrap().push((start as u64,end as u64));
        let bogus=matches!(behavior,Behavior::MalformedRange)&&!(start==0&&end==0);
        ("206 Partial Content",format!("Content-Range: bytes {}-{}/{}\r\n",if bogus{start+1}else{start},end,total))
    }else{start=0;end=total-1;("200 OK",String::new())};
    let len=end-start+1;
    write!(socket,"HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nETag: {etag}\r\nAccept-Ranges: {}\r\n{content_range}\r\n",if accepts{"bytes"}else{"none"})?;
    if method=="HEAD"{return Ok(())}
    // The first range stays blocked until a different worker starts a third
    // range. A fixed two-lane assignment cannot release this barrier.
    if matches!(behavior,Behavior::UnevenRanges)&&partial&&start==0&&end>0{
        let began=Instant::now();
        while starts.lock().unwrap().iter().filter(|(a,b)|*b>*a).map(|(a,_)|*a).collect::<std::collections::HashSet<_>>().len()<3{
            if began.elapsed()>Duration::from_secs(8){return Err(std::io::Error::new(std::io::ErrorKind::TimedOut,"worker was not replenished"));}
            thread::sleep(Duration::from_millis(10));
        }
        dropped.store(true,Ordering::Release); // barrier was released
    }
    let interrupt=matches!(behavior,Behavior::IgnoreRangesDropFirst)||(matches!(behavior,Behavior::DropRangeFirst)&&partial&&start==0&&end>0);
    let body_end=if interrupt&&!dropped.swap(true,Ordering::AcqRel){start+len/2}else{end+1};
    // Pace even the fast path on Windows so the fixture does not close while
    // its send buffer is still full. Retain deliberate truncation only above.
    for part in data[start..body_end].chunks(8192){
        socket.write_all(part)?;
        if len>1 {thread::sleep(Duration::from_millis(if throttle{9}else{1}));}
    }
    socket.flush()?;
    socket.shutdown(Shutdown::Write)?;
    // Graceful half-close: wait for the client to finish reading before drop.
    // A canceled range/probe may close immediately; either case is expected.
    let mut scratch=[0u8;1024];
    while matches!(socket.read(&mut scratch),Ok(n) if n>0){}
    Ok(())
}
fn wait_until(m:&DownloadManager,id:&str,timeout:Duration,predicate:impl Fn(&nccfetch::engine::DownloadSnapshot)->bool)->nccfetch::engine::DownloadSnapshot {
    let began=Instant::now();loop {if let Some(d)=m.items().into_iter().find(|x|x.id==id){if predicate(&d){return d}if began.elapsed()>timeout{panic!("timeout: status={:?}, downloaded={}, error={:?}",d.status,d.downloaded,d.error)}}else if began.elapsed()>timeout{panic!("job not found")}thread::sleep(Duration::from_millis(25));}
}
fn finished(m:&DownloadManager,id:&str)->nccfetch::engine::DownloadSnapshot{wait_until(m,id,Duration::from_secs(25),|d|d.status==Status::Completed||d.status==Status::Failed)}
fn checksum(path:&Path)->Vec<u8>{Sha256::digest(fs::read(path).unwrap()).to_vec()}
#[test]
fn segmented_pause_reopen_resume_exact_bytes() {
    let server=Server::new(8*1024*1024,Behavior::Ranges,true);
    let tmp=tempfile::tempdir().unwrap();let state=tmp.path().join("state");let dest=tmp.path().join("downloads");fs::create_dir_all(&dest).unwrap();
    let manager=DownloadManager::new(state.clone()).unwrap();let id=manager.add(server.url.clone(),dest.clone(),4).unwrap();
    wait_until(&manager,&id,Duration::from_secs(15),|d|d.downloaded>=128*1024||d.status==Status::Failed);
    manager.pause(&id).unwrap();let paused=wait_until(&manager,&id,Duration::from_secs(15),|d|d.status==Status::Paused);
    assert!(paused.downloaded>0 && paused.downloaded<server.payload.len() as u64,"stored partial should be meaningful");
    manager.shutdown();drop(manager);
    let before=server.starts.lock().unwrap().len();
    let manager=DownloadManager::new(state).unwrap();
    let recovered=wait_until(&manager,&id,Duration::from_secs(5),|d|d.status==Status::Paused);
    assert!(recovered.downloaded>0,"restart lost durable partials");
    manager.resume(&id).unwrap();let completed=finished(&manager,&id);
    assert_eq!(completed.status,Status::Completed,"{:?}",completed.error);
    assert_eq!(checksum(&completed.destination),Sha256::digest(server.payload.as_slice()).to_vec());
    let starts=server.starts.lock().unwrap();
    assert!(starts[before..].iter().any(|(a,b)|*a>0&&*b>*a), "expected resumed parallel range offsets");
    manager.shutdown();
}
#[test]
fn range_ignored_falls_back_to_safe_single_stream() {
    let server=Server::new(256*1024,Behavior::IgnoreRanges,false);
    let tmp=tempfile::tempdir().unwrap();let folder=tmp.path().join("files");fs::create_dir_all(&folder).unwrap();
    let manager=DownloadManager::new(tmp.path().join("state")).unwrap();
    let id=manager.add(server.url.clone(),folder,8).unwrap();let complete=finished(&manager,&id);
    assert_eq!(complete.status,Status::Completed,"{:?}",complete.error);assert_eq!(checksum(&complete.destination),Sha256::digest(server.payload.as_slice()).to_vec());
    manager.shutdown();
}
#[test]
fn changed_resource_never_mixes_old_and_new_bytes() {
    let server=Server::new(4*1024*1024,Behavior::Ranges,true);
    let tmp=tempfile::tempdir().unwrap();let folder=tmp.path().join("files");fs::create_dir_all(&folder).unwrap();let manager=DownloadManager::new(tmp.path().join("state")).unwrap();
    let id=manager.add(server.url.clone(),folder,4).unwrap();
    wait_until(&manager,&id,Duration::from_secs(15),|d|d.downloaded>=128*1024||d.status==Status::Failed);manager.pause(&id).unwrap();
    wait_until(&manager,&id,Duration::from_secs(15),|d|d.status==Status::Paused);
    server.changed.store(true,Ordering::Relaxed);
    if manager.resume(&id).is_ok(){let done=finished(&manager,&id);if done.status==Status::Completed{assert_eq!(checksum(&done.destination),Sha256::digest(server.alternate.as_slice()).to_vec());}else{assert!(!done.destination.is_file(),"unsafe final file after failure")}}
    manager.shutdown();
}
#[test]
fn invalid_content_range_never_publishes_corrupt_file() {
    let server=Server::new(256*1024,Behavior::MalformedRange,false);
    let tmp=tempfile::tempdir().unwrap();let folder=tmp.path().join("files");fs::create_dir_all(&folder).unwrap();let manager=DownloadManager::new(tmp.path().join("state")).unwrap();
    let id=manager.add(server.url.clone(),folder,4).unwrap();let done=finished(&manager,&id);
    assert_eq!(done.status,Status::Failed,"malformed 206 must fail closed");
    assert!(!done.destination.is_file());
    manager.shutdown();
}


#[test]
fn interrupted_non_range_stream_restarts_without_mixed_bytes() {
    let server=Server::new(512*1024,Behavior::IgnoreRangesDropFirst,false);
    let tmp=tempfile::tempdir().unwrap();let folder=tmp.path().join("files");fs::create_dir_all(&folder).unwrap();
    let manager=DownloadManager::new(tmp.path().join("state")).unwrap();
    let id=manager.add(server.url.clone(),folder,8).unwrap();let complete=finished(&manager,&id);
    assert!(server.dropped.load(Ordering::Acquire),"fixture must interrupt the first stream");
    assert_eq!(complete.status,Status::Completed,"{:?}",complete.error);
    assert_eq!(complete.downloaded,server.payload.len() as u64);
    assert_eq!(checksum(&complete.destination),Sha256::digest(server.payload.as_slice()).to_vec());
    manager.shutdown();
}

#[test]
fn non_range_fixture_returns_complete_http_body() {
    let server=Server::new(256*1024,Behavior::IgnoreRanges,false);
    let address=server.url.trim_start_matches("http://").split('/').next().unwrap();
    for request in [
        format!("GET /fixture.bin HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nRange: bytes=0-0\r\n\r\n"),
        format!("GET /fixture.bin HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"),
    ] {
        let mut client=TcpStream::connect(address).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        client.write_all(request.as_bytes()).unwrap();
        let mut response=Vec::new();
        client.read_to_end(&mut response).unwrap();
        let split=response.windows(4).position(|w|w==b"\r\n\r\n").unwrap();
        let header=String::from_utf8_lossy(&response[..split]);
        assert!(header.starts_with("HTTP/1.1 200 OK"));
        assert!(header.contains(&format!("Content-Length: {}",server.payload.len())));
        assert_eq!(&response[split+4..],server.payload.as_slice(),"loopback fixture must send complete exact bytes");
    }
}

#[test]
fn faster_worker_replenishes_before_slow_range_completes() {
    let server=Server::new(4*1024*1024,Behavior::UnevenRanges,false);
    let tmp=tempfile::tempdir().unwrap();let folder=tmp.path().join("files");
    let manager=DownloadManager::new(tmp.path().join("state")).unwrap();
    let id=manager.add(server.url.clone(),folder,2).unwrap();
    let done=finished(&manager,&id);
    assert_eq!(done.status,Status::Completed,"{:?}",done.error);
    assert!(server.dropped.load(Ordering::Acquire),"a free lane must start a new range before the initial blocked range completes");
    assert_eq!(done.segments,2,"UI segment count remains connection count");
    assert_eq!(checksum(&done.destination),Sha256::digest(server.payload.as_slice()).to_vec());
    manager.shutdown();
}

#[test]
fn interrupted_range_retries_from_its_durable_prefix() {
    let server=Server::new(4*1024*1024,Behavior::DropRangeFirst,false);
    let tmp=tempfile::tempdir().unwrap();let folder=tmp.path().join("files");
    let manager=DownloadManager::new(tmp.path().join("state")).unwrap();
    let id=manager.add(server.url.clone(),folder,2).unwrap();
    let done=finished(&manager,&id);
    assert!(server.dropped.load(Ordering::Acquire),"fixture must interrupt a range");
    assert_eq!(done.status,Status::Completed,"{:?}",done.error);
    let starts=server.starts.lock().unwrap();
    assert!(starts.iter().any(|(a,b)|*a>0&&*a<1024*1024&&*b==1024*1024-1),"retry must request a nonzero offset within interrupted chunk; got {:?}",*starts);
    assert_eq!(checksum(&done.destination),Sha256::digest(server.payload.as_slice()).to_vec());
    assert_eq!(done.downloaded,server.payload.len() as u64);
    manager.shutdown();
}

#[test]
fn legacy_fixed_ranges_resume_without_reinterpreting_partial_files() {
    let size=4*1024*1024usize;
    let server=Server::new(size,Behavior::Ranges,false);
    let tmp=tempfile::tempdir().unwrap();
    let state=tmp.path().join("state");let folder=tmp.path().join("files");
    fs::create_dir_all(&state).unwrap();fs::create_dir_all(&folder).unwrap();
    let folder=fs::canonicalize(folder).unwrap();
    let id=uuid::Uuid::new_v4().to_string();let part_dir=folder.join(format!(".nccfetch-{id}"));
    fs::create_dir(&part_dir).unwrap();fs::write(part_dir.join("owner"),id.as_bytes()).unwrap();
    let prefix=128*1024usize;let half=size/2;
    fs::write(part_dir.join("part-0"),&server.payload[..prefix]).unwrap();
    fs::write(part_dir.join("part-1"),&server.payload[half..]).unwrap();
    let old=serde_json::json!({
        "id":id,"url":server.url,"folder":folder,"filename":"fixture.bin","destination":folder.join("fixture.bin"),
        "status":"Paused","connections":2,"downloaded":half+prefix,"total":size,
        "error":null,"publish_hash":null,
        "plan":{"url":server.url,"etag":"\"fixture-v1\"","total":size,
                "ranges":[{"start":0,"end":half-1},{"start":half,"end":size-1}]}
    });
    fs::write(state.join(format!("{id}.json")),serde_json::to_vec(&old).unwrap()).unwrap();
    let manager=DownloadManager::new(state).unwrap();
    let recovered=wait_until(&manager,&id,Duration::from_secs(5),|d|d.status==Status::Paused);
    assert_eq!(recovered.downloaded,(half+prefix) as u64);
    manager.resume(&id).unwrap();let done=finished(&manager,&id);
    assert_eq!(done.status,Status::Completed,"{:?}",done.error);
    assert_eq!(checksum(&done.destination),Sha256::digest(server.payload.as_slice()).to_vec());
    let starts=server.starts.lock().unwrap();
    assert_eq!(starts.as_slice(),&[(0,0),(prefix as u64,(half-1) as u64)],"old chunk geometry must be preserved; completed second range must not be re-requested");
    manager.shutdown();
}

#[test]
fn concurrent_file_slots_and_pending_queue_are_bounded() {
    let server=Server::new(4*1024*1024,Behavior::Ranges,true);
    let tmp=tempfile::tempdir().unwrap();let folder=tmp.path().join("files");
    let manager=DownloadManager::new(tmp.path().join("state")).unwrap();
    manager.set_max_concurrent(2);
    let a=manager.add(server.url.clone(),folder.clone(),2).unwrap();
    let b=manager.add(server.url.clone(),folder.clone(),2).unwrap();
    let c=manager.add(server.url.clone(),folder,2).unwrap();
    let began=Instant::now();
    loop{
        let items=manager.items();
        let state=|id:&str|items.iter().find(|d|d.id==id).unwrap().status;
        if matches!(state(&a),Status::Downloading)&&matches!(state(&b),Status::Downloading){
            assert_eq!(state(&c),Status::Queued);break;
        }
        assert!(began.elapsed()<Duration::from_secs(10),"expected two active file transfers");
        thread::sleep(Duration::from_millis(20));
    }
    manager.set_max_concurrent(1); // no interruption of active files
    for id in [&a,&b,&c]{
        let done=finished(&manager,id);
        assert_eq!(done.status,Status::Completed,"{:?}",done.error);
        assert_eq!(checksum(&done.destination),Sha256::digest(server.payload.as_slice()).to_vec());
    }
    let items=manager.items();
    assert_ne!(items[0].destination,items[1].destination);
    assert_ne!(items[1].destination,items[2].destination);
    manager.shutdown();
}

#[test]
fn future_schedule_survives_reopen_and_priority_selects_next_job() {
    let server=Server::new(2*1024*1024,Behavior::Ranges,true);
    let tmp=tempfile::tempdir().unwrap();let state=tmp.path().join("state");let folder=tmp.path().join("files");
    let manager=DownloadManager::new(state.clone()).unwrap();
    let later=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()+60;
    let low=manager.add_with_options(server.url.clone(),folder.clone(),1,Priority::Low,Some(later)).unwrap();
    let high=manager.add_with_options(server.url.clone(),folder,1,Priority::High,Some(later)).unwrap();
    thread::sleep(Duration::from_millis(150));
    assert!(server.starts.lock().unwrap().is_empty(),"future start triggered early");
    manager.shutdown();drop(manager);
    let manager=DownloadManager::new(state).unwrap();
    let low_item=manager.items().into_iter().find(|d|d.id==low).unwrap();
    assert_eq!((low_item.status,low_item.priority,low_item.start_at_unix),(Status::Queued,Priority::Low,Some(later)));
    let soon=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()+3;
    manager.set_start_at(&low,Some(soon)).unwrap();manager.set_start_at(&high,Some(soon)).unwrap();
    wait_until(&manager,&high,Duration::from_secs(12),|d|d.status==Status::Downloading);
    assert_eq!(manager.items().into_iter().find(|d|d.id==low).unwrap().status,Status::Queued);
    for id in [&high,&low]{let done=finished(&manager,id);assert_eq!(done.status,Status::Completed,"{:?}",done.error);}
    manager.shutdown();
}

#[test]
fn aggregate_bandwidth_cap_is_shared_across_files() {
    let server=Server::new(128*1024,Behavior::Ranges,false);
    let tmp=tempfile::tempdir().unwrap();let folder=tmp.path().join("files");
    let manager=DownloadManager::new(tmp.path().join("state")).unwrap();
    manager.set_max_concurrent(2);manager.set_speed_limit(Some(128));
    let began=Instant::now();
    let a=manager.add(server.url.clone(),folder.clone(),1).unwrap();
    let b=manager.add(server.url.clone(),folder,1).unwrap();
    for id in [&a,&b]{let done=finished(&manager,id);assert_eq!(done.status,Status::Completed,"{:?}",done.error);}
    assert!(began.elapsed()>=Duration::from_millis(1800),"aggregate cap was bypassed: {:?}",began.elapsed());
    manager.shutdown();
}
