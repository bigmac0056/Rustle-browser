const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const code = fs.readFileSync(__dirname + '/../crates/rustle/assets/pip-return.js','utf8');
function fixture() {
  const video = {isConnected:true, webkitPresentationMode:'inline'};
  const document = {querySelectorAll:()=>[video]};
  // No timers or events, just the same isolated world for each native sample.
  const world = vm.createContext({document,window:{}});
  return {video,document,sample:()=>vm.runInContext(code,world)};
}
test('WebKit PiP transition is observable once without page timers',()=>{
  const f=fixture();
  assert.equal(f.sample(),'idle');
  f.video.webkitPresentationMode='picture-in-picture';
  assert.equal(f.sample(),'pip');
  f.video.webkitPresentationMode='inline';
  assert.equal(f.sample(),'return');
  assert.equal(f.sample(),'idle');
});
test('standard PiP already open and replacement video',()=>{
  const f=fixture();
  f.document.pictureInPictureElement=f.video;
  assert.equal(f.sample(),'pip');
  f.document.pictureInPictureElement={isConnected:true};
  assert.equal(f.sample(),'pip');
  f.document.pictureInPictureElement=null;
  assert.equal(f.sample(),'return');
});
for (const change of ['paused','ended','removed','fullscreen','navigation']) {
  test('ignore '+change,()=>{
    const f=fixture();
    f.document.pictureInPictureElement=f.video;
    assert.equal(f.sample(),'pip');
    f.document.pictureInPictureElement=null;
    if(change==='navigation') return assert.equal(fixture().sample(),'idle');
    if(change==='removed') f.video.isConnected=false;
    else if(change==='fullscreen') f.video.webkitPresentationMode='fullscreen';
    else f.video[change]=true;
    assert.equal(f.sample(),'dismiss');
  });
}
