const test=require('node:test');
const assert=require('node:assert/strict');
const vm=require('node:vm');
const access=require('node:fs').readFileSync('crates/rustle/assets/access.js','utf8');
function setup(){
  const prompts=[],alerts=[],answers=[];
  let calls=0;
  const geo={getCurrentPosition(ok,fail){calls++;fail({code:1})},watchPosition(ok){calls++;ok('fixture');return 7}};
  const media={async getUserMedia(){throw Object.assign(Error(),{name:'NotAllowedError'})}};
  const Notification={requestPermission:async()=>'denied'};
  const window={isSecureContext:true,alert:s=>alerts.push(s),confirm:s=>{prompts.push(s);return answers.shift()},Notification};
  window.top=window;
  vm.runInNewContext(access,{window,Notification,navigator:{geolocation:geo,mediaDevices:media},location:{host:'qa.example'},queueMicrotask});
  return {geo,media,prompts,answers,alerts,Notification,calls:()=>calls};
}
test('Location rejects without invoking device, asks again and respects OS denial',async()=>{
  const f=setup();
  f.answers.push(false,true,true);
  const errors=[];
  f.geo.getCurrentPosition(assert.fail,e=>errors.push(e.code));
  await Promise.resolve();
  assert.equal(f.calls(),0);
  f.geo.getCurrentPosition(assert.fail,e=>errors.push(e.code));
  assert.deepEqual(errors,[1,1]);
  assert.match(f.alerts[0],/Службы геолокации/);
  assert.equal(f.geo.watchPosition(v=>assert.equal(v,'fixture')),7);
  assert.equal(f.prompts.length,3);
  assert.ok(f.prompts.every(s=>s.includes('qa.example')));
});
test('Media and Notifications preserve rejection and explain restrictions',async()=>{
  const f=setup();
  await assert.rejects(f.media.getUserMedia({video:true}),{name:'NotAllowedError'});
  assert.match(f.alerts[0],/Камера/);
  assert.equal(await f.Notification.requestPermission(),'denied');
  assert.match(f.alerts[1],/уведомления/);
});
