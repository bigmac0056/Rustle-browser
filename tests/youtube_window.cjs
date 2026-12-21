const {test} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const script = name => new vm.Script(fs.readFileSync(__dirname+'/../crates/rustle/assets/youtube-'+name+'.js','utf8'));
const cold = script('cold');
const playerScript = script('window');

function setup() {
  const events = {};
  const video = {paused:true};
  const document = {
    readyState:'complete',hasFocus:()=>false,
    querySelector: () => null,
    querySelectorAll: s => s==='video,audio' ? [video] : []
  };
  const window = {addEventListener:(key,fn)=>events[key]=fn};
  window.top = window;
  const ctx = vm.createContext({window,document,location:{origin:'https://www.youtube.com',pathname:'/watch'}});
  playerScript.runInContext(ctx);
  return {ctx,video,events,event:name=>events[name]({isTrusted:true,target:{}})};
}
test('native fullscreen click, double-click, F and Escape are not intercepted',()=>{
  const {events,ctx} = setup();
  for(const name of ['click','dblclick','keydown']) assert.equal(events[name],undefined);
  ctx.document.fullscreenElement={};
  assert.equal(cold.runInContext(ctx),false);
});
test('video page protects playback, Picture in Picture, camera, drafts and unexpected hosts',()=>{
  const {ctx,video,event}=setup();
  const safe=()=>cold.runInContext(ctx);
  assert.equal(safe(),true);
  video.paused=false; assert.equal(safe(),false);
  video.paused=true; video.srcObject={}; assert.equal(safe(),false);
  video.srcObject=null; video.webkitPresentationMode='picture-in-picture'; assert.equal(safe(),false);
  video.webkitPresentationMode='inline'; assert.equal(safe(),true);
  ctx.location.origin='https://www.youtube.com.example'; assert.equal(safe(),false);
  ctx.location.origin='https://www.youtube.com'; event('input'); assert.equal(safe(),false);
});
