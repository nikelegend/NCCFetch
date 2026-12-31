const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const path = require('node:path');
const source = fs.readFileSync(path.join(__dirname,'..','extension','background.js'),'utf8');

function sandbox({accepted=true,autoCapture=true,search={state:'in_progress',paused:true,danger:'safe'},cancelError=false,afterCancel={state:'interrupted',danger:'safe'}}={}){
  const calls=[], events={}, storage={language:'en',autoCapture}, native=[]; let cancelled=false;
  const event=name=>({addListener:fn=>{events[name]=fn;}});
  const chrome={
    runtime:{id:'test-extension',lastError:undefined,
      onInstalled:event('installed'),onStartup:event('startup'),onMessage:event('message'),
      sendNativeMessage:(host,arg,cb)=>{calls.push('send');native.push({host,arg});cb({ok:accepted});}},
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
  vm.runInNewContext(source,{chrome,URL,Set,Promise});
  return {calls,events,storage,native};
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
test('rejected or timed out handoff resumes original',async()=>{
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
