const {test} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const script = name => new vm.Script(fs.readFileSync(__dirname+'/../crates/rustle/assets/youtube-'+name+'.js','utf8'));
const cold = script('cold');
const playerScript = script('window');

function setup() {
  const events = {};
  const styles = () => {
    const values = new Map();
    return {
      getPropertyValue: key => values.get(key)?.[0] || '',
      getPropertyPriority: key => values.get(key)?.[1] || '',
      setProperty: (key,v,p) => values.set(key,[v,p])
    };
  };
  const video = {style:styles(), paused:true};
  let open=false;
  const player = {
    isConnected:true,style:styles(),hasAttribute:()=>false,setAttribute(){},removeAttribute(){},
    querySelector: s => s.startsWith('video') ? video : null,
    showPopover(){open=true},hidePopover(){open=false},matches:()=>open,
    addEventListener(){},removeEventListener(){}
  };
  const document = {
    readyState:'complete',hasFocus:()=>false,documentElement:{style:styles()},
    querySelector: s => s==='#movie_player' ? player : open,
    querySelectorAll: s => s==='video,audio' ? [video] : []
  };
  const window = {addEventListener:(key,fn)=>events[key]=fn,dispatchEvent(){}};
  window.top = window;
  const ctx = vm.createContext({window,document,location:{origin:'https://www.youtube.com',pathname:'/watch'},
    MutationObserver:class {observe(){} disconnect(){}}, Event:class {}});
  playerScript.runInContext(ctx);
  function event(name,extra={}) {
    let consumed=false;
    events[name]({isTrusted:true,preventDefault(){consumed=true},stopImmediatePropagation(){},
      target:{closest:s=>s.includes('fullscreen'),matches:()=>true},...extra});
    return consumed;
  }
  return {ctx,player,video,event,open:()=>open};
}
test('player uses window, restores styles and leaves modified clicks to the site',()=>{
  const {ctx,player,event,open} = setup();
  player.style.setProperty('width','620px','');
  assert.equal(event('click',{shiftKey:true}),false);
  assert.equal(event('click'),true);
  assert.equal(open(),true);
  assert.equal(player.style.getPropertyValue('width'),'100vw');
  assert.equal(cold.runInContext(ctx),false);
  event('keydown',{key:'Escape'});
  assert.equal(open(),false);
  assert.equal(player.style.getPropertyValue('width'),'620px');
  event('keydown',{code:'KeyF'});
  assert.equal(open(),true);
  event('yt-navigate-start');
  assert.equal(open(),false);
  event('dblclick');
  assert.equal(open(),true);
  event('pagehide');
  assert.equal(open(),false);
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
