'use strict';
const {test} = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const script = require('node:fs').readFileSync(
  require('node:path').join(__dirname, '../crates/rustle/assets/metadata.js'), 'utf8');

// Exercise candidate selection and limits. Native image decoding runs in WebKit.
async function inspect(links, type, bytes) {
  const requests = [];
  const images = [];
  const document = {
    readyState: 'complete', title: 'Test',
    querySelectorAll: () => links.map(href=>({href})),
    createElement: () => ({
      getContext: () => ({drawImage(){}}),
      toDataURL: () => 'data:image/png;base64,TEST'
    })
  };
  const context = vm.createContext({
    window: {}, document, location: new URL('https://example.test/'),
    URL, btoa, AbortController, setTimeout, clearTimeout,
    Image: class {
      naturalWidth = 16;
      naturalHeight = 16;
      async decode() { images.push(this.src); }
    },
    fetch: async (url, options) => {
      requests.push([url, options.mode, options.redirect]);
      return new Response(bytes, {headers:{'Content-Type':type}});
    }
  });
  vm.runInContext(script, context);
  await new Promise(resolve=>setImmediate(resolve));
  const {icon} = vm.runInContext(script, context);
  return {requests,images,icon};
}

test('one declared local ICO candidate is normalized, without following redirects', async () => {
  const bytes = Buffer.alloc(24);
  bytes.set([0,0,1,0,1,0]);
  for (const mime of ['image/vnd.microsoft.icon','image/x-icon']) {
    const {requests,images,icon} = await inspect([
      'https://cdn.example.test/icon.png', '/vector.svg', '/favicon.ico'
    ],mime,bytes);
    assert.deepEqual(requests,[['https://example.test/favicon.ico','same-origin','error']]);
    assert.match(images[0],/^data:image\/x-icon;base64,/);
    assert.equal(icon,'data:image/png;base64,TEST');
  }
});
test('unsupported URLs, incorrect ICO headers and oversized images stay out of the shell', async () => {
  const {requests} = await inspect(['https://other.test/logo.png','https://a:b@example.test/icon.ico','file:///tmp/icon','/icon.svg'], 'image/png', Buffer.alloc(2));
  assert.deepEqual(requests,[]);
  for (const [mime, size] of [['image/x-icon',24],['image/svg+xml',20],['image/png',65537]]) {
    const {images,icon} = await inspect(['/favicon.ico'], mime, Buffer.alloc(size));
    assert.deepEqual(images,[]);
    assert.equal(icon,'');
  }
});

const mediaAction = require('node:fs').readFileSync(
  require('node:path').join(__dirname, '../crates/rustle/assets/media.js'), 'utf8');
test('media actions preserve player mutes, use WebKit PiP and never restore replaced sources',()=>{
  const player={tagName:'VIDEO',currentSrc:'one',videoWidth:128,volume:1,readyState:4,
    muted:false,paused:false,webkitPresentationMode:'inline',
    webkitSupportsPresentationMode:()=>true,
    webkitSetPresentationMode(mode){this.webkitPresentationMode=mode;}};
  const silent={...player,muted:true};
  const ctx=vm.createContext({window:{},document:{querySelectorAll:key=>key==='video,audio'?[player,silent]:[],
    title:'Page',readyState:'complete'},location:new URL('https://example.test')});
  const read=()=>vm.runInContext(script,ctx);
  const act=vm.runInContext(mediaAction,ctx);
  assert.equal(read().audible,true);
  act('mute');assert.equal(read().muted,true);
  assert.equal(read().audible,false);
  act('restore');assert.equal(player.muted,false);assert.equal(silent.muted,true);
  player.clientWidth=640;player.clientHeight=360;
  act('leave');assert.equal(read().pip,true);
  act('return');assert.equal(read().pip,false);
  act('pip');assert.equal(read().pip,true);
  act('leave');act('return');assert.equal(read().pip,true);
  act('pip');assert.equal(read().pip,false);
  act('mute');player.currentSrc='two';act('restore');assert.equal(player.muted,true);
});
test('explicit restore can restart a video paused by WebKit at mute time',()=>{
  const listeners={};
  let sound=true;
  const player={tagName:'VIDEO',currentSrc:'clip',volume:1,readyState:4,paused:false,
    addEventListener:(k,f)=>{listeners[k]=f;},
    get muted(){return !sound;},
    set muted(value){sound=!value;if(value){this.paused=true;listeners.pause();}},
    play(){ this.paused=false;listeners.play?.(); }};
  const ctx=vm.createContext({window:{__RUSTLE_DISPLAY_DATA_V3__:{}},performance,setTimeout:()=>{},
    document:{querySelectorAll:()=>[player]}});
  const act=vm.runInContext(mediaAction,ctx);
  act('mute');assert.equal(player.paused,true);
  act('restore');assert.equal(player.paused,false);
  player.paused=true;act('mute');act('restore');assert.equal(player.paused,true);
});

test('YouTube warning is scoped to visible player errors and exact YouTube hosts',()=>{
  function blocked(text, visible=true, host='www.youtube.com') {
    const notice={getClientRects:()=>visible?[{}]:[],textContent:text};
    const document={title:'',readyState:'complete',querySelectorAll:selector=>selector.includes('ytp-error')?[notice]:[]};
    return vm.runInNewContext(script,{document,window:{},location:new URL('https://'+host+'/watch?v=demo'),URL}).youtubeBlocked;
  }
  assert.equal(blocked('Блокировщики рекламы нарушают Условия использования YouTube'),true);
  assert.equal(blocked('Ad blockers violate YouTube’s Terms of Service'),true);
  assert.equal(blocked('Ad blockers',false),false);
  assert.equal(blocked('Ad blockers',true,'www.youtube.com.example.org'),false);
  assert.equal(blocked('Video unavailable'),false);
});
