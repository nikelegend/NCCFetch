const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const path = require('node:path');
const source = fs.readFileSync(path.join(__dirname,'..','extension','background.js'),'utf8');

function sandbox({accepted=true,autoCapture=true,search={state:'in_progress',paused:true,danger:'safe'},cancelError=false,holdNative=false,nativeError=null,nativeReply=null,afterCancel={state:'interrupted',danger:'safe'}}={}){
  const calls=[], events={}, storage={language:'en',autoCapture}, native=[]; let cancelled=false, lateReply;
  const event=name=>({addListener:fn=>{events[name]=fn;}});
  const chrome={
    runtime:{id:'test-extension',lastError:undefined,
      onInstalled:event('installed'),onStartup:event('startup'),onMessage:event('message'),
      sendNativeMessage:(host,arg,cb)=>{calls.push('send');native.push({host,arg});if(holdNative){lateReply=cb;return;} if(nativeError)chrome.runtime.lastError={message:nativeError};cb(nativeReply||{ok:accepted});chrome.runtime.lastError=undefined;}},
    storage:{local:{get:async keys=>typeof keys==='string'?{[keys]:storage[keys]}:{...storage},
      set:async obj=>Object.assign(storage,obj)},onChanged:event('storage')},
    contextMenus:{removeAll:cb=>cb(),create:()=>{},onClicked:event('menu')},
    action:{setBadgeText:()=>{},setBadgeBackgroundColor:()=>{}},
    downloads:{onCreated:event('created'),
      pause:(id,cb)=>{calls.push('pause');cb();},
      search:(query,cb)=>{calls.push('search');cb([cancelled?afterCancel:search]);},
      cancel:(id,cb)=>{calls.push('cancel');cancelled=true;if(cancelError)chrome.runtime.lastError={message:'cannot cancel'};cb();chrome.runtime.lastError=undefined;},
      resume:(id,cb)=>{calls.push('resume');cb();}}
  };
  vm.runInNewContext(source,{chrome,URL,Set,Promise,setTimeout:(fn,ms)=>{assert.equal(ms,12000);return setTimeout(fn,10)},clearTimeout});
  return {calls,events,storage,native,late:(result)=>lateReply(result)};
}
const safe={id:7,incognito:false,danger:'safe',state:'in_progress',paused:false,url:'https://example.invalid/file.bin'};
test('cancel only after native GUI receipt',async()=>{
  const h=sandbox();
  await h.events.created(safe);
  assert.deepEqual(h.calls,['pause','search','send','cancel','search']);
  assert.equal(h.native[0].host,'com.ncclabs.nccfetch');
  assert.deepEqual(Object.keys(h.native[0].arg).sort(),['type','url']);
  assert.equal(h.storage.lastStatus,'accepted');
});
test('explicit rejected handoff resumes original',async()=>{
  const h=sandbox({accepted:false});
  await h.events.created(safe);
  assert.deepEqual(h.calls,['pause','search','send','resume']);
  assert.equal(h.storage.lastStatus,'rejected');
});
test('capture off, incognito and credential-bearing URLs do not intercept',async()=>{
  for(const item of [{...safe,incognito:true},{...safe,url:'https://user:pass@example.invalid/a'},{...safe,danger:'dangerous_file'}]){
    const h=sandbox();await h.events.created(item);assert.deepEqual(h.calls,[]);
  }
  const off=sandbox({autoCapture:false});await off.events.created(safe);assert.deepEqual(off.calls,[]);
});
test('download already completed after pausing is not sent',async()=>{
  const h=sandbox({search:{state:'complete',paused:false,danger:'safe'}});
  await h.events.created(safe);assert.deepEqual(h.calls,['pause','search','resume']);
});
test('failed browser cancellation warns without automatically creating a second active transfer',async()=>{
  const h=sandbox({cancelError:true});
  await h.events.created(safe);
  assert.deepEqual(h.calls,['pause','search','send','cancel']);
  assert.equal(h.storage.lastStatus,'cancelFailed');
});
test('tiny download completed during cancellation is flagged without deletion',async()=>{
  const h=sandbox({afterCancel:{state:'complete',danger:'safe'}});
  await h.events.created(safe);
  assert.deepEqual(h.calls,['pause','search','send','cancel','search']);
  assert.equal(h.storage.lastStatus,'cancelFailed');
});

test('hung native callback resumes original, warns, and never cancels on late ACK',async()=>{
 const h=sandbox({holdNative:true});
 await h.events.created(safe);
 assert.deepEqual(h.calls,['pause','search','send','resume']);
 assert.equal(h.storage.lastStatus,'uncertain');
 h.late({ok:true});
 await Promise.resolve();
 assert.deepEqual(h.calls,['pause','search','send','resume']);
 assert.equal(h.storage.lastStatus,'uncertain');
});
test('host-declared timeout and lost transport ACK are uncertain; known absent host rejected',async()=>{
 for(const [opts,expected] of [
  [{nativeReply:{ok:false,error:'NCCFetch did not confirm the download. Continue in the browser.'}},'uncertain'],
  [{nativeError:'Native host has exited'},'uncertain'],
  [{nativeError:'Specified native messaging host not found.'},'rejected']
 ]){
  const h=sandbox(opts);await h.events.created(safe);
  assert.deepEqual(h.calls,['pause','search','send','resume']);
  assert.equal(h.storage.lastStatus,expected);
 }
});
test('manual and context menu handoff are bounded; late reply ignored',async()=>{
 const h=sandbox({holdNative:true});let replies=[];
 assert.equal(h.events.message({type:'manualDownload',url:safe.url},{id:'test-extension'},x=>replies.push(x)),true);
 await new Promise(r=>setTimeout(r,30));
 assert.equal(replies.length,1);assert.equal(replies[0].ok,false);assert.equal(replies[0].status,'uncertain');
 h.late({ok:true});await Promise.resolve();assert.equal(replies.length,1);
 const c=sandbox({holdNative:true});
 await c.events.menu({menuItemId:'nccfetch-send',linkUrl:safe.url},{incognito:false});
 assert.equal(c.storage.lastStatus,'uncertain');
 c.late({ok:true});await Promise.resolve();assert.equal(c.storage.lastStatus,'uncertain');
});
test('popup timeout fallback clears busy state and ignores late application reply',async()=>{
 const popup=fs.readFileSync(path.join(__dirname,'..','extension','popup.js'),'utf8');
 const elements=new Map();
 const el=id=>{if(!elements.has(id))elements.set(id,{handlers:{},dataset:{},addEventListener(name,fn){this.handlers[name]=fn}});return elements.get(id)};
 let late;
 const chrome={runtime:{sendMessage:()=>new Promise(resolve=>{late=resolve})},storage:{local:{get:async()=>({}),set:async()=>{}},onChanged:{addListener(){}}}};
 vm.runInNewContext(popup,{chrome,document:{getElementById:el,documentElement:{}},URL,Promise,setTimeout:(fn,ms)=>{assert.equal(ms,15000);return setTimeout(fn,10)},clearTimeout});
 await Promise.resolve();
 el('url').value=safe.url;
 await el('form').handlers.submit({preventDefault(){}});
 assert.equal(el('send').disabled,false);assert.equal(el('status').dataset.error,'true');assert.match(el('status').textContent,/NCCFetch/);
 assert.equal(el('url').value,safe.url);
 late({ok:true,status:'accepted'});await Promise.resolve();assert.equal(el('url').value,safe.url);
});
