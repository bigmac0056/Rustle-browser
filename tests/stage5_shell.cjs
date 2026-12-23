// Run: node --test tests/stage5_shell.cjs. No dependencies, network or real
// browser data; native isolation and file dialogs require integration checks.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const html = fs.readFileSync(path.join(__dirname,'../crates/rustle/assets/shell.html'),'utf8');
const script = /<script nonce="rustle-shell">([\s\S]*?)<\/script>/.exec(html)[1];
class Element {
  constructor(tag) {
    this.tag=tag; this.children=[]; this.attrs=new Map(); this.dataset={}; this.value=''; this.raw='';
    this.captured=new Set(); this.scrollLeft=this.scrollTop=0; this.clientWidth=this.clientHeight=0;
    this.scrollWidth=this.scrollHeight=0; this.reveals=0;
  }
  get isConnected() { return Boolean(this.staticNode || this.parent?.isConnected); }
  contains(n) { return n === this || this.children.some(child => child.contains(n)); }
  setPointerCapture(id) { this.captured.add(id); }
  hasPointerCapture(id) { return this.captured.has(id); }
  releasePointerCapture(id) { this.captured.delete(id); }
  get firstElementChild() { return this.children[0]; }
  get options() { return this.children; }
  setAttribute(k,v) { this.attrs.set(k,String(v)); }
  removeAttribute(k) { this.attrs.delete(k); }
  append(...items) { for (const n of items) this.insertBefore(n,null); }
  insertBefore(n,before) {
    if (n.tag==='fragment') { for (const child of n.children.slice()) this.insertBefore(child,before); return; }
    if (n === before) return;
    n.remove(); n.parent=this;
    const i=before ? this.children.indexOf(before) : this.children.length; this.children.splice(i,0,n);
  }
  replaceChildren(...xs) { for(const n of this.children) n.parent=null; this.children=[]; this.raw=''; this.append(...xs); }
  remove() { if (this.parent) this.parent.children=this.parent.children.filter(n=>n!==this); this.parent=null; }
  get textContent() { return this.raw+this.children.map(n=>n.textContent).join(''); }
  set textContent(s) { this.replaceChildren(); this.raw=String(s); }
  set innerHTML(_) { assert.fail('No HTML insertion allowed'); }
  set href(_) { assert.fail('Stored data must not become a link'); }
  click() { if (!this.disabled && this.onclick) this.onclick(); }
  scrollIntoView() { this.reveals++; }
  getClientRects() { return this.hidden || this.parent?.hidden ? [] : [{}]; }
  focus() { if (this.document) this.document.activeElement=this; }
}
function setup(platform='Win32') {
  const elements = new Map(), messages = [];
  for (const m of html.matchAll(/<(\w+)\b[^>]*?\bid="([^"]+)"([^>]*)>/g)) {
    const n=new Element(m[1]); n.id=m[2]; n.staticNode=true;
    n.hidden=/\bhidden\b/.test(m[3]); n.disabled=/\bdisabled\b/.test(m[3]); elements.set(m[2],n);
  }
  const by=id=>elements.get(id);
  for (const m of html.matchAll(/<button[^>]*id="(pal-[^"]+)"[^>]*>([^<]+)<\/button>/g)) {
    const n=by(m[1]);
    n.raw=m[2];
    by('palette-list').append(n);
  }
  for (const id of ['palette-search','palette-close','palette-mode-tabs','palette-mode-commands','palette-list',
    'palette-results','palette-empty','palette-count']) by('palette-panel').append(by(id));
  for (const id of ['group-name','group-color','group-save','group-cancel','group-error']) by('group-editor').append(by(id));
  for (const id of ['tab-menu-pin','tab-menu-earlier','tab-menu-later','tab-menu-close',
    'tab-group-create','tab-group-extract','tab-group-edit','tab-group-remove','tab-group-options','tab-space-move',
    'tab-menu-split-open','tab-menu-split-close']) by('tab-menu').append(by(id));
  for (const id of ['space-panel-title','space-create','space-rename','space-remove','space-close','space-list',
    'space-profile-note','space-form']) by('space-panel').append(by(id));
  for (const id of ['space-name','space-target','space-confirm','space-cancel','space-error','space-destination-help'])
    by('space-form').append(by(id));
  by('space-open').append(by('space-active-label'));
  for (const id of ['browser-profile-title','browser-profile-create','browser-profile-close','browser-profile-note',
    'browser-profile-list','browser-profile-form']) by('browser-profile-panel').append(by(id));
  for (const id of ['browser-profile-name','browser-profile-confirm','browser-profile-cancel','browser-profile-error'])
    by('browser-profile-form').append(by(id));
  for (const id of ['bookmark-import-title','bookmark-import-summary','bookmark-import-note','bookmark-import-rows',
    'bookmark-import-apply','bookmark-import-cancel']) by('bookmark-import-preview').append(by(id));
  for (const id of ['site-permissions-close','site-permissions-scroll']) by('site-permissions-panel').append(by(id));
  for (const id of ['site-permissions-origin','site-permissions-rows','site-permissions-feedback',
    'site-permissions-browser','site-permissions-system','site-permissions-scope']) by('site-permissions-scroll').append(by(id));
  by('space-profile-note').raw=/<p id="space-profile-note"[^>]*>([^<]+)<\/p>/.exec(html)[1];
  const allowed = new Set('button div p span option img small'.split(' '));
  const events = new Map();
  const document = {body:new Element('body'),hasFocus:()=>true,getElementById:by,addEventListener:(evt,fn)=>events.set(evt,fn),
    createElement(tag) { assert.ok(allowed.has(tag),'unexpected element: '+tag); const n=new Element(tag); n.document=document; return n; },
    createDocumentFragment:()=>new Element('fragment')};
  for (const n of elements.values()) n.document=document;
  const windowEvents=new Map(), frames=new Map();
  let frame=0;
  const window={navigator:{platform},ipc:{postMessage:raw=>messages.push(JSON.parse(raw))},innerWidth:680,innerHeight:480,
    addEventListener:(evt,fn)=>windowEvents.set(evt,fn),
    getComputedStyle(n){ return {visibility:'visible',gridTemplateColumns:n?.testGridColumns}; },
    requestAnimationFrame(fn) { frames.set(++frame,fn); return frame; },
    cancelAnimationFrame(id) { frames.delete(id); }
  };
  const timers=new Map();
  vm.runInNewContext(script,{window,document,URL,atob,setTimeout(fn,ms){timers.set(ms,fn);return ms},clearTimeout(ms){timers.delete(ms)}},{filename:'shell.html',timeout:1500});
  assert.deepEqual(messages.pop(),{v:1,action:'ready'});
  const ui=window.rustleUi, click=id=>by(id).click();
  return {document,ui,by,click,messages,events,windowEvents,frames,timers,last:()=>messages.at(-1)};
}
test('content navigation updates the stale focused address but preserves active typing',()=>{
  const {ui,by,document}=setup();
  const address=by('address');
  document.activeElement=address;
  document.hasFocus=()=>true;
  ui.page('https://example.test/',false,false);
  assert.equal(address.value,'https://example.test/');
  assert.equal(by('url-ico-search').attrs.has('hidden'),true);
  assert.equal(by('url-ico-https').attrs.has('hidden'),false);
  address.value='unfinished query';
  ui.page('https://example.test/redirect',true,false);
  assert.equal(address.value,'unfinished query');
  document.hasFocus=()=>false;
  ui.page('http://localhost:8123/',true,false);
  assert.equal(address.value,'http://localhost:8123/');
  assert.equal(by('url-ico-local').attrs.has('hidden'),false);
});
const state=(kind,rows)=>({kind,rows,visible:true,canOpen:true,canAdd:true});
const row=(id,title='Page',url='https://example.test/page')=>({id,title,url});
const snapshot=(activeId, tabs, fields={})=>({v:1,placement:'top',activeId,tabs,canReopen:false,...fields});
test('show, add current, remove one and invoke HTML import/export using only approved IPC',()=>{
  const {ui,by,click,last}=setup();
  ui.page('https://example.test/current',false,false);
  assert.equal(by('library').hidden,true);
  click('library-open'); assert.deepEqual(last(),{v:1,action:'libraryList',kind:'bookmarks'});
  assert.equal(by('chrome').hidden,true);
  ui.library(state('bookmarks',[row('1-7')]));
  click('bookmark-add'); assert.deepEqual(last(),{v:1,action:'bookmarkCurrent'});
  by('library-list').children[0].children[1].click(); assert.deepEqual(last(),{v:1,action:'bookmarkRemove',id:'1-7'});
  click('bookmark-import'); assert.deepEqual(last(),{v:1,action:'bookmarkImport'});
  click('bookmark-export'); assert.deepEqual(last(),{v:1,action:'bookmarkExport'});
  click('library-close'); assert.deepEqual(last(),{v:1,action:'libraryClose'});
  assert.equal(by('library').hidden,true); assert.equal(by('library-list').children.length,0);
});
test('hostile imported titles are inert; bad links are excluded; filters and opens a history row by snapshot ID only',()=>{
  const {ui,by,click,last,messages}=setup();
  click('library-open'); click('library-history');
  const hostile='<img onerror=alert(1)> <script>run()</script>';
  ui.library(state('bookmarks',[row('1-1','STALE')]));
  ui.library(state('history',[
    row('1-8',hostile),row('bad id','invalid'),
    row('1-9','script','javascript:alert(1)'),row('1-10','credential','https://name:credential@example.test/'),
    row('1-11','data','data:text/html,x'),row('1-12','file','file:///sensitive'),
    row('1-8','duplicate'),row('1-13','other','https://safe.test/'),
  ]));
  assert.equal(by('library-list').children.length,2);
  const button=by('library-list').children[0].children[0];
  assert.equal(button.children[0].tag,'span'); assert.equal(button.children[0].textContent,hostile);
  assert.equal(button.children[0].children.length,0);
  assert.match(button.attrs.get('aria-label'),/Открыть:/);
  assert.doesNotMatch(by('library-list').textContent,/STALE|invalid|credential|duplicate|sensitive/);
  by('library-search').value='onerror'; by('library-search').oninput();
  assert.equal(by('library-list').children.length,1);
  by('library-list').children[0].children[0].click();
  assert.deepEqual(messages.at(-2),{v:1,action:'libraryOpen',kind:'history',id:'1-8'});
  assert.deepEqual(last(),{v:1,action:'libraryClose'});
});
test('900 rows limited to first 200; native close clears retained DOM and ignores stale response',()=>{
  const {ui,by,click,messages}=setup();
  click('library-open');
  ui.library(state('bookmarks',Array.from({length:900},(_,i)=>row('1-'+i))));
  assert.equal(by('library-list').children.length,200);
  ui.library({kind:'bookmarks',visible:false,rows:[],canOpen:false,canAdd:false});
  assert.equal(by('library').hidden,true); assert.equal(by('library-list').children.length,0);
  assert.equal(messages.length,1); // no echoed close
  ui.library(state('bookmarks',[row('1-1','LATE')]));
  assert.equal(by('library-list').children.length,0);
});
test('private creation, row badges, disabled ordinary actions and clearing library on mode switch',()=>{
  const {ui,by,click,last,messages}=setup();
  const tabs=[{id:'1',title:'Normal'},{id:'2',title:'Isolated',private:true}];
  ui.tabs(snapshot('1',tabs,{privateAvailable:true}));
  by('vault-key').hidden=true;
  const count=messages.length;
  click('vault-key'); assert.equal(messages.length,count);
  by('vault-key').hidden=false;
  by('vault-key').getBoundingClientRect=()=>({left:60,width:32,bottom:60});
  click('vault-key'); assert.deepEqual(last(),{v:1,action:'openBitwarden',x:76,y:60});
  by('extensions').hidden=false;
  by('extensions').getBoundingClientRect=()=>({left:100,width:32,bottom:60});
  click('extensions'); assert.deepEqual(last(),{v:1,action:'openExtensions',x:116,y:60});
  click('newPrivateTab'); assert.deepEqual(last(),{v:1,action:'newPrivateTab'});
  assert.equal(by('tabstrip').children[0].dataset.private,'false');
  assert.equal(by('tabstrip').children[1].dataset.private,'true');
  assert.match(by('tabstrip').children[1].children[0].attrs.get('aria-label'),/Приватная вкладка/);
  click('library-open');
  ui.library(state('bookmarks',[row('1-1','Ordinary history')]));
  const before=messages.length;
  ui.tabs(snapshot('2',tabs,{activePrivate:true}));
  assert.equal(by('library').hidden,true); assert.equal(by('private-state').hidden,false);
  assert.equal(by('library-list').children.length,0); assert.equal(by('site').hidden,true);
  for(const id of ['library-open','ai-open','downloads','extensions','vault-key','bookmark-add','shield','reopenTab']) {
    assert.equal(by(id).disabled,true,id); click(id);
  }
  assert.equal(messages.length,before);
  ui.tabs(snapshot('1',tabs,{privateAvailable:false}));
  assert.equal(by('private-state').hidden,true); assert.equal(by('newPrivateTab').disabled,true);
  assert.equal(by('library-open').disabled,false);
});
test('start page customization sends startPageSettings and blocks it in private mode',() => {
  const {ui,by,click,last,messages}=setup();
  ui.tabs(snapshot('1',[{id:'1',title:'Новая вкладка'}],{
    startPage:{wallpaper:'sakura',clock_visible:true,clock_style:'orbit',clock_date:true,clock_seconds:false,clock_12h:false,
      search_engine:'duckduckgo',scale_percent:100,dim_percent:10,tiles:[{title:'Rust',url:'https://www.rust-lang.org/'}]}
  }));
  assert.equal(by('sp-clock-size').value, '100');
  by('sp-clock-size').value='145';
  by('sp-clock-size').oninput();
  assert.equal(by('sp-clock-value').textContent,'145%');
  by('sp-clock-size').onchange();
  assert.deepEqual(last(),{v:1,action:'startPageSettings',clock_size:145});
  click('sp-wall-mountains');
  assert.deepEqual(last(),{v:1,action:'startPageSettings',wallpaper:'mountains'});
  by('sp-tile-title').value='Docs'; by('sp-tile-url').value='docs.rs';
  click('sp-tile-add');
  assert.equal(last().action,'startPageSettings');
  assert.equal(last().tiles.length,2);
  assert.equal(last().tiles[1].url,'https://docs.rs/');
  by('sp-tile-list').value='0';
  click('sp-tile-del');
  assert.equal(last().tiles.length,1);
  assert.equal(last().tiles[0].url,'https://docs.rs/');
  const before=messages.length;
  ui.tabs(snapshot('2',[{id:'2',title:'Private',private:true}],{activePrivate:true}));
  assert.equal(by('sp-clock-size').disabled, true);
  by('sp-clock-size').onchange();
  click('sp-wall-forest');
  assert.equal(messages.length,before);
});
test('EVA, tab symbols and a path-free native wallpaper request', () => {
  const {ui,by,click,last,messages} = setup();
  const show = symbol => ui.tabs(snapshot('1',[{id:'1',title:'Other',symbol}],{
    hasWallpaper:true, startPage:{eva:true, wallpaper:'custom'}
  }));
  show('google');
  const glyph = by('tabstrip').children[0].children[0].children[0].children[0];
  assert.equal(glyph.dataset.symbol,'google');
  show('F');
  assert.equal(glyph.textContent,'F');
  assert.equal(by('sp-wall-custom').hidden,false);
  click('theme-dark');
  assert.equal(last().eva,false);
  assert.equal(last().toolbar.theme,'dark');
  assert.equal(last().skin,'porcelain');
  click('theme-eva');
  assert.deepEqual(last(),{v:1,action:'startPageSettings',eva:true});
  click('sp-photo');
  assert.deepEqual(last(),{v:1,action:'pickWallpaper'});
  const before=messages.length;
  ui.tabs(snapshot('2',[{id:'2',title:'Private',private:true}],{activePrivate:true}));
  click('sp-photo');
  assert.equal(by('sp-wall-custom').hidden,true);
  assert.equal(messages.length,before);
});

test('right drawer replaces top customization, saves backgrounds and restores toolbar geometry',()=>{
  const {ui,by,click,last}=setup();
  assert.equal(by('customize-open'),undefined);
  ui.appearance([[0,0,920,92],[582,92,338,488]]);
  assert.equal(by('customize-panel').hidden,false);
  assert.match(by('customize-panel').attrs.get('style'),/left:582px/);
  for (const name of ['white','minimal','circuit','eva']) {
    click('sp-wall-'+name);
    assert.deepEqual(last(),{v:1,action:'startPageSettings',wallpaper:name});
    assert.equal(by('sp-dim').disabled,['white','minimal'].includes(name));
  }
  click('cust-tab-clock');
  assert.equal(by('cust-pane-clock').hidden,false);
  click('customize-close');
  assert.deepEqual(last(),{v:1,action:'closeAppearance',focus:true});
  ui.appearance(null);
  assert.equal(by('customize-panel').hidden,true);
  assert(!by('chrome').attrs.has('style'));
});
test('saved interface controls apply without sending another change',()=>{
  const {ui,by,document,messages}=setup();
  ui.preferences({theme:'light',accent:'slate',density:'compact',hidden:{downloads:true},
    order:['ai','shield','library','downloads','site']});
  assert.equal(by('slot-downloads').hidden,true);
  assert.equal(document.body.dataset.density,'compact');
  assert.equal(by('slot-ai').dataset.order,'0');
  assert.equal(messages.length,0);
});

test('shield icon retains native filter choices and status',()=>{
  const {ui,by,last}=setup();
  const adblock={state:'ready',host:'example.org',platform:'macos',estimate:3,network:true,youtube:true};
  ui.tabs(snapshot('1',[{id:'1',title:'Example'}],{adblock}));
  const menu=by('shield');
  assert.equal(by('slot-shield').dataset.order,'0');
  assert.match(menu.title,/3 совпадений/);
  menu.value='site';
  menu.onchange();
  assert.deepEqual(last(),{v:1,action:'adblockSite',host:'example.org',disabled:true});
  assert.equal(menu.value,'');
  ui.tabs(snapshot('1',[{id:'1',title:'Example'}],{adblock:{...adblock,state:'failed'}}));
  assert.equal(by('shield-wrap').dataset.state,'failed');
  assert.equal(by('shieldYoutube').disabled,false);
  assert.match(by('shieldYoutube').textContent,/✓ Видеореклама YouTube/);
  menu.value='youtube';
  menu.onchange();
  assert.deepEqual(last(),{v:1,action:'adblockToggle',layer:'youtube',enabled:false});
  ui.tabs(snapshot('1',[{id:'1',title:'Example'}],{adblock:{...adblock,platform:'preview'}}));
  assert.equal(by('shieldYoutube').hidden,true);
  assert.equal(by('shieldYoutube').disabled,true);
});

test('preview shield reports applied rules, not QA history or unavailable layers',()=>{
  const {ui,by,messages}=setup('Win32');
  const menu=by('shield');
  const show=(adblock,extra={})=>ui.tabs(snapshot('1',[{id:'1',title:'Example'}],{adblock,...extra}));
  const ready={state:'ready',platform:'preview',network:true,cosmetic:true,scriptlets:true,estimate:9,host:'ordinary.test'};
  show(ready);
  assert.match(menu.title,/Правила готовы.*Сетевой фильтр включён/);
  assert.doesNotMatch(menu.title,/проверка запуском|9 совпадений/);
  for (const [id,layer] of [['shieldCosmetic','cosmetic'],['shieldScriptlets','scriptlets']]) {
    assert.equal(by(id).disabled,true);
    assert.match(by(id).textContent,/недоступно/);
    assert.doesNotMatch(by(id).textContent,/✓/);
    menu.value=layer; menu.onchange();
  }
  show({...ready,network:false});
  assert.match(menu.title,/Сетевой фильтр выключен/);
  for (const phase of ['pending','cached','failed','off']) {
    show({...ready,state:phase});
    assert.equal(by('shield-wrap').dataset.state,phase);
    assert.doesNotMatch(menu.title,/Правила готовы/);
    if (phase!=='cached') assert.doesNotMatch(menu.title,/Сетевой фильтр включён/);
  }
  for (const [model,extra] of [[undefined,{}],[ready,{activePrivate:true}]]) {
    show(model,extra);
    assert.equal(menu.disabled,true);
    assert.doesNotMatch(menu.title+by('shieldSite').textContent,/ordinary.test|Правила готовы/);
    menu.value='site'; menu.onchange();
  }
  assert.deepEqual(messages,[]);
});

test('shell shortcut labels match Windows and macOS native bindings',()=>{
  for (const [platform,prefix,privateKey,downloadsKey] of [
    ['Win32','Ctrl+','Ctrl+Shift+N','Ctrl+J'],['MacIntel','⌘','⌘⇧N','⌘⇧J']
  ]) {
    const {ui,by}=setup(platform);
    ui.tabs(snapshot('1',[{id:'1',title:'A'}],{downloadSummary:{active:0,done:1,failed:0,unclear:0}}));
    assert.equal(by('private-shortcut').textContent,privateKey);
    assert.ok(by('newPrivateTab').title.includes(privateKey));
    assert.ok(by('pal-private-tab').textContent.includes(privateKey));
    assert.ok(by('newTab').title.includes(prefix+'T'));
    assert.ok(by('palette-open').attrs.get('aria-label').includes(prefix+'K'));
    assert.ok(by('pal-customize').textContent.includes(prefix+','));
    assert.ok(by('downloads').title.includes(downloadsKey));
  }
});

test('SponsorBlock sends only its own layer and hides for private or unsupported tabs',()=>{
  const {ui,by,messages,last}=setup();
  const show = fields => ui.tabs(snapshot('1',[{id:'1',title:'Video'}],{
    adblock:{state:'ready',platform:'macos',youtube:false,...fields}
  }));
  const menu=by('shield');
  const option=by('shieldSponsor');
  const toggle=()=>{menu.value='sponsor'; menu.onchange()};
  for (const sponsor of [true,false]) {
    show({sponsor});
    assert.equal(option.hidden,false);
    assert.equal(option.disabled,false);
    assert.ok(option.textContent.startsWith(sponsor?'✓ SponsorBlock':'○ SponsorBlock'));
    toggle();
    assert.deepEqual(last(),{v:1,action:'adblockToggle',layer:'sponsor',enabled:!sponsor});
  }
  for (const fields of [{},{sponsor:null},{sponsor:true,platform:'preview'}]) {
    show(fields);
    assert.ok(option.hidden && option.disabled);
    const count=messages.length;
    toggle();
    assert.equal(messages.length,count);
  }
});

test('Linux Shield exposes the separate sponsor toggle only in normal tabs',()=>{
  const {ui,by,document,last,messages}=setup();
  document.body.dataset.rustlePlatform='linux';
  const show = sponsor => ui.tabs(snapshot('1',[{id:'1',title:'Video'}],{
    adblock:{state:'ready',platform:'preview',network:true,cosmetic:true,youtube:!sponsor,sponsor}
  }));
  for (const enabled of [true,false]) {
    show(enabled);
    assert.equal(by('shieldSponsor').hidden,false);
    assert.equal(by('shieldSponsor').disabled,false);
    assert.equal(by('shieldScriptlets').hidden,true);
    assert.equal(by('shieldYoutube').hidden,false);
    assert.equal(by('shieldYoutube').disabled,false);
    by('shield').value='youtube'; by('shield').onchange();
    assert.deepEqual(last(),{v:1,action:'adblockToggle',layer:'youtube',enabled});
    by('shield').value='sponsor'; by('shield').onchange();
    assert.deepEqual(last(),{v:1,action:'adblockToggle',layer:'sponsor',enabled:!enabled});
  }
  show(null);
  assert.equal(by('shieldYoutube').hidden,true);
  assert.equal(by('shieldSponsor').hidden,true);
  const before=messages.length;
  by('shield').value='sponsor'; by('shield').onchange();
  assert.equal(messages.length,before);
});

test('Mac window gestures only start on empty background of an integrated tab bar',()=>{
  const {ui,by,messages,last}=setup();
  const show = fields => ui.tabs(snapshot('1',[{id:'1',title:'A'}],fields));
  const down = (id,detail=1,button=0) => by('tabsrow').onmousedown({
    target:by(id), detail, button, preventDefault(){}
  });
  show({windowControls:true});
  down('tabsrow');
  assert.deepEqual(last(),{v:1,action:'dragWindow'});
  down('tabactions',2);
  assert.deepEqual(last(),{v:1,action:'zoomWindow'});
  const before=messages.length;
  down('newTab');
  down('tabsrow',1,2);
  show({placement:'left',windowControls:true});
  down('tabstrip');
  show({windowControls:false});
  down('tabsrow');
  assert.equal(messages.length,before);
});

test('exact site exception remains visible during a rules update and can be removed',()=>{
  const {ui,by,last}=setup();
  const adblock={state:'pending',host:'news.example.org',platform:'macos',siteDisabled:true,network:true};
  ui.tabs(snapshot('1',[{id:'1',title:'A'}],{adblock}));
  assert.equal(by('shieldStatus').textContent,'Щит · выкл');
  assert.equal(by('shield-wrap').dataset.shieldDisabled,'true');
  assert.match(by('shieldSite').textContent,/Включить на этом сайте · news\.example\.org/);
  by('shield').value='site';
  by('shield').onchange();
  assert.deepEqual(last(),{v:1,action:'adblockSite',host:'news.example.org',disabled:false});
});

test('window drag follows the captured pointer only until release',()=>{
  const {ui,by,last,messages}=setup();
  ui.tabs(snapshot('1',[{id:'1',title:'A'}],{windowControls:true}));
  const row=by('tabsrow');
  let captured;
  row.setPointerCapture=id=>{captured=id;};
  row.hasPointerCapture=id=>captured===id;
  const start={target:row,pointerId:9,button:0,screenX:700,screenY:141,detail:1,preventDefault(){}};
  row.onpointerdown(start);
  row.onmousedown(start);
  const move={...start,screenX:795,screenY:213};
  row.onpointermove(move);
  assert.deepEqual(last(),{v:1,action:'dragWindow',dx:95,dy:72});
  const before=messages.length;
  row.onpointermove({...move,pointerId:10});
  row.onpointerup(move);
  row.onpointermove(move);
  assert.equal(messages.length,before);
});

test('Themes restore native wallpaper and respect private mode',() => {
  const {ui,by,click,last,messages,document}=setup();
  const show=(skin,activePrivate=false)=>ui.tabs(snapshot('1',[{id:'1',title:'Start'}],{
    startPage:{eva:skin==='classic',skin,wallpaper:skin==='classic'?'circuit':skin}, activePrivate
  }));
  show('classic');
  for (const skin of ['porcelain','tokyo','night','edge']) {
    assert.equal(by('sp-wall-'+skin).hidden,true);
    click('theme-'+skin);
    assert.deepEqual(last(),{v:1,action:'startPageSettings',skin});
    show(skin);
    assert.equal(document.body.dataset.skin,skin);
    assert.equal(by('sp-wall-'+skin).hidden,false);
    for (const name of ['theme-'+skin,'sp-wall-'+skin]) assert.equal(by(name).attrs.get('aria-pressed'),'true');
    for (const name of ['theme-eva','theme-system','theme-dark','theme-light']) {
      assert.equal(by(name).attrs.get('aria-pressed'), String(name === 'theme-system' && skin === 'porcelain'));
    }
    click('sp-wall-'+skin);
    assert.deepEqual(last(),{v:1,action:'startPageSettings',wallpaper:skin});
  }
  show('classic');
  assert.equal(by('sp-wall-circuit').attrs.get('aria-pressed'),'true');
  assert.equal(by('sp-wall-tokyo').hidden,true);
  show('classic',true);
  const count=messages.length;
  click('theme-porcelain'); click('theme-tokyo'); click('sp-wall-tokyo');
  assert.equal(messages.length,count);
});

test('pin menu uses the targeted tab, survives orientation changes and rejects stale commands',()=>{
  const {ui,by,click,last,messages}=setup();
  const pins=by('pins'), list=by('tabstrip'), menu=by('tab-menu');
  const a={id:'1',title:'A',canPin:true}, b={id:'2',title:'B',canPin:true};
  const event={preventDefault(){},stopPropagation(){},shiftKey:true,key:'F10'};
  ui.tabs(snapshot('1',[a,b]));
  assert.equal(pins.hidden,true);
  const row=list.children[1], select=row.children[0];
  row.getBoundingClientRect=()=>({left:20,bottom:40});
  row.oncontextmenu(event);
  assert.equal(by('tab-menu-label').textContent,'Закрепить вкладку');
  click('tab-menu-pin');
  assert.deepEqual(last(),{v:1,action:'setTabPinned',id:'2',pinned:true});
  for(const placement of ['top','bottom','left','right']) {
    ui.tabs(snapshot('1',[{...b,pinned:true},a],{placement}));
    assert.equal(pins.children[0],row);
    assert.equal(list.children.length,1);
    assert.equal(row.children[1].hidden,true);
    assert.match(select.attrs.get('aria-label'),/Закреплённая вкладка: B/);
    assert.equal(select.attrs.get('aria-pressed'),'false');
  }
  select.onkeydown(event);
  assert.equal(by('tab-menu-label').textContent,'Открепить вкладку');
  click('tab-menu-pin');
  assert.deepEqual(last(),{v:1,action:'setTabPinned',id:'2',pinned:false});
  ui.tabs(snapshot('1',[b,a]));
  assert.equal(pins.hidden,true);
  assert.equal(row.children[1].hidden,false);
  row.oncontextmenu(event);
  ui.tabs(snapshot('1',[a]));
  const n=messages.length;
  click('tab-menu-close');
  assert.equal(messages.length,n);
  assert.equal(menu.hidden,true);
});

test('private and ineligible tabs can only close, and Escape cancels the menu',()=>{
  const {ui,by,click,last,messages}=setup();
  for (const extra of [{private:true,canPin:true},{canPin:false},{}]) {
    ui.tabs(snapshot('1',[{id:'1',title:'Page',pinned:true,...extra}]));
    const row=by('tabstrip').children[0];
    row.getBoundingClientRect=()=>({left:10,bottom:30});
    const event={preventDefault(){},stopPropagation(){},key:'Escape'};
    row.oncontextmenu(event);
    assert.equal(by('tab-menu-pin').hidden,true);
    const n=messages.length;
    click('tab-menu-pin');
    by('tab-menu').onkeydown(event);
    assert.equal(by('tab-menu').hidden,true);
    assert.equal(messages.length,n);
    row.oncontextmenu(event);
    click('tab-menu-close');
    assert.deepEqual(last(),{v:1,action:'closeTab',id:'1'});
  }
});

function reorderFixture(placement, tabs, fields={}, span) {
  const context=setup();
  const {ui,by,document,events,frames}=context;
  const vertical=placement==='left'||placement==='right';
  const box=(x,y,w,h)=>({left:x,right:x+w,top:y,bottom:y+h});
  const pins=by('pins'), regular=by('tabstrip');
  const draw=(container,area) => {
    container.getBoundingClientRect=()=>area;
    container.clientWidth=area.right-area.left;container.clientHeight=area.bottom-area.top;
    const painted=container.children.filter(row=>!row.hidden);
    painted.forEach((row,i) => {
      row.getBoundingClientRect=()=>vertical
        ? box(area.left,area.top+i*28-container.scrollTop,110,26)
        : box(area.left+i*64-container.scrollLeft,area.top,60,26);
    });
    container.scrollWidth=vertical ? container.clientWidth : painted.length*64;
    container.scrollHeight=vertical ? painted.length*28 : container.clientHeight;
  };
  function show(order=tabs, nextPlacement=placement, latest=fields) {
    ui.tabs(snapshot(tabs[0].id,order,{...latest,placement:nextPlacement}));
    draw(pins,vertical ? box(8,25,110,65) : box(8,25,120,26));
    draw(regular,vertical ? box(8,102,110,span || 110) : box(135,25,span || 180,26));
    document.elementFromPoint=(x,y)=>[pins,regular].find(lane=>{
      const r=lane.getBoundingClientRect();
      return !lane.hidden && x>=r.left && x<r.right && y>=r.top && y<r.bottom;
    }) || by('newTab');
  }
  function evt(x,y,props={}) {
    return {clientX:x,clientY:y,button:0,buttons:1,pointerId:5,pointerType:'mouse',isPrimary:true,
      preventDefault(){this.prevented=true;},stopPropagation(){},stopImmediatePropagation(){this.stopped=true;},
      ...props};
  }
  const point=(el,pos=.5)=>{
    const r=el.getBoundingClientRect();
    return [r.left+(r.right-r.left)*(vertical?.5:pos),r.top+(r.bottom-r.top)*(vertical?pos:.5)];
  };
  function start(row,props) {
    const e=evt(...point(row),{target:row.children[0],...props});
    events.get('pointerdown')(e);
    row.children[0].onpointerdown(e);
    by('tabsrow').onpointerdown(e);
  }
  function pointer(type,at,props) { events.get(type)(evt(...at,props)); }
  function mouseClick(row) {
    const e=evt(...point(row),{detail:1});
    events.get('click')(e);
    if (!e.stopped) row.children[0].click();
    return e;
  }
  let frameTime=0;
  function runFrames(count) {
    for (let i=0;i<count && frames.size;i++) {
      const [id,cb]=frames.entries().next().value;
      frames.delete(id);
      frameTime+=16.67;
      cb(frameTime);
    }
  }
  show();
  return {...context,pins,regular,show,start,pointer,point,mouseClick,runFrames,evt};
}
const normalTabs = ['1','2','3'].map(id=>({id,title:'Tab '+id,canPin:true}));
const moved=(id,targetId,position)=>({v:1,action:'moveTab',id,targetId,position});

test('drag uses each orientation, shows one slot, commits one move, and preserves original selection',()=>{
  for (const placement of ['top','bottom','left','right']) {
    const {show,regular,by,start,pointer,point,mouseClick,messages,last}=reorderFixture(placement,normalTabs);
    const [one,two,three]=regular.children;
    start(one);
    pointer('pointermove',point(three,.67));
    assert.equal(by('tab-drop-marker').hidden,false,placement);
    assert.match(by('tab-drop-marker').attrs.get('style'),
      placement==='left'||placement==='right' ? /height:3px/ : /width:3px/);
    assert.equal(one.children[0].hasPointerCapture(5),true);
    assert.deepEqual(regular.children,[one,two,three]);
    assert.equal(messages.length,0,placement);
    pointer('pointerup',point(three,.67));
    assert.deepEqual(last(),moved('1','3','after'),placement);
    assert.equal(by('tab-drop-marker').hidden,true);
    assert.equal(mouseClick(one).stopped,true);
    assert.equal(messages.length,1);
    assert.equal(one.children[0].hasPointerCapture(5),false);
    show([normalTabs[1],normalTabs[2],normalTabs[0]]);
    assert.deepEqual(regular.children,[two,three,one]);
    assert.equal(one.children[0].attrs.get('aria-pressed'),'true');
    assert.match(by('tab-move-status').textContent,/позиция 3 из 3/);
  }
});

test('short press stays selection, no-op and outside release never select or move after a drag',()=>{
  const {regular,by,start,pointer,point,mouseClick,messages,last}=reorderFixture('top',normalTabs);
  const [one,two]=regular.children;
  start(two);
  const [x,y]=point(two);
  pointer('pointermove',[x+3,y]);
  pointer('pointerup',[x+3,y]);
  mouseClick(two);
  assert.deepEqual(last(),{v:1,action:'selectTab',id:'2'});
  start(one);
  pointer('pointermove',point(two,.25));
  assert.equal(by('tab-drop-marker').hidden,true);
  pointer('pointerup',point(two,.25));
  assert.equal(mouseClick(one).stopped,true);
  for (const p of [[400,38],[30,15]]) {
    start(one);
    pointer('pointermove',point(two,.8));
    pointer('pointerup',p);
    assert.equal(mouseClick(one).stopped,true);
  }
  assert.equal(messages.length,1);
  by('newTab').click(); assert.deepEqual(last(),{v:1,action:'newTab'});
  two.children[1].click(); assert.deepEqual(last(),{v:1,action:'closeTab',id:'2'});
});

test('drag and keyboard respect pinned, private and contiguous regular ranges',()=>{
  const pin={id:'8',title:'Pin',canPin:true,pinned:true};
  const privacy={id:'2',title:'Private',private:true};
  const {regular,pins,by,start,pointer,point,mouseClick,messages}=reorderFixture('top',
    [pin, normalTabs[0],privacy,normalTabs[2]]);
  const [one,guard,three]=regular.children;
  for (const [origin,destination] of [[one,three],[one,guard],[three,pins.children[0]],[pins.children[0],one]]) {
    start(origin);
    pointer('pointermove',point(destination,.6));
    assert.equal(by('tab-drop-marker').hidden,true);
    pointer('pointerup',point(destination,.6));
    assert.equal(mouseClick(origin).stopped,true);
  }
  one.children[0].focus();
  one.children[0].onkeydown({key:'ArrowRight',altKey:true,shiftKey:true,preventDefault(){}});
  assert.equal(messages.length,0);
});

test('cosmetic updates do not cancel; target updates, resize, blur, Escape and loss of capture do',()=>{
  const {show,regular,by,start,pointer,point,mouseClick,messages,last,events,windowEvents,evt}=reorderFixture('top',normalTabs);
  let [one,,three]=regular.children;
  start(one);
  pointer('pointermove',point(three,.67));
  show(normalTabs.map(t=>({...t,title:t.title+' loading',unloaded:true})));
  assert.equal(by('tab-drop-marker').hidden,false);
  pointer('pointerup',point(three,.67));
  assert.deepEqual(last(),moved('1','3','after'));
  mouseClick(one);
  for (const cancel of [
    ()=>show([normalTabs[0],normalTabs[2]]),
    ()=>show([normalTabs[0],normalTabs[1]]),
    ()=>show([normalTabs[0],normalTabs[2],normalTabs[1]]),
    ()=>show(normalTabs,'left'),
    ()=>windowEvents.get('resize')(),
    ()=>windowEvents.get('blur')(),
    ()=>pointer('pointercancel',point(three)),
    ()=>pointer('lostpointercapture',point(three)),
    ()=>events.get('keydown')(evt(0,0,{key:'Escape'}))
  ]) {
    show(); [one,,three]=regular.children;
    const dest=point(three,.67);
    start(one);
    pointer('pointermove',dest);
    cancel();
    assert.equal(by('tab-drop-marker').hidden,true);
    pointer('pointerup',dest);
    assert.equal(mouseClick(one).stopped,true);
  }
  assert.equal(messages.length,1);
});

test('edge autoscroll updates the insertion slot without new pointer moves, and stops on escape',()=>{
  for (const [placement,pinned] of [['top',false],['left',true]]) {
    const tabs=Array.from({length:8},(_,i)=>({id:String(i+1),title:'Tab '+i,canPin:true,pinned}));
    const {regular,pins,by,start,pointer,runFrames,frames,events,evt,messages}=reorderFixture(placement,tabs);
    const lane=pinned?pins:regular, other=pinned?regular:pins;
    start(lane.children[0]);
    const dropAt=pinned?[50,87]:[311,38];
    pointer('pointermove',dropAt);
    const marker=by('tab-drop-marker');
    assert.equal(marker.hidden,false);
    for (let i=0;i<10;i++) {
      pointer('pointermove',dropAt);
      runFrames(1);
    }
    assert.ok((pinned?lane.scrollTop:lane.scrollLeft)>10);
    const still=pinned?lane.scrollTop:lane.scrollLeft;
    runFrames(3);
    assert.ok((pinned?lane.scrollTop:lane.scrollLeft)>still);
    assert.equal(other.scrollLeft+other.scrollTop,0);
    pointer('pointerup',dropAt);
    assert.equal(messages.length,1);
    assert.ok(Number(messages[0].targetId)>(pinned?3:4));
    lane.scrollLeft=lane.scrollTop=0;
    start(lane.children[0]);
    pointer('pointermove',dropAt);
    assert.equal(frames.size,1);
    events.get('keydown')(evt(0,0,{key:'Escape'}));
    assert.equal(frames.size,0);
    assert.equal(marker.hidden,true);
    assert.equal(messages.length,1);
  }
});

test('focused tab keyboard moves once on the layout axis and context menu exposes both directions',()=>{
  const {regular,by,show,last,messages,evt}=reorderFixture('left',normalTabs);
  const [one,two,three]=regular.children;
  two.children[0].focus();
  const key=(k,extra={})=>two.children[0].onkeydown(evt(0,0,{key:k,altKey:true,shiftKey:true,...extra}));
  key('ArrowLeft'); key('ArrowDown',{repeat:true});
  assert.equal(messages.length,0);
  key('ArrowDown');
  assert.deepEqual(last(),moved('2','3','after'));
  show([normalTabs[0],normalTabs[2],normalTabs[1]]);
  assert.deepEqual(regular.children,[one,three,two]);
  assert.equal(two.children[0].attrs.get('aria-pressed'),'false');
  assert.match(two.children[0].attrs.get('aria-keyshortcuts'),/Alt\+Shift\+ArrowDown/);
  assert.equal(two.reveals,1);
  two.children[0].onkeydown(evt(0,0,{key:'F10',shiftKey:true}));
  assert.equal(by('tab-menu').hidden,false);
  assert.equal(by('tab-menu-earlier').disabled,false);
  assert.equal(by('tab-menu-later').disabled,true);
  by('tab-menu').onkeydown(evt(0,0,{key:'ArrowDown'}));
  by('tab-menu-earlier').click();
  assert.deepEqual(last(),moved('2','3','before'));
  assert.equal(by('tab-menu').hidden,true);
});

test('two pinned or two adjacent private tabs can move; non-primary and contextual gestures do not start',()=>{
  const pins=[8,9].map(id=>({id:String(id),title:'Pinned',pinned:true,canPin:true}));
  const privateTabs=[5,6].map(id=>({id:String(id),title:'Private',private:true}));
  const {pins:shelf,regular,show,by,start,pointer,point,mouseClick,messages,last}=reorderFixture('top',
    [...pins,normalTabs[0],...privateTabs,normalTabs[2]]);
  const [first,second]=shelf.children;
  for (const props of [{button:1},{ctrlKey:true},{pointerType:'touch'},{isPrimary:false}]) {
    start(first,props);
    pointer('pointermove',point(second,.67));
    pointer('pointerup',point(second,.67));
    assert.equal(by('tab-drop-marker').hidden,true);
  }
  assert.equal(messages.length,0);
  for (const [source,target,expected] of [
    [first,second,moved('8','9','after')],[regular.children[1],regular.children[2],moved('5','6','after')]
  ]) {
    start(source);
    pointer('pointermove',point(target,.67));
    pointer('pointerup',point(target,.67));
    assert.deepEqual(last(),expected);
    assert.equal(mouseClick(source).stopped,true);
  }
  assert.equal(messages.length,2);
  show([pins[1],pins[0],normalTabs[0],privateTabs[1],privateTabs[0],normalTabs[2]]);
  assert.deepEqual(shelf.children,[second,first]);
  assert.equal(first.children[0].attrs.get('aria-pressed'),'true');
});

test('authoritative order preserves legitimate shell focus and never restores stale focus from content',()=>{
  for (const hasFocus of [true,false]) {
    const {document,regular,show,by}=reorderFixture('top',normalTabs);
    const [, , three]=regular.children, button=three.children[0];
    const address=by('address');
    address.value='do not touch the address draft';
    document.activeElement=button;
    document.hasFocus=()=>hasFocus;
    const calls=[];
    button.focus=(opts)=>{ calls.push(opts?.preventScroll); document.activeElement=button; };
    const insert=regular.insertBefore.bind(regular);
    regular.insertBefore=(node,before)=>{
      // Simulate WebKit dropping the moved element's DOM focus. If another
      // native child owns focus, the previous activeElement is only stale.
      if (node===three) document.activeElement=document.body;
      insert(node,before);
    };
    show([normalTabs[2],normalTabs[0],normalTabs[1]]);
    assert.deepEqual(calls,hasFocus?[true]:[]);
    assert.equal(document.activeElement,hasFocus?button:document.body);
    assert.equal(address.value,'do not touch the address draft');
    assert.equal(regular.children[1].children[0].attrs.get('aria-pressed'),'true');
  }
});

const paletteTab=(id,title,searchHost,extra={})=>({id,title,searchHost,private:false,...extra});
function paletteEvent(key,extra={}) {
  return {key,preventDefault(){this.prevented=true;},stopPropagation(){},...extra};
}
function paletteFixture(rows, active=rows[0]?.id || '1', placement='top') {
  const s=setup();
  const search=s.by('palette-search'), results=s.by('palette-results');
  const show=(tabs,selected=active,fields={})=>s.ui.tabs(snapshot(selected,tabs,{placement,...fields}));
  const input=(value,meta)=>{search.value=value;search.oninput(meta);};
  const key=(code,props)=>{const e=paletteEvent(code,props);search.onkeydown(e);return e;};
  const selected=()=>search.attrs.get('aria-activedescendant');
  show(rows);
  return {...s,search,results,show,input,key,selected};
}
test('native palette captures the true focus origin before opening and closes on Escape or toggle',()=>{
  const {ui,by,search,events,document,messages,last}=paletteFixture([paletteTab('1','Example','local.test')]);
  const address=by('address');
  address.value='still editing';
  document.activeElement=address; // DOM can report an old shell control.
  document.hasFocus=()=>false;
  assert.equal(ui.togglePalette(),true);
  assert.equal(document.activeElement,address);
  assert.equal(by('palette-panel').hidden,false);
  document.hasFocus=()=>true;
  ui.focus('palette');
  assert.equal(document.activeElement,search);
  events.get('keydown')(paletteEvent('Escape'));
  assert.equal(by('palette-panel').hidden,true);
  assert.deepEqual(last(),{v:1,action:'focusContent'});
  ui.focus('palette'); // Late Rust focus response to an already closed palette.
  assert.equal(messages.length,1);
  address.focus();
  assert.equal(ui.togglePalette(),true);
  assert.equal(document.activeElement,search);
  assert.equal(ui.togglePalette(),false);
  assert.equal(document.activeElement,address);
  assert.equal(address.value,'still editing');
  assert.equal(messages.length,1);
  assert.equal(ui.togglePalette(),true);
  address.hidden=true;
  events.get('keydown')(paletteEvent('Escape'));
  assert.equal(messages.length,2);
  assert.deepEqual(last(),{v:1,action:'focusContent'});
});

test('title and exact-host tokens select duplicate tabs by stable ID without sending query text',()=>{
  const same={url:'https://docs.test/private/path?token=never-read',canPin:true};
  const {ui,by,search,results,input,key,selected,messages,last}=paletteFixture([
    paletteTab('1','Édition notes','docs.test',same),
    paletteTab('2','Édition notes','docs.test',same),
    paletteTab('3','Édition archive','archive.test')]);
  assert.equal(ui.togglePalette(),true);
  input('E\u0301DITION DOCS');
  assert.equal(search.attrs.get('aria-controls'),'palette-results');
  assert.equal(search.attrs.get('aria-expanded'),'true');
  assert.deepEqual(results.children.map(n=>n.id),['palette-tab-1','palette-tab-2']);
  assert.match(results.children[0].attrs.get('aria-label'),/Вкладка 1, текущая/);
  assert.match(results.children[1].attrs.get('aria-label'),/Вкладка 2/);
  assert.match(by('palette-count').textContent,/2/);
  assert.doesNotMatch(results.textContent,/never-read|private\/path/);
  assert.equal(selected(),'palette-tab-1');
  assert.equal(key('ArrowRight').prevented,undefined); // remains text caret motion
  key('ArrowDown');
  assert.equal(selected(),'palette-tab-2');
  assert.equal(results.children[1].attrs.get('aria-selected'),'true');
  assert.equal(messages.length,0);
  key('Enter');
  assert.deepEqual(last(),{v:1,action:'selectTab',id:'2',source:'palette'});
  assert.equal(messages.length,1);
  assert.equal(search.value,'');
  assert.equal(results.children.length,0);
  assert.equal(search.attrs.has('aria-activedescendant'),false);
});

test('ordinary results never expose private data and stale choices cannot select after scope changes',()=>{
  const safe=paletteTab('1','Public notes','public.test');
  const secret=paletteTab('2','Private canary','canary-secret.test',{private:true});
  const ambiguous=paletteTab('3','Malformed scope','malformed.test',{private:'true'});
  const {ui,by,search,results,show,input,key,messages,last}=paletteFixture([safe,secret,ambiguous]);
  ui.togglePalette();
  const oldPublic=results.children[0];
  assert.deepEqual(results.children.map(n=>n.id),['palette-tab-1']);
  input('canary-secret');
  assert.equal(results.children.length,0);
  assert.equal(by('palette-empty').textContent,'Нет совпадений');
  input('');
  show([safe,secret,ambiguous],'2',{activePrivate:true});
  assert.equal(search.value,'');
  assert.deepEqual(results.children.map(n=>n.id),['palette-tab-2']);
  assert.equal(search.attrs.get('aria-label'),'Поиск приватных вкладок');
  assert.doesNotMatch(results.textContent,/Public|Malformed/);
  oldPublic.click();
  key('Enter'); // No fallback selection after a privacy transition.
  assert.equal(messages.length,0);
  results.children[0].click();
  assert.deepEqual(last(),{v:1,action:'selectTab',id:'2',source:'palette'});
});

test('removed highlighted result cancels queued Enter and indistinguishable snapshots preserve rows',()=>{
  const tabs=[paletteTab('1','A','a.test'),paletteTab('2','B','b.test'),paletteTab('3','C','c.test')];
  const {ui,show,results,key,selected,messages,last}=paletteFixture(tabs);
  ui.togglePalette();
  key('ArrowDown');
  const closed=results.children[1];
  show(tabs.map(t=>({...t,unloaded:true})));
  assert.equal(results.children[1],closed);
  show([tabs[0],tabs[2]]);
  assert.equal(selected(),undefined);
  closed.click();
  key('Enter');
  assert.equal(messages.length,0);
  key('ArrowDown');
  key('Enter');
  assert.deepEqual(last(),{v:1,action:'selectTab',id:'1',source:'palette'});
});

test('IME, repeat Enter, empty query results and native shortcut deduplication keep actions local',()=>{
  const tabs=[paletteTab('1','Alpha','alpha.test')];
  const {ui,by,results,events,search,input,key,messages,last}=paletteFixture(tabs);
  events.get('keydown')(paletteEvent('k',{metaKey:true}));
  assert.equal(by('palette-panel').hidden,true); // Native route only.
  ui.togglePalette();
  search.oncompositionstart();
  input('not a real match',{isComposing:true});
  key('Enter',{isComposing:true});
  events.get('keydown')(paletteEvent('Escape',{isComposing:true}));
  assert.equal(by('palette-panel').hidden,false);
  assert.equal(messages.length,0);
  search.oncompositionend();
  assert.equal(results.children.length,0);
  assert.equal(by('palette-count').textContent,'Нет совпадений');
  key('Enter');
  input('alpha');
  key('Enter',{repeat:true});
  key('Enter',{keyCode:229});
  assert.equal(messages.length,0);
  key('Enter');
  assert.deepEqual(last(),{v:1,action:'selectTab',id:'1',source:'palette'});
});

test('New Window is a local palette command from ordinary or private mode, with no shortcut echo',()=>{
  const pub=paletteTab('1','Public','public.test'), pvt=paletteTab('2','Private canary','secret.test',{private:true});
  const {ui,by,click,show,input,key,events,search,selected,messages,last}=paletteFixture([pub,pvt]);
  const cmd=by('pal-new-window');
  for (const privateMode of [false,true]) {
    show([pub,pvt],privateMode?'2':'1',{activePrivate:privateMode});
    const before=messages.length;
    click('pal-new-window'); // closed palette
    assert.equal(ui.togglePalette(),true);
    click('pal-new-window'); // tab-results mode
    click('palette-mode-commands');
    input('окно');
    assert.equal(cmd.hidden,false);
    assert.equal(cmd.attrs.get('role'),'option');
    assert.equal(selected(),'pal-new-window');
    for (const modifier of [{metaKey:true},{ctrlKey:true}]) {
      assert.equal(key('n',modifier).prevented,undefined);
      events.get('keydown')(paletteEvent('n',modifier));
    }
    assert.equal(messages.length,before);
    if (privateMode) click('pal-new-window');
    else key('Enter');
    assert.deepEqual(last(),{v:1,action:'newWindow'});
    assert.equal(by('palette-panel').hidden,true);
    assert.equal(search.value,'');
    click('pal-new-window'); // repeated/stale selection cannot open a second
    assert.equal(messages.length,before+1);
  }
});
test('commands stay usable but hidden private/unavailable commands cannot be invoked from palette',()=>{
  const pub=paletteTab('1','Public','public.test'), pvt=paletteTab('2','Secret','secret.test',{private:true});
  const {ui,by,click,show,input,key,messages,last}=paletteFixture([pub,pvt]);
  ui.togglePalette();
  click('palette-mode-commands');
  input('Настроить');
  assert.equal(by('pal-customize').hidden,false);
  input('Настройки');
  assert.equal(by('pal-customize').hidden,false);
  key('Enter');
  assert.deepEqual(last(),{v:1,action:'openAppearance'});
  assert.equal(by('palette-panel').hidden,true);
  ui.togglePalette();
  click('palette-mode-commands');
  input('Вкладки: Слева');
  assert.equal(by('pal-place-left').hidden,false);
  key('Enter');
  assert.deepEqual(last(),{v:1,action:'placement',value:'left'});
  show([pub,pvt],'2',{activePrivate:true,privateAvailable:false});
  ui.togglePalette();
  click('palette-mode-commands');
  for(const id of ['pal-ai','pal-library','pal-downloads','pal-customize','pal-private-tab']) {
    assert.equal(by(id).hidden,true,id);
    click(id); // Even a stale activation of a hidden command is rejected.
  }
  assert.equal(messages.length,2);
  assert.equal(by('pal-new-tab').hidden,false);
  click('pal-new-tab');
  assert.deepEqual(last(),{v:1,action:'newTab'});
});

test('untrusted tab titles, invalid host and favicon inputs stay inert and use no extra URLs',()=>{
  const tabs=[paletteTab('1','<img src=x onerror=alert(1)>','https://evil.test/path',{icon:'https://evil.test/icon'}),
    paletteTab('2','file:///Users/example/Documents/canary.txt','bad.test/another-path',{icon:'data:image/svg+xml,%3Csvg%3E'}),
    paletteTab('3','IPv6','[::1]')];
  const {ui,results,input,messages}=paletteFixture(tabs);
  ui.togglePalette();
  assert.match(results.children[0].textContent,/<img src=x onerror=alert\(1\)>/);
  assert.doesNotMatch(results.textContent,/evil\.test|Users|canary|another-path/);
  assert.equal(results.children[0].children[0].children.length,0);
  assert.equal(results.children[1].children[0].children.length,0);
  assert.match(results.children[2].textContent,/\[::1\]/);
  input('canary');
  assert.equal(results.children.length,0);
  assert.equal(messages.length,0);
});

test('both horizontal and vertical palettes announce layout and cancel a stale unfocused opener',()=>{
  const tabs=[paletteTab('1','A','a.test'),paletteTab('2','B','b.test')];
  for (const placement of ['top','bottom','left','right']) {
    const {ui,by,results,document,show,messages}=paletteFixture(tabs,'1',placement);
    document.hasFocus=()=>false;
    ui.togglePalette();
    assert.equal(results.attrs.get('aria-orientation'),
      ['left','right'].includes(placement)?'vertical':'horizontal');
    show(tabs,'2');
    assert.equal(by('palette-panel').hidden,true);
    ui.focus('palette');
    assert.equal(messages.length,0);
  }
});

test('palette attaches a validated 24-pixel data PNG and retains a distinct empty-state label',()=>{
  const icon='data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABgAAAAYCAYAAADgdz34AAAAJUlEQVR4nGMoXbrgPy0xw6gFoxaMWjBqwagFoxaMWjBqwdCwAACBviCbEr7taAAAAABJRU5ErkJggg==';
  const {ui,results,show,by,messages}=paletteFixture([paletteTab('1','Valid raster','local.test',{icon})]);
  ui.togglePalette();
  const [badge]=results.children[0].children;
  assert.equal(badge.children[0].src,icon);
  assert.equal(badge.children[0].alt,'');
  badge.children[0].onerror();
  assert.equal(badge.textContent,'V');
  show([]);
  assert.equal(by('palette-empty').textContent,'Нет открытых вкладок');
  assert.equal(by('palette-count').textContent,'Нет открытых вкладок');
  assert.equal(messages.length,0);
});

const gt=(id,groupId,extra={})=>({id,title:'Tab '+id,canPin:true,private:false,groupId,...extra});
const record=(id,name='Build',extra={})=>({id,name,color:'blue',collapsed:false,...extra});
const modelGroups=(...tabGroups)=>({tabGroups});
const groupOp=(op,fields)=>({v:1,action:'tabGroup',op,...fields});
const actionKey=(key='F10',extra={})=>({key,shiftKey:true,preventDefault(){},stopPropagation(){},...extra});
const groupsOf=strip=>strip.children.filter(row=>row.className==='tab-group');
const tabsOf=strip=>strip.children.filter(row=>row.className==='tab');

test('group headers and empty groups render in four layouts; collapsing preserves the exact active row',()=>{
  const {ui,by,document,messages,last}=setup(), strip=by('tabstrip');
  const g=record('11','<img onerror=alert(1)>'), empty=record('12','Empty',{color:'violet'});
  const tabs=[gt('1','11'),gt('2','11'),gt('3'),gt('4',undefined,{private:true})];
  const show=(placement,activeId='1',group=g)=>ui.tabs(snapshot(activeId,tabs,{placement,tabGroups:[group,empty]}));
  show('top');
  const [one,two,three,four]=tabsOf(strip), [header,emptyHeader]=groupsOf(strip);
  assert.deepEqual(strip.children,[header,one,two,three,emptyHeader,four]);
  assert.equal(header.children[0].children[1].textContent,g.name);
  assert.equal(header.children[0].children[1].children.length,0);
  assert.match(emptyHeader.children[0].attrs.get('aria-label'),/0/);
  assert.equal(header.dataset.groupColor,'blue');
  header.children[0].click();
  assert.deepEqual(last(),groupOp('collapse',{groupId:'11',collapsed:true}));
  assert.equal(two.hidden,false); // no optimistic visual reply
  for (const placement of ['top','bottom','left','right']) {
    show(placement,'1',{...g,collapsed:true});
    assert.equal(document.body.dataset.placement,placement);
    assert.equal(groupsOf(strip)[0],header);
    assert.equal(tabsOf(strip)[0],one);
    assert.equal(one.hidden,false);
    assert.equal(two.hidden,true);
    assert.equal(header.children[0].attrs.get('aria-expanded'),'false');
  }
  show('right','2',{...g,collapsed:true});
  assert.equal(one.hidden,true);
  assert.equal(two.hidden,false);
  assert.equal(two.children[0].attrs.get('aria-pressed'),'true');
  assert.match(two.children[0].attrs.get('aria-label'),/группа/);
  assert.equal(messages.length,1);
});

test('tab context creates a named/color group only on valid submit; IME, whitespace, control, Escape do not send',()=>{
  const {ui,by,click,document,messages,last}=setup(), strip=by('tabstrip');
  ui.tabs(snapshot('1',[gt('1'),gt('2')]));
  const row=strip.children[1], select=row.children[0], editor=by('group-editor'), input=by('group-name');
  row.getBoundingClientRect=()=>({left:120,bottom:64});
  select.focus();
  select.onkeydown(actionKey());
  assert.equal(by('tab-group-create').hidden,false);
  click('tab-group-create');
  assert.equal(document.activeElement,input);
  assert.equal(editor.hidden,false);
  for (const invalid of [' ','broken\u202e','x'.repeat(49)]) {
    input.value=invalid;
    editor.onsubmit(actionKey('Enter'));
    assert.equal(input.attrs.get('aria-invalid'),'true');
  }
  assert.equal(messages.length,0);
  assert.match(by('group-error').textContent,/48/);
  input.value=' Уроки 🌱 ';
  by('group-color').value='teal';
  input.oncompositionstart();
  editor.onsubmit(actionKey('Enter'));
  assert.equal(messages.length,0);
  input.oncompositionend();
  editor.onsubmit(actionKey('Enter'));
  assert.deepEqual(last(),groupOp('create',{tabId:'2',name:'Уроки 🌱',color:'teal'}));
  assert.equal(editor.hidden,true);
  assert.equal(input.value,'');
  assert.equal(document.activeElement,select);
  select.onkeydown(actionKey());
  click('tab-group-create');
  input.value='discard';
  editor.onkeydown(actionKey('Escape'));
  assert.equal(editor.hidden,true);
  assert.equal(document.activeElement,select);
  assert.equal(messages.length,1);
});

test('grouped tabs cannot create another group even if the menu control is forged; regrouping invalidates a queued create',()=>{
  const {ui,by,click,messages,last}=setup(), strip=by('tabstrip');
  const g=record('11');
  const show=tab=>ui.tabs(snapshot('1',[gt('1'),tab],modelGroups(g)));
  show(gt('2','11'));
  const tab=tabsOf(strip)[1], create=by('tab-group-create'), editor=by('group-editor');
  tab.getBoundingClientRect=()=>({left:120,bottom:64});
  tab.oncontextmenu(actionKey());
  assert.equal(create.hidden,true);
  assert.equal(create.disabled,true);
  assert.equal(by('tab-group-extract').hidden,false);
  create.hidden=false;
  create.disabled=false;
  click('tab-group-create');
  assert.equal(editor.hidden,true);
  assert.equal(messages.length,0);
  show(gt('2'));
  tab.oncontextmenu(actionKey());
  assert.equal(create.hidden,false);
  assert.equal(create.disabled,false);
  click('tab-group-create');
  assert.equal(editor.hidden,false);
  by('group-name').value='Queued';
  const submit=editor.onsubmit;
  show(gt('2','11'));
  assert.equal(editor.hidden,true);
  assert.equal(by('group-name').value,'');
  submit(actionKey('Enter'));
  assert.equal(messages.length,0);
  show(gt('2'));
  tab.oncontextmenu(actionKey());
  click('tab-group-create');
  by('group-name').value='New group';
  submit(actionKey('Enter'));
  assert.deepEqual(last(),groupOp('create',{tabId:'2',name:'New group',color:'blue'}));
});
test('group menu edits exact fields or removes group only, and Escape restores a focused collapse button',()=>{
  const {ui,by,click,document,messages,last}=setup(), strip=by('tabstrip');
  const g=record('11','Имя');
  ui.tabs(snapshot('1',[gt('1','11'),gt('2')],modelGroups(g)));
  const header=groupsOf(strip)[0], [toggle,menu]=header.children;
  header.getBoundingClientRect=()=>({left:180,bottom:54});
  toggle.focus(); toggle.onkeydown(actionKey());
  assert.equal(by('tab-menu').attrs.get('aria-label'),'Действия с группой');
  assert.equal(toggle.attrs.get('aria-expanded'),'true');
  assert.equal(menu.attrs.get('aria-expanded'),'true');
  by('tab-menu').onkeydown(actionKey('Escape'));
  assert.equal(document.activeElement,toggle);
  assert.equal(menu.attrs.get('aria-expanded'),'false');
  assert.equal(toggle.attrs.get('aria-expanded'),'true');
  menu.click();
  click('tab-group-edit');
  assert.equal(by('group-name').value,g.name);
  by('group-color').value='amber';
  by('group-editor').onsubmit(actionKey('Enter'));
  assert.deepEqual(last(),groupOp('update',{groupId:'11',color:'amber'}));
  menu.click(); click('tab-group-edit');
  by('group-editor').onsubmit(actionKey('Enter'));
  assert.equal(messages.length,1); // unchanged is no-op
  menu.click(); click('tab-group-remove');
  assert.deepEqual(last(),groupOp('remove',{groupId:'11'}));
  assert.equal(tabsOf(strip).length,2);
  ui.tabs(snapshot('1',[gt('1'),gt('2')]));
  assert.equal(tabsOf(strip).length,2);
  assert.equal(groupsOf(strip).length,0);
  assert.equal(document.activeElement,tabsOf(strip)[0].children[0]);
});

test('scoped menus target stable repeated group names, extract by null, and gate pinned/off-mode metadata',()=>{
  const {ui,by,click,messages,last}=setup(), strip=by('tabstrip'), options=by('tab-group-options');
  const privateId='9223372036854775808';
  const tabs=[gt('8',undefined,{pinned:true}),gt('1','11'),gt('2','12'),gt('3',privateId,{private:true})];
  const table=[record('11','Same'),record('12','Same'),record(privateId,'SECRET')];
  ui.tabs(snapshot('1',tabs,{tabGroups:table}));
  assert.doesNotMatch(strip.textContent,/SECRET/);
  const [one,two,priv]=tabsOf(strip), pin=by('pins').children[0];
  for (const row of [one,two,priv,pin]) row.getBoundingClientRect=()=>({left:120,bottom:64});
  for (const row of [pin,priv]) {
    row.oncontextmenu(actionKey());
    assert.equal(by('tab-group-create').hidden,true);
    assert.equal(options.children.length,0);
  }
  one.oncontextmenu(actionKey());
  assert.equal(options.children[0].dataset.targetGroup,'12');
  options.children[0].click();
  assert.deepEqual(last(),groupOp('place',{tabId:'1',groupId:'12'}));
  one.oncontextmenu(actionKey());
  click('tab-group-extract');
  assert.deepEqual(last(),groupOp('place',{tabId:'1',groupId:null}));
  two.oncontextmenu(actionKey());
  const stale=options.children[0];
  ui.tabs(snapshot('3',tabs,{tabGroups:table,activePrivate:true}));
  assert.match(strip.textContent,/SECRET/);
  assert.doesNotMatch(strip.textContent,/Same/);
  stale.click(); click('tab-group-extract');
  assert.equal(messages.length,2);
  assert.equal(one.dataset.groupId,undefined);
  assert.equal(priv.dataset.groupId,privateId);
});

test('group drag commits one legacy reorder or explicit placement in every axis; header target has no anchor',()=>{
  for (const placement of ['top','bottom','left','right']) {
    const tabs=[gt('1','11'),gt('2','11'),gt('3','12'),gt('4')];
    const f=reorderFixture(placement,tabs,modelGroups(record('11'),record('12'),record('13','Empty')),530);
    const {regular,by,start,pointer,point,mouseClick,messages,last}=f;
    const [one,two,three,four]=tabsOf(regular);
    const [ownHeader,,emptyHeader]=groupsOf(regular);
    const drag=(target,fraction=.5)=>{
      start(one);
      pointer('pointermove',point(target,fraction));
      assert.equal(by('tab-drop-marker').hidden,false,placement);
      pointer('pointerup',point(target,fraction));
      assert.equal(mouseClick(one).stopped,true);
    };
    drag(two,.8);
    assert.deepEqual(last(),moved('1','2','after'));
    drag(three,.2);
    assert.deepEqual(last(),groupOp('place',{tabId:'1',groupId:'12',targetId:'3',position:'before'}));
    drag(four,.8);
    assert.deepEqual(last(),groupOp('place',{tabId:'1',groupId:null,targetId:'4',position:'after'}));
    start(one); pointer('pointermove',point(emptyHeader));
    assert.equal(by('tab-drop-marker').dataset.intoGroup,'true');
    pointer('pointerup',point(emptyHeader)); mouseClick(one);
    assert.deepEqual(last(),groupOp('place',{tabId:'1',groupId:'13'}));
    start(one); pointer('pointermove',point(ownHeader)); pointer('pointerup',point(ownHeader)); mouseClick(one);
    assert.equal(messages.length,4);
  }
});

test('group drag cancels on collapse, membership or scope change; cosmetic renames keep it; private anchors stay blocked',()=>{
  const tabs=[gt('1','11'),gt('2','11'),gt('3','12'),gt('4',undefined,{private:true})];
  const all=modelGroups(record('11'),record('12'));
  const {show,regular,start,pointer,point,mouseClick,by,messages,last}=reorderFixture('top',tabs,all,500);
  const [one,,three,priv]=tabsOf(regular);
  start(one);
  pointer('pointermove',point(priv));
  assert.equal(by('tab-drop-marker').hidden,true);
  pointer('pointerup',point(priv));
  mouseClick(one);
  assert.equal(messages.length,0);
  for (const refresh of [
    ()=>show(tabs,'top',modelGroups(record('11'),record('12','Build',{collapsed:true}))),
    ()=>show([tabs[0],gt('2'),tabs[2],tabs[3]]),
    ()=>show(tabs,'top',{activePrivate:true,tabGroups:[]})
  ]) {
    show();
    const at=point(three,.6);
    start(one); pointer('pointermove',at);
    assert.equal(by('tab-drop-marker').hidden,false);
    refresh(); pointer('pointerup',at); mouseClick(one);
    assert.equal(by('tab-drop-marker').hidden,true);
    assert.equal(messages.length,0);
  }
  show();
  const at=point(three,.6);
  start(one); pointer('pointermove',at);
  show(tabs,'top',modelGroups(record('11','Renamed'),record('12','Other',{color:'rose'})));
  pointer('pointerup',at); mouseClick(one);
  assert.deepEqual(last(),groupOp('place',{tabId:'1',groupId:'12',targetId:'3',position:'after'}));
});

test('native scope/target changes erase an unsent editor and never restore stale focus from content',()=>{
  const {ui,by,click,document,messages}=setup(), strip=by('tabstrip');
  const tabs=[gt('1'),gt('2'),gt('3',undefined,{private:true})];
  ui.tabs(snapshot('1',tabs));
  const target=strip.children[1], select=target.children[0];
  target.getBoundingClientRect=()=>({left:20,bottom:50});
  select.focus(); select.onkeydown(actionKey()); click('tab-group-create');
  by('group-name').value='Unsaved';
  document.hasFocus=()=>false;
  ui.tabs(snapshot('3',tabs,{activePrivate:true}));
  assert.equal(by('group-editor').hidden,true);
  assert.equal(by('group-name').value,'');
  assert.notEqual(document.activeElement,select);
  by('group-editor').onsubmit(actionKey('Enter'));
  assert.equal(messages.length,0);
});

const personalSpaces = {activeId:'1',items:[{id:'1',name:'Личное'},{id:'2',name:'Учёба'},{id:'3',name:'Разработка'}]};
const spaceOp = (op,fields) => ({v:1,action:'space',op,...fields});
function spaceFixture(placement='top') {
  const pub=paletteTab('1','Public','public.test');
  const pvt=paletteTab('2','Private','secret.test',{private:true});
  const f=paletteFixture([pub,pvt],'1',placement);
  const spaces=(model=personalSpaces,active='1',tabs=[pub,pvt])=>
    f.show(tabs,active,{spaces:model,activePrivate:active==='2'});
  const submit=()=>f.by('space-form').onsubmit(actionKey('Enter'));
  const selectTarget=id=>{
    f.by('space-target').value=id;
    f.by('space-target').onchange();
  };
  const tabMenu=(row)=>{
    row.getBoundingClientRect=()=>({left:20,bottom:50});
    row.oncontextmenu(actionKey());
  };
  spaces();
  return {...f,spaces,submit,selectTarget,tabMenu,pub,pvt};
}

test('Space switcher announces current and uses the layout axis in all four tab positions',()=>{
  for (const placement of ['top','bottom','left','right']) {
    const {by,click,document,last,messages,spaces}=spaceFixture(placement);
    assert.equal(by('space-open').hidden,false);
    assert.match(by('space-open').attrs.get('aria-label'),/Личное/);
    click('space-open');
    const pane=by('space-panel'), [active,study,dev]=by('space-list').children;
    assert.equal(pane.hidden,false);
    assert.match(by('space-profile-note').textContent,/Входы используют один профиль/);
    assert.equal(active.attrs.get('aria-current'),'true');
    assert.equal(document.activeElement,active);
    pane.onkeydown(actionKey(placement==='left'||placement==='right' ? 'ArrowDown':'ArrowRight'));
    assert.equal(document.activeElement,study);
    pane.onkeydown(actionKey('End'));
    assert.equal(document.activeElement,dev);
    assert.equal(messages.length,0);
    study.click();
    assert.deepEqual(last(),spaceOp('select',{spaceId:'2'}));
    assert.equal(pane.hidden,true);
    assert.match(by('space-open').attrs.get('aria-label'),/Личное/); // waits for native snapshot
    study.click();
    assert.equal(messages.length,1);
    spaces({...personalSpaces,activeId:'2'});
    assert.match(by('space-open').attrs.get('aria-label'),/Учёба/);
    click('space-open');
    pane.onkeydown(actionKey('Escape'));
    assert.equal(document.activeElement,by('space-open'));
    assert.equal(messages.length,1);
  }
});

test('Space palette command is discoverable and retains pre-palette focus, never the stale search',()=>{
  const {ui,by,click,input,search,key,pub,pvt,document,messages,last,spaces}=spaceFixture();
  const address=by('address');
  address.focus();
  assert.equal(ui.togglePalette(),true);
  click('palette-mode-commands');
  input('пространства');
  assert.equal(by('pal-spaces').hidden,false);
  input('новое окно');
  spaces(personalSpaces,'1',[pub,pvt]); // a normal snapshot does not re-expose a nonmatching command
  assert.equal(by('pal-spaces').hidden,true);
  input('пространства');
  key('Enter');
  assert.equal(by('space-panel').hidden,false);
  assert.equal(by('palette-panel').hidden,true);
  assert.equal(search.value,'');
  by('space-panel').onkeydown(actionKey('Escape'));
  assert.equal(document.activeElement,address);
  assert.equal(messages.length,0);
  document.hasFocus=()=>false;
  ui.togglePalette();
  document.hasFocus=()=>true;
  ui.focus('palette');
  click('palette-mode-commands'); input('пространства'); key('Enter');
  by('space-panel').onkeydown(actionKey('Escape'));
  assert.deepEqual(last(),{v:1,action:'focusContent'});
});

test('Space create and rename validate duplicate/invalid names, suppress IME and emit exact IDs',()=>{
  const {by,click,submit,messages,last}=spaceFixture(), name=by('space-name');
  click('space-open'); click('space-create');
  for (const invalid of ['', 'x'.repeat(49), 'Bad\u202e', '  учЁба ']) {
    name.value=invalid; submit();
    assert.equal(name.attrs.get('aria-invalid'),'true');
  }
  assert.equal(messages.length,0);
  name.value='  <пробы> 🌱 ';
  name.oncompositionstart(); submit();
  assert.equal(messages.length,0);
  name.oncompositionend(); submit();
  assert.deepEqual(last(),spaceOp('create',{name:'<пробы> 🌱'}));
  assert.equal(name.value,'');
  assert.equal(by('space-panel').hidden,true);
  click('space-open'); click('space-rename');
  assert.equal(name.value,'Личное');
  submit(); // unchanged name is inert
  assert.equal(messages.length,1);
  click('space-open'); click('space-rename');
  name.value='Personal';
  submit();
  assert.deepEqual(last(),spaceOp('rename',{spaceId:'1',name:'Personal'}));
});

test('Space deletion requires a distinct explicit live destination and never emits closeTab',()=>{
  const {by,click,submit,selectTarget,spaces,messages,last}=spaceFixture();
  click('space-open'); click('space-remove');
  assert.equal(by('space-target').value,'');
  assert.equal(by('space-confirm').disabled,true);
  assert.match(by('space-destination-help').textContent,/Ничего не закроется/);
  assert.equal(by('space-confirm').textContent,'Удалить');
  assert.match(by('space-confirm').attrs.get('aria-label'),/Перенести вкладки/);
  for (const invalid of ['', '1', '99', '02']) {
    selectTarget(invalid);
    assert.equal(by('space-confirm').disabled,true);
    submit();
  }
  assert.equal(messages.length,0);
  selectTarget('2');
  assert.equal(by('space-confirm').disabled,false);
  submit(); submit();
  assert.deepEqual(last(),spaceOp('remove',{spaceId:'1',targetSpaceId:'2'}));
  assert.equal(messages.length,1);
  spaces({activeId:'2',items:[personalSpaces.items[1]]});
  click('space-open');
  assert.equal(by('space-remove').disabled,true);
  by('space-remove').onclick(); // forged control, no editor or mutation
  assert.equal(by('space-form').hidden,true);
  assert.equal(messages.length,1);
});

test('Space move supports pinned tabs and rejects off-mode or stale source tabs',()=>{
  const {by,click,pub,pvt,spaces,tabMenu,submit,selectTarget,messages,last}=spaceFixture();
  const pin={...pub,pinned:true,canPin:true};
  spaces(personalSpaces,'1',[pin,pvt]);
  const privateRow=by('tabstrip').children[0];
  tabMenu(privateRow);
  assert.equal(by('tab-space-move').hidden,true);
  by('tab-space-move').onclick();
  assert.equal(by('space-panel').hidden,true);
  const pinned=by('pins').children[0];
  tabMenu(pinned);
  assert.equal(by('tab-space-move').hidden,false);
  click('tab-space-move'); selectTarget('2'); submit();
  assert.deepEqual(last(),spaceOp('moveTab',{tabId:'1',targetSpaceId:'2'}));
  tabMenu(pinned); click('tab-space-move'); selectTarget('3');
  const replacement=paletteTab('3','Replacement','local.test');
  spaces(personalSpaces,'3',[replacement,pvt]); // source tab disappears
  assert.equal(by('space-panel').hidden,true);
  submit();
  assert.equal(messages.length,1);
});

test('Space capability clears all names/actions on private or legacy snapshots and cancels a stale delete',()=>{
  const {ui,by,click,input,spaces,show,pub,pvt,submit,selectTarget,messages}=spaceFixture();
  const hostile='<img src=secret.test>';
  const named={activeId:'1',items:[{id:'1',name:hostile},{id:'2',name:'Study'}]};
  spaces(named);
  assert.equal(by('space-active-label').textContent,hostile);
  assert.equal(by('space-active-label').children.length,0);
  click('space-open'); click('space-remove'); selectTarget('2');
  spaces({...named,items:[named.items[0],{id:'3',name:'Other'}]});
  assert.equal(by('space-panel').hidden,true);
  assert.equal(by('space-target').children.length,0);
  submit();
  spaces(named,'2');
  assert.equal(by('space-open').hidden,true);
  assert.equal(by('space-active-label').textContent,'');
  assert.doesNotMatch(by('space-open').attrs.get('aria-label'),/secret/);
  ui.togglePalette(); click('palette-mode-commands'); input('пространства');
  assert.equal(by('pal-spaces').hidden,true);
  by('pal-spaces').onclick();
  assert.equal(by('space-panel').hidden,true);
  show([pub,pvt]); // legacy capability signal absent
  assert.equal(by('space-open').hidden,true);
  assert.equal(by('space-list').children.length,0);
  assert.equal(messages.length,0);
});

const namedProfile='12345678-1234-4123-a123-123456789abc';
const profileModel={activeId:'default',items:[
  {id:'default',name:'Стандартный'},{id:namedProfile,name:'Рабочий'}]};
const profileOp=(op,fields)=>({v:1,action:'browserProfile',op,...fields});
function browserFixture(placement='top') {
  const pub=paletteTab('1','Public','public.test');
  const pvt=paletteTab('2','Private','private.test',{private:true});
  const f=paletteFixture([pub,pvt],'1',placement);
  const showProfiles=(model=profileModel,active='1')=>f.show([pub,pvt],active,{
    browserProfiles:model,activePrivate:active==='2'});
  const reveal=()=>{
    f.ui.togglePalette(); f.click('palette-mode-commands'); f.input('профили браузера'); f.key('Enter');
  };
  showProfiles();
  return {...f,reveal,showProfiles,pub,pvt};
}
test('Browser profile list binds native profile IDs and keeps the current-window draft',()=>{
  for (const axis of ['top','bottom','left','right']) {
    const {by,document,reveal,messages,last}=browserFixture(axis);
    const origin=by('address');
    origin.value='not submitted';
    origin.focus();
    reveal();
    const [active,other]=by('browser-profile-list').children;
    const pane=by('browser-profile-panel');
    assert.equal(pane.hidden,false);
    assert.equal(document.activeElement,active);
    assert.equal(active.attrs.get('aria-current'),'true');
    active.click();
    assert.equal(document.activeElement,origin);
    assert.equal(messages.length,0);
    reveal();
    const [current,target]=by('browser-profile-list').children;
    pane.onkeydown(actionKey(axis==='left'||axis==='right'?'ArrowDown':'ArrowRight'));
    assert.equal(document.activeElement,target);
    assert.equal(current.attrs.get('aria-current'),'true');
    assert.equal(target.dataset.profileId,namedProfile);
    const choose=target.onclick;
    target.click(); choose(); other.click();
    assert.deepEqual(last(),profileOp('open',{profileId:namedProfile}));
    assert.equal(messages.length,1);
    assert.equal(pane.hidden,true);
    assert.equal(origin.value,'not submitted');
  }
});
test('Browser profile creation rejects forged private, stale or duplicate input without exposing its draft',()=>{
  const {by,click,document,events,reveal,showProfiles,messages,last}=browserFixture();
  const name=by('browser-profile-name'), pane=by('browser-profile-panel');
  const form=by('browser-profile-form');
  const submit=()=>form.onsubmit(actionKey('Enter'));
  by('address').focus();
  reveal(); click('browser-profile-create');
  for (const invalid of ['','x'.repeat(49),'broken\u202e','рАбОчИй']) {
    name.value=invalid; submit();
    assert.equal(name.attrs.get('aria-invalid'),'true');
  }
  assert.equal(messages.length,0);
  name.value=' Draft ';
  name.oncompositionstart(); submit();
  assert.equal(messages.length,0);
  name.oncompositionend();
  events.get('keydown')(paletteEvent('Escape'));
  assert.equal(pane.hidden,true);
  assert.equal(name.value,'');
  assert.equal(document.activeElement,by('address'));
  reveal(); click('browser-profile-create');
  name.value='Не переносить';
  showProfiles(profileModel,'2');
  submit(); click('browser-profile-create');
  assert.equal(messages.length,0);
  assert.equal(by('pal-browser-profiles').hidden,true);
  assert.equal(by('browser-profile-list').children.length,0);
  assert.equal(name.value,'');
  showProfiles();
  reveal(); click('browser-profile-create');
  name.value='  Учёба 🌱 ';
  submit(); submit();
  assert.deepEqual(last(),profileOp('create',{name:'Учёба 🌱'}));
  assert.equal(messages.length,1);
});
test('Browser profile command is absent from legacy, private and malformed profile snapshots',()=>{
  const {ui,by,click,input,key,show,showProfiles,pub,pvt,messages}=browserFixture();
  const malformed = [{activeId:'../../profile',items:profileModel.items},
    {activeId:'default',items:[profileModel.items[0],{id:namedProfile.toUpperCase(),name:'Broken'}]},
    {activeId:'default',items:[profileModel.items[0],{id:namedProfile,name:'Bidi\u202e'}]}];
  show([pub,pvt]);
  for (const options of [null,...malformed,'private']) {
    if (options==='private') showProfiles(profileModel,'2');
    else if (options) showProfiles(options);
    ui.togglePalette();
    click('palette-mode-commands'); input('профили браузера'); key('Enter');
    click('pal-browser-profiles');
    assert.equal(by('browser-profile-panel').hidden,true);
    assert.equal(by('pal-browser-profiles').hidden,true);
    assert.equal(by('browser-profile-list').children.length,0);
    if (options!=='private') ui.togglePalette();
  }
  assert.ok(messages.every(m=>m.action!=='browserProfile'));
});
const sampleBookmark = {title:'Fixture bookmark',host:'fixture.test'};
const previewOf=(token,rows=[sampleBookmark],fields={})=>({
  token,newCount:rows.length,duplicateCount:0,skippedCount:0,remaining:0,rows,...fields});
function importFixture() {
  const context=setup(), {ui,click}=context;
  const pub=paletteTab('1','Fixture','fixture.test'), pvt=paletteTab('2','Private','private.test',{private:true});
  const show=(active='1',extra={})=>ui.tabs(snapshot(active,[pub,pvt],{browserProfiles:profileModel,...extra}));
  show();
  ui.page('https://fixture.test/old',false,false);
  click('library-open');
  return {...context,show};
}
test('Bookmark import chooser only stages a bounded read-only preview and Escape cancels exactly once',()=>{
  const {ui,by,click,events,document,messages,last}=importFixture();
  const pane=by('bookmark-import-preview'), rows=by('bookmark-import-rows');
  const hostile={title:'<img onerror=run()>',host:'fixture.test',src:'https://secret.test/path?secret=1'};
  ui.bookmarkImportPreview(previewOf('1'));
  assert.equal(pane.hidden,true);
  click('bookmark-import');
  assert.deepEqual(last(),{v:1,action:'bookmarkImport'});
  assert.equal(pane.hidden,true); // picker can return without a callback
  const before=messages.length;
  ui.bookmarkImportPreview(previewOf('1',[hostile],{newCount:3,duplicateCount:4,skippedCount:5,remaining:2}));
  assert.equal(pane.hidden,false);
  assert.equal(by('library-list').hidden,true);
  assert.match(by('bookmark-import-summary').textContent,/Новых: 3.*Дубликатов: 4.*Пропущено: 5/);
  assert.match(by('bookmark-import-note').textContent,/ещё 2/);
  assert.equal(rows.children[0].children[0].textContent,hostile.title);
  assert.equal(rows.children[0].children[0].children.length,0);
  assert.doesNotMatch(rows.textContent,/secret|path/);
  assert.equal(document.activeElement,by('bookmark-import-title'));
  assert.equal(messages.length,before); // no automatic Apply on receipt
  events.get('keydown')(paletteEvent('Escape'));
  assert.deepEqual(last(),{v:1,action:'bookmarkImportCancel',token:'1'});
  assert.equal(document.activeElement,by('bookmark-import'));
  assert.equal(pane.hidden,true);
  assert.equal(rows.children.length,0);
  assert.equal(by('bookmark-import-summary').textContent,'');
  click('bookmark-import-cancel'); by('bookmark-import-apply').onclick();
  assert.equal(messages.length,before+1);
});
test('Bookmark import only allows explicit Apply for the fresh receipt, including native replanning',()=>{
  const {ui,by,click,messages,last}=importFixture();
  const pane=by('bookmark-import-preview');
  click('bookmark-import');
  ui.bookmarkImportPreview(previewOf('1',[],{duplicateCount:4}));
  assert.equal(pane.hidden,false);
  assert.equal(by('bookmark-import-apply').disabled,true);
  const before=messages.length;
  by('bookmark-import-apply').onclick();
  assert.equal(messages.length,before);
  click('bookmark-import-cancel');
  click('bookmark-import');
  ui.bookmarkImportPreview(previewOf('2'));
  click('bookmark-import-apply');
  assert.deepEqual(last(),{v:1,action:'bookmarkImportApply',token:'2'});
  assert.equal(pane.hidden,true);
  const applied=messages.length;
  for (const token of ['2','1','003','bad','0']) ui.bookmarkImportPreview(previewOf(token));
  assert.equal(pane.hidden,true);
  by('bookmark-import-rows').scrollTop=80;
  ui.bookmarkImportPreview(previewOf('3',[{title:'Replanned',host:'replanned.test'}]));
  assert.equal(pane.hidden,false);
  assert.equal(by('bookmark-import-rows').scrollTop,0);
  assert.match(by('bookmark-import-rows').textContent,/Replanned/);
  assert.equal(messages.length,applied);
  click('bookmark-import-apply'); by('bookmark-import-apply').onclick();
  assert.deepEqual(last(),{v:1,action:'bookmarkImportApply',token:'3'});
  assert.equal(messages.length,applied+1);
});
test('Bookmark preview native clear erases consent without lowering the receipt high-water mark',()=>{
  const {ui,by,click,document,messages,last}=importFixture();
  click('bookmark-import');
  ui.bookmarkImportPreview(previewOf('10'));
  const before=messages.length;
  ui.bookmarkImportPreview(null);
  assert.equal(by('bookmark-import-preview').hidden,true);
  assert.equal(by('bookmark-import-rows').children.length,0);
  assert.equal(document.activeElement,by('bookmark-import'));
  by('bookmark-import-apply').onclick();
  assert.equal(messages.length,before);
  click('bookmark-import');
  ui.bookmarkImportPreview(previewOf('10'));
  assert.equal(by('bookmark-import-preview').hidden,true);
  ui.bookmarkImportPreview(previewOf('11'));
  assert.equal(by('bookmark-import-preview').hidden,false);
  click('bookmark-import-apply');
  assert.deepEqual(last(),{v:1,action:'bookmarkImportApply',token:'11'});
});
test('Bookmark preview rejects invalid display data and does not survive tab, navigation, profile or library transitions',()=>{
  const {ui,by,click,show,messages}=importFixture(), pane=by('bookmark-import-preview');
  click('bookmark-import');
  for (const malformed of [
    previewOf('1',[{title:'Injected',host:'test.invalid/path'}]),
    previewOf('1',Array(13).fill(sampleBookmark)),
    previewOf('1',[sampleBookmark],{newCount:2}),
    previewOf('1',[sampleBookmark],{duplicateCount:-1}),
  ]) ui.bookmarkImportPreview(malformed);
  assert.equal(pane.hidden,true);
  let token=1;
  for (const transition of [
    ()=>ui.page('https://fixture.test/new',false,false),
    ()=>show('1',{browserProfiles:{...profileModel,activeId:namedProfile}}),
    ()=>click('library-history'),
    ()=>click('library-close'),
    ()=>show('2',{activePrivate:true}),
  ]) {
    click('library-open'); click('library-bookmarks'); click('bookmark-import');
    ui.bookmarkImportPreview(previewOf(String(token++)));
    assert.equal(pane.hidden,false);
    transition();
    assert.equal(pane.hidden,true);
    assert.equal(by('bookmark-import-rows').textContent,'');
    const before=messages.length;
    ui.bookmarkImportPreview(previewOf(String(token)));
    by('bookmark-import-apply').onclick();
    assert.equal(pane.hidden,true);
    assert.equal(messages.length,before);
  }
  assert.ok(messages.every(m=>m.action!=='bookmarkImportApply'));
});

const counts=(active=0,done=0,failed=0,unclear=0)=>({active,done,failed,unclear});
test('Download summary distinguishes pending, done, failed and unclear without moving focus',()=>{
  const {ui,by,document,click,messages,last}=setup();
  const tabs=[paletteTab('1','Public','public.test')];
  const show=summary=>ui.tabs(snapshot('1',tabs,{downloadSummary:summary}));
  const btn=by('downloads'), badge=by('download-badge'), status=by('download-status'), address=by('address');
  address.focus(); address.value='editing';
  show(counts(3,2,1,4));
  assert.match(btn.attrs.get('aria-label'),/В процессе: 3.*Готово: 2.*Ошибки: 1.*Результат не подтверждён: 4/);
  assert.equal(btn.attrs.get('aria-label'),btn.title);
  assert.equal(badge.dataset.state,'active');
  assert.equal(badge.textContent,'3');
  const initial=status.textContent;
  show(counts(3,2,1,4));
  assert.equal(status.textContent,initial);
  for (const [summary,state,glyph] of [[counts(0,2,1,4),'failed','!'],
    [counts(0,2,0,4),'unclear','?'],[counts(0,2),'done','✓'],[counts(12,2),'active','9+']]) {
    show(summary);
    assert.equal(badge.dataset.state,state);
    assert.equal(badge.textContent,glyph);
  }
  assert.equal(document.activeElement,address);
  assert.equal(address.value,'editing');
  assert.equal(messages.length,0);
  click('downloads');
  assert.deepEqual(last(),{v:1,action:'downloads'});
});
test('Download palette summary stays keyboard searchable, clears in private and has one native activation',()=>{
  const pub=paletteTab('1','Public','public.test'), pvt=paletteTab('2','Private','private.test',{private:true});
  const {ui,by,click,show,input,key,search,selected,document,messages,last}=paletteFixture([pub,pvt]);
  show([pub,pvt],'1',{downloadSummary:counts(1,2,0,1)});
  ui.togglePalette(); click('palette-mode-commands'); input('не подтверждён');
  assert.equal(selected(),'pal-downloads');
  assert.match(by('pal-downloads').attrs.get('aria-label'),/Результат не подтверждён: 1/);
  assert.match(by('pal-downloads').textContent,/Неясно: 1/);
  show([pub,pvt],'1',{downloadSummary:counts(0,3,1,1)});
  assert.equal(selected(),'pal-downloads');
  assert.equal(document.activeElement,search);
  assert.match(by('pal-downloads').textContent,/Ошибки: 1/);
  key('Enter');
  assert.deepEqual(last(),{v:1,action:'downloads'});
  assert.equal(messages.length,1);
  show([pub,pvt],'2',{downloadSummary:counts(1,2,3,4),activePrivate:true});
  assert.equal(by('download-badge').hidden,true);
  assert.equal(by('download-badge').textContent,'');
  assert.equal(by('download-status').textContent,'');
  assert.doesNotMatch(by('downloads').attrs.get('aria-label'),/\d/);
  by('downloads').onclick(); // stale/forged controls do not open ordinary downloads
  ui.togglePalette(); click('palette-mode-commands'); click('pal-downloads');
  assert.equal(by('pal-downloads').hidden,true);
  assert.equal(by('pal-downloads').textContent,'Загрузки');
  assert.equal(messages.length,1);
});
test('Download summary degrades safely on legacy or malformed counters and does not leak unknown fields',()=>{
  const {ui,by,click,messages,last}=setup(), rows=[paletteTab('1','Public','public.test')];
  const run=downloadSummary=>ui.tabs(snapshot('1',rows,{downloadSummary}));
  run({...counts(1,1),path:'/secret/file',url:'https://test.invalid/object'});
  assert.doesNotMatch(by('download-status').textContent,/secret|https:/);
  for (const raw of [undefined,{active:3},counts(-1),counts(3.5),counts('3'),counts(99,2),counts(101)]) {
    run(raw);
    assert.equal(by('downloads').attrs.get('aria-label'),'Загрузки');
    assert.equal(by('download-badge').hidden,true);
    assert.equal(by('download-status').textContent,'');
  }
  run(counts());
  assert.equal(by('downloads').attrs.get('aria-label'),'В журнале этого окна пока нет загрузок');
  assert.equal(by('download-badge').hidden,true);
  run(undefined);
  click('downloads');
  assert.deepEqual(last(),{v:1,action:'downloads'});
  assert.equal(messages.length,1);
});
test('Settings arrows follow the category grid, close palette on native open and preserve edits on resize',()=>{
  const {ui,by,document,events,messages,last}=setup();
  const areas=[[0,0,920,92],[582,92,338,488]];
  assert.equal(ui.togglePalette(),true);
  ui.appearance(areas);
  assert.equal(by('palette-panel').hidden,true);
  assert.equal(document.activeElement,by('customize-close'));
  const categories=by('customize-tabs');
  by('cust-tab-start').focus();
  categories.onkeydown(paletteEvent('ArrowRight'));
  assert.equal(document.activeElement,by('cust-tab-clock'));
  assert.equal(by('cust-pane-clock').hidden,false);
  categories.testGridColumns='112px 112px';
  by('cust-tab-start').focus();
  categories.onkeydown(paletteEvent('ArrowDown'));
  assert.equal(document.activeElement,by('cust-tab-ui'));
  assert.equal(by('cust-pane-ui').hidden,false);
  categories.onkeydown(paletteEvent('End',{repeat:true}));
  assert.equal(document.activeElement,by('cust-tab-ui'));
  categories.onkeydown(paletteEvent('End'));
  assert.equal(document.activeElement,by('cust-tab-tools'));
  assert.equal(by('cust-pane-tools').hidden,false);
  categories.testGridColumns='71px'; // physical 80pt drawer stacks every category
  categories.onkeydown(paletteEvent('ArrowUp'));
  assert.equal(document.activeElement,by('cust-tab-ui'));
  categories.onkeydown(paletteEvent('End'));
  assert.equal(document.activeElement,by('cust-tab-tools'));
  const input=by('sp-tile-title');
  input.value='Not applied';
  input.focus();
  ui.appearance([[0,0,760,92],[496,92,264,440]]);
  events.get('keydown')(paletteEvent('Escape',{isComposing:true}));
  assert.equal(document.activeElement,input);
  assert.equal(input.value,'Not applied');
  assert.equal(messages.length,0);
  events.get('keydown')(paletteEvent('Escape'));
  assert.deepEqual(last(),{v:1,action:'closeAppearance',focus:true});
});
test('Long tab context menu scrolls in its own view and no unsupported mute action appears',()=>{
  const {ui,by,document,messages}=setup();
  const rows=[gt('1',undefined,{muted:false}),gt('2',undefined,{muted:true}),gt('3')];
  ui.tabs(snapshot('1',rows,{tabGroups:[record('12'),record('13')]}));
  const first=tabsOf(by('tabstrip'))[0], menu=by('tab-menu');
  first.getBoundingClientRect=()=>({left:18,bottom:52});
  menu.getBoundingClientRect=()=>({top:10,bottom:82});
  menu.clientHeight=72;
  const destinations=by('tab-group-options');
  first.oncontextmenu(actionKey());
  const target=destinations.children.at(-1);
  target.getBoundingClientRect=()=>({top:134,bottom:166});
  menu.onkeydown(paletteEvent('End'));
  assert.equal(document.activeElement,target);
  assert.equal(menu.scrollTop,84);
  menu.onkeydown(paletteEvent('Escape'));
  assert.equal(document.activeElement,first.children[0]);
  assert.equal(menu.hidden,true);
  assert.equal(messages.length,0);
  assert.equal(by('tab-menu-mute'),undefined);
  assert.doesNotMatch(html,/setTabMuted/);
});

const permOrigin = 'https://media.test';
const permRow = (kind,capture='none',canStop=false) => ({kind,capture,canStop});
const makePermission = (receipt='1',origin=permOrigin,rows=[permRow('camera'),permRow('microphone','unknown')],document='101') =>
  ({origin,receipt,rows,document});
function permissionFixture(placement='top',url=permOrigin+'/room') {
  const pub=paletteTab('1','Public','media.test'), pvt=paletteTab('2','Private','private.test',{private:true});
  const f=paletteFixture([pub,pvt],'1',placement);
  f.by('zoom').value='1';
  f.ui.page(url,false,false);
  const showPerm=(sitePermissions,sel='1',site={host:'media.test',zoom:1,keepLoaded:false})=>
    f.show([pub,pvt],sel,{site:sel==='1'?site:null,sitePermissions,activePrivate:sel==='2'});
  const viaSite=()=>{const z=f.by('zoom');z.value='permissions';z.onchange();};
  const viaPalette=()=>{
    if (f.by('palette-panel').hidden) f.ui.togglePalette();
    f.click('palette-mode-commands'); f.input('разрешения сайта'); f.key('Enter');
  };
  return {...f,showPerm,viaSite,viaPalette,pub,pvt};
}
function captureStops(by) {
  return by('site-permissions-rows').children.flatMap(row=>row.children.slice(2));
}

test('Site permission view shares the existing site menu in all four layouts and states honest limits',()=>{
  for (const placement of ['top','bottom','left','right']) {
    const {by,showPerm,viaSite,document,events,messages}=permissionFixture(placement);
    const panel=by('site-permissions-panel'), origin=by('site-permissions-origin');
    showPerm(makePermission());
    assert.equal(by('site-permissions-choice').hidden,false);
    by('zoom').focus();
    viaSite();
    assert.equal(by('zoom').value,'1');
    assert.equal(panel.hidden,false);
    assert.equal(origin.textContent,permOrigin);
    assert.equal(document.activeElement,by('site-permissions-scroll'));
    assert.deepEqual(by('site-permissions-rows').children.map(r=>[r.dataset.kind,r.dataset.capture,r.children[1].textContent]),
      [['camera','none','Не ведётся'],['microphone','unknown','Неизвестно']]);
    assert.equal(captureStops(by).length,0);
    events.get('keydown')(paletteEvent('Escape'));
    assert.equal(document.activeElement,by('zoom'));
    assert.equal(panel.hidden,true);
    assert.equal(origin.textContent,'');
    assert.equal(by('site-permissions-rows').children.length,0);
    assert.equal(messages.length,0);
  }
  assert.match(html,/Rustle отклоняет новые запросы камеры и микрофона, которые получает/);
  assert.match(html,/Системные разрешения не проверялись/);
  assert.match(html,/Захват относится ко всей вкладке/);
});

test('Site capture stop consumes exactly one receipt only after explicit button activation',()=>{
  const {by,showPerm,viaSite,messages,last}=permissionFixture();
  const active=[permRow('camera','active',true),permRow('microphone','muted',true)];
  showPerm(makePermission('5',permOrigin,active));
  viaSite();
  const [camera,mic]=captureStops(by);
  assert.match(camera.attrs.get('aria-label'),/камеры в этой вкладке/);
  assert.match(mic.attrs.get('aria-label'),/микрофона в этой вкладке/);
  camera.click(); mic.onclick();
  assert.deepEqual(last(),{v:1,action:'stopSiteCapture',id:'1',origin:permOrigin,receipt:'5',kind:'camera'});
  assert.equal(messages.length,1);
  assert.match(by('site-permissions-feedback').textContent,/пока не подтверждено/);
  assert.deepEqual(by('site-permissions-rows').children.map(r=>r.dataset.capture),['active','muted']);
  for (const forged of captureStops(by)) { forged.disabled=false; forged.onclick(); }
  assert.equal(messages.length,1);
  showPerm(makePermission('5',permOrigin,[permRow('camera','active'),permRow('microphone','muted')]));
  assert.equal(captureStops(by).length,0);
  showPerm(makePermission('6',permOrigin,[permRow('camera'),permRow('microphone','muted',true)]));
  assert.equal(by('site-permissions-feedback').textContent,'');
  const [newMic]=captureStops(by);
  assert.equal(newMic.disabled,false);
  assert.deepEqual(by('site-permissions-rows').children.map(r=>r.dataset.capture),['none','muted']);
  newMic.click();
  assert.deepEqual(last(),{v:1,action:'stopSiteCapture',id:'1',origin:permOrigin,receipt:'6',kind:'microphone'});
  assert.equal(messages.length,2);
});

test('Site permissions only expose the active private page via palette, with no ordinary site control leak',()=>{
  const {ui,by,showPerm,viaSite,viaPalette,messages,last}=permissionFixture();
  showPerm(makePermission('7'));
  viaSite();
  const host='http://private.test:8123';
  ui.page(host+'/private-room?token=not-shown',false,false);
  showPerm(makePermission('8',host,[permRow('camera','muted',true),permRow('microphone')]),'2');
  assert.equal(by('site-permissions-panel').hidden,true);
  assert.equal(by('site').hidden,true);
  assert.equal(by('site').attrs.get('aria-label'),'Настройки сайта');
  assert.equal(by('site-permissions-choice').disabled,true);
  viaSite();
  assert.equal(by('site-permissions-panel').hidden,true);
  viaPalette();
  assert.equal(by('site-permissions-panel').hidden,false);
  assert.equal(by('site-permissions-origin').textContent,host);
  assert.doesNotMatch(by('site-permissions-panel').textContent,/media\.test|private-room|token/);
  captureStops(by)[0].click();
  assert.deepEqual(last(),{v:1,action:'stopSiteCapture',id:'2',origin:host,receipt:'8',kind:'camera'});
  assert.equal(messages.length,1);
});

test('Site permission validation rejects malformed or mismatched origin, receipt and state; legacy remains unchanged',()=>{
  const {ui,by,showPerm,viaSite,viaPalette,messages}=permissionFixture();
  const bad=[
    makePermission('01'),makePermission('0'),makePermission('18446744073709551616'),
    makePermission('1','https://MEDIA.test'),makePermission('1',permOrigin+':443'),
    makePermission('1',permOrigin+'/'),makePermission('1',permOrigin+'?x=1'),
    makePermission('1','https://name:pass@media.test'),makePermission('1','https://other.test'),
    makePermission('1',permOrigin,[permRow('camera'),permRow('camera')]),
    makePermission('1',permOrigin,[permRow('camera','unknown',true),permRow('microphone')]),
    makePermission('1',permOrigin,[permRow('camera','active','true'),permRow('microphone')]),
    makePermission('1',permOrigin,[permRow('camera','enabled'),permRow('microphone')]),
    undefined
  ];
  for (const packet of bad) {
    showPerm(packet);
    viaSite();
    assert.equal(by('site-permissions-choice').hidden,true);
    assert.equal(by('site-permissions-panel').hidden,true);
  }
  viaPalette();
  assert.equal(by('pal-site-permissions').hidden,true);
  assert.equal(by('site-permissions-panel').hidden,true);
  assert.equal(by('zoom').attrs.get('aria-label'),'Масштаб сайта');
  assert.equal(messages.length,0);
  ui.togglePalette();
  const canonical='https://xn--bcher-kva.test:444';
  ui.page('https://bücher.test:444/catalog',false,false);
  showPerm(makePermission('9',canonical), '1', {host:'xn--bcher-kva.test',zoom:1,keepLoaded:false});
  viaPalette();
  assert.equal(by('site-permissions-origin').textContent,canonical);
  assert.equal(messages.length,1); // native Escape restore when no earlier Shell focus origin
});

test('Site permission receipts retire on navigation, scope loss or a same-address native invalidation',()=>{
  const f=permissionFixture(), {ui,by,showPerm,viaSite,messages}=f;
  const active=[permRow('camera','active',true),permRow('microphone','muted',true)];
  const pane=by('site-permissions-panel');
  showPerm(makePermission('10',permOrigin,active)); viaSite();
  const [stale] = captureStops(by);
  ui.page(permOrigin+'/another-document',false,false);
  stale.onclick();
  assert.equal(pane.hidden,true);
  showPerm(makePermission('10',permOrigin,active)); viaSite();
  assert.equal(pane.hidden,true);
  showPerm(makePermission('11',permOrigin,active)); viaSite();
  assert.equal(pane.hidden,false);
  let [staleSame] = captureStops(by);
  showPerm(undefined); // Rust withholds permissions during an exact-URL reload
  staleSame.onclick();
  showPerm(makePermission('11',permOrigin,active)); viaSite();
  assert.equal(pane.hidden,true);
  showPerm(makePermission('12',permOrigin,active)); viaSite();
  [staleSame] = captureStops(by);
  showPerm(makePermission('13','https://next.test',active)); // packet before page bridge
  staleSame.onclick();
  viaSite();
  assert.equal(pane.hidden,true);
  ui.page('https://next.test/lesson',false,false); viaSite();
  assert.equal(pane.hidden,false);
  assert.equal(by('site-permissions-origin').textContent,'https://next.test');
  ui.page('file:///tmp/example.html',false,false);
  assert.equal(pane.hidden,true);
  assert.equal(captureStops(by).length,0);
  assert.equal(messages.length,0);
});

test('Same-URL reload retires the open Site permissions view, while same-document refresh stays live',()=>{
  const {by,showPerm,viaSite,messages}=permissionFixture();
  const pane=by('site-permissions-panel');
  const ongoing=[permRow('camera','active',true),permRow('microphone')];
  showPerm(makePermission('20',permOrigin,ongoing,'91')); viaSite();
  assert.equal(pane.hidden,false);
  const [stale]=captureStops(by);
  // TTL refresh and capture readback are not reloads.
  const refreshed=[permRow('camera','muted',true),permRow('microphone')];
  showPerm(makePermission('21',permOrigin,refreshed,'91'));
  assert.equal(pane.hidden,false);
  assert.equal(by('site-permissions-rows').children[0].dataset.capture,'muted');
  stale.onclick();
  assert.equal(messages.length,0);
  const [oldDocument]=captureStops(by);
  // Native reload emits a new document marker, even with no .page() callback.
  showPerm(makePermission('22',permOrigin,[permRow('camera'),permRow('microphone')],'92'));
  assert.equal(pane.hidden,true);
  assert.equal(by('site-permissions-rows').children.length,0);
  assert.equal(by('site-permissions-origin').textContent,'');
  oldDocument.onclick();
  assert.equal(messages.length,0);
  viaSite();
  assert.equal(pane.hidden,false);
  assert.equal(captureStops(by).length,0);
  // A wire receipt cannot be rebound to a new document.
  showPerm(makePermission('22',permOrigin,ongoing,'93'));
  assert.equal(pane.hidden,true);
  assert.equal(by('site-permissions-choice').disabled,true);
});
test('Legacy Site permission snapshots are read-only without a valid document marker',()=>{
  const {showPerm,by,viaSite,messages}=permissionFixture();
  const pane=by('site-permissions-panel');
  const old=makePermission('30',permOrigin,[permRow('camera','active',true),permRow('microphone','muted',true)]);
  delete old.document;
  showPerm(old); viaSite();
  assert.equal(pane.hidden,false);
  assert.equal(by('site-permissions-rows').children[0].dataset.capture,'active');
  assert.equal(captureStops(by).length,0);
  showPerm({...old,receipt:'31'});
  assert.equal(pane.hidden,true);
  showPerm({...old,receipt:'32',document:'0'}); viaSite();
  assert.equal(pane.hidden,true);
  assert.equal(messages.length,0);
});

const splitOp=(op,fields)=>({v:1,action:'splitView',op,...fields});
const liveTab=(id,fields={})=>({id,title:'Tab '+id,private:false,canPin:true,canSplit:true,...fields});
function splitPacket(placement='top',extra={}) {
  const chrome={
    top:{x:0,y:0,width:920,height:92},bottom:{x:0,y:488,width:920,height:92},
    left:{x:0,y:0,width:240,height:580},right:{x:680,y:0,width:240,height:580},
  }[placement];
  const vertical=placement==='left'||placement==='right';
  const x=placement==='left'?240:0, y=placement==='top'?92:0;
  const width=vertical?680:920, height=vertical?580:488;
  const permille=extra.permille??500, track=width-12, aw=track*permille/1000;
  return {receipt:'1',leftId:'1',rightId:'2',chrome,
    left:{x,y,width:aw,height},right:{x:x+aw+12,y,width:track-aw,height},
    gutter:{x:x+aw,y,width:12,height},permille,min:350,max:650,suspended:false,...extra};
}
function splitFixture(placement='top',tabs=[liveTab('1'), liveTab('2')]) {
  const f=paletteFixture(tabs,'1',placement);
  const gutter=f.by('split-gutter');
  const emit=extra=>{
    const packet=splitPacket(placement,extra);
    if (packet.gutter) {
      const g=packet.gutter;
      gutter.getBoundingClientRect=()=>({left:g.x,right:g.x+g.width,top:g.y,bottom:g.y+g.height});
    }
    f.ui.splitLayout(packet);
    return packet;
  };
  const start=()=>{
    f.ui.togglePalette(); f.click('palette-mode-commands'); f.input('разделить окно'); f.key('Enter');
  };
  const end=()=>{
    f.ui.togglePalette(); f.click('palette-mode-commands'); f.input('выйти из разделения'); f.key('Enter');
  };
  const pointer=(action,x,y,extra={})=>{
    const e={clientX:x,clientY:y,pointerId:7,button:0,buttons:1,pointerType:'mouse',isPrimary:true,
      preventDefault(){this.prevented=true;},...extra};
    gutter[action==='lostpointercapture'?'onlostpointercapture':'onpointer'+action](e);return e;
  };
  const frame=()=>{
    for(const [id,callback] of [...f.frames]){f.frames.delete(id);callback(16);}
  };
  const menu=(row)=>{row.getBoundingClientRect=()=>({left:35,bottom:52});row.oncontextmenu(actionKey());};
  return {...f,tabs,gutter,emit,start,end,pointer,frame,menu};
}
test('Split picker selects only a second confirmed ordinary live tab and leaves native layout authoritative',()=>{
  const a=liveTab('1'), b=liveTab('2'), c=liveTab('3',{canSplit:false}), d=liveTab('4',{private:true});
  const stale=liveTab('5',{unloaded:true});
  const {ui,show,by,search,results,start,key,messages,last,gutter}=splitFixture('top',[a,b,c,d,stale]);
  start();
  assert.equal(search.placeholder,'Вкладка справа');
  assert.match(search.attrs.get('aria-label'),/слева: Tab 1/);
  assert.deepEqual(results.children.map(x=>x.id),['palette-tab-2']);
  key('Enter');
  assert.deepEqual(last(),splitOp('open',{leftId:'1',rightId:'2'}));
  assert.equal(gutter.hidden,true);
  start();
  const oldResult=results.children[0];
  show([a,b,c,d,stale],'4',{activePrivate:true});
  oldResult.click();
  key('Enter');
  assert.equal(messages.length,1);
  ui.togglePalette();
  assert.equal(by('pal-split-open').hidden,true);
});
test('Split tab menu binds the explicit current left tab; an old context cannot open a changed pair',()=>{
  const f=splitFixture('top',[liveTab('1'),liveTab('2'),liveTab('3',{canSplit:false})]);
  const {by,show,tabs,menu,click,messages,last}=f;
  const [a,b,c]=tabsOf(by('tabstrip'));
  menu(c);
  assert.equal(by('tab-menu-split-open').hidden,true);
  by('tab-menu-split-open').onclick();
  assert.equal(messages.length,0);
  menu(b);
  assert.equal(by('tab-menu-split-open').hidden,false);
  show(tabs,'2');
  by('tab-menu-split-open').onclick();
  assert.equal(messages.length,0);
  show(tabs,'1');
  menu(a);
  assert.equal(by('tab-menu-split-open').hidden,true);
  menu(b); click('tab-menu-split-open');
  assert.deepEqual(last(),splitOp('open',{leftId:'1',rightId:'2'}));
});
test('Split uses the native Chrome and gutter in all four orientations; active side uses existing selectTab',()=>{
  for (const placement of ['top','bottom','left','right']) {
    const f=splitFixture(placement), {by,emit,gutter,show,tabs,last,messages,document,menu,click}=f;
    const p=emit({receipt:'10'}), [left,right]=tabsOf(by('tabstrip'));
    assert.equal(document.body.dataset.split,'visible');
    assert.equal(gutter.hidden,false);
    assert.match(gutter.attrs.get('style'),new RegExp('left:'+p.gutter.x+'px'));
    assert.match(by('split-geometry-style').textContent,new RegExp('--split-y:'+p.chrome.y+'px'));
    assert.equal(gutter.attrs.get('aria-valuenow'),'50');
    assert.equal(left.dataset.splitPane,'left');
    assert.equal(right.dataset.splitPane,'right');
    assert.equal(left.children[0].children.at(-1).textContent,'Л');
    assert.match(right.children[0].attrs.get('aria-label'),/правая область/);
    right.children[0].click();
    assert.deepEqual(last(),{v:1,action:'selectTab',id:'2'});
    show(tabs,'2');
    assert.equal(right.children[0].attrs.get('aria-pressed'),'true');
    assert.equal(left.children[0].attrs.get('aria-pressed'),'false');
    menu(right);
    assert.equal(by('tab-menu-split-close').hidden,false);
    click('tab-menu-split-close');
    assert.deepEqual(last(),splitOp('close',{receipt:'10'}));
    assert.equal(messages.length,2);
  }
});
test('Split gutter drag sends coalesced ratios, retains capture across live updates and Escape restores only current pair',()=>{
  const f=splitFixture(), {gutter,emit,pointer,frame,events,windowEvents,messages,last}=f;
  let p=emit({receipt:'10'});
  const x=p.gutter.x+5, y=p.gutter.y+20;
  pointer('down',x-30,y);
  assert.equal(gutter.hasPointerCapture(7),false);
  pointer('down',x,y);
  assert.equal(gutter.hasPointerCapture(7),true);
  pointer('move',x+30,y);
  pointer('move',x+45,y);
  assert.equal(messages.length,0);
  frame();
  const expected=500+Math.round(45*1000/(p.left.width+p.right.width));
  assert.deepEqual(last(),splitOp('resize',{receipt:'10',permille:expected}));
  p=emit({receipt:'10',permille:expected});
  assert.equal(gutter.hasPointerCapture(7),true); // its own reposition is not an external resize
  pointer('move',x+1000,y); frame();
  assert.deepEqual(last(),splitOp('resize',{receipt:'10',permille:650}));
  events.get('keydown')(paletteEvent('Escape'));
  assert.deepEqual(last(),splitOp('resize',{receipt:'10',permille:500}));
  assert.equal(gutter.hasPointerCapture(7),false);
  p=emit({receipt:'11'}); const at=p.gutter.x+4;
  pointer('down',at,y); pointer('move',at-80,y); frame();
  assert.equal(last().receipt,'11');
  const count=messages.length;
  emit({receipt:'12'});
  assert.equal(gutter.hasPointerCapture(7),false);
  pointer('up',1000,y); frame();
  assert.equal(messages.length,count);
  const fresh=emit({receipt:'13'}), pos=fresh.gutter.x+3;
  pointer('down',pos,y); pointer('move',pos+100,y);
  pointer('lostpointercapture',pos+100,y); frame();
  assert.equal(messages.length,count);
  pointer('down',pos,y); pointer('move',pos+100,y);
  windowEvents.get('blur')(); frame();
  assert.equal(messages.length,count);
});
test('Split keyboard uses current clamped range only with focus, and right sizing never sends a tab change',()=>{
  const {gutter,emit,last,messages,by}=splitFixture();
  emit({receipt:'42',permille:580,min:360,max:640});
  by('address').focus();
  gutter.onkeydown(paletteEvent('Home'));
  assert.equal(messages.length,0);
  gutter.focus();
  gutter.onkeydown(paletteEvent('ArrowLeft'));
  assert.deepEqual(last(),splitOp('resize',{receipt:'42',permille:570}));
  gutter.onkeydown(paletteEvent('End'));
  assert.deepEqual(last(),splitOp('resize',{receipt:'42',permille:640}));
  gutter.onkeydown(paletteEvent('Home'));
  assert.deepEqual(last(),splitOp('resize',{receipt:'42',permille:360}));
  gutter.onkeydown(paletteEvent('ArrowRight',{metaKey:true}));
  assert.equal(messages.length,3);
});
test('Split suspension preserves pane markers and collapsed-group identity, but no gutter or stale resize',()=>{
  const group=record('11','Group',{collapsed:true});
  const tabs=[liveTab('1',{groupId:'11'}),liveTab('2',{groupId:'11'})];
  const {ui,emit,by,show,tabs:rows,gutter,end,messages,last}=splitFixture('left',tabs);
  show(rows,'1',{tabGroups:[group]});
  const [one,two]=tabsOf(by('tabstrip'));
  assert.equal(two.hidden,true);
  const p=emit({receipt:'7'});
  assert.equal(two.hidden,false);
  emit({receipt:'8',suspended:true,gutter:null,right:null,left:{...p.left,width:80}});
  assert.equal(gutter.hidden,true);
  assert.equal(one.dataset.splitPane,'left');
  assert.equal(two.dataset.splitPane,'right');
  assert.match(by('split-note').textContent,/приостановлено/);
  end();
  assert.deepEqual(last(),splitOp('close',{receipt:'8'}));
  const count=messages.length;
  ui.splitLayout(null);
  assert.equal(one.dataset.splitPane,undefined);
  assert.equal(two.hidden,true);
  emit({receipt:'8'});
  assert.equal(gutter.hidden,true);
  assert.equal(messages.length,count);
});

test('Split rejects overlapping/foreign and stale geometry, and ordinary selection outside the pair clears it',()=>{
  const tabs=[liveTab('1'),liveTab('2'),liveTab('3'),liveTab('4',{private:true})];
  const {ui,emit,show,gutter,by,document,messages}=splitFixture('top',tabs);
  emit({receipt:'1',gutter:{x:5,y:0,width:12,height:100}});
  assert.equal(gutter.hidden,true);
  emit({receipt:'2',rightId:'4'});
  assert.equal(gutter.hidden,true);
  emit({receipt:'3'});
  assert.equal(gutter.hidden,false);
  ui.appearance([[0,0,920,92],[582,92,338,488]]);
  assert.equal(gutter.hidden,true);
  ui.appearance(null);
  assert.equal(gutter.hidden,false);
  show(tabs,'3');
  assert.equal(gutter.hidden,true);
  assert.equal(document.body.dataset.split,undefined);
  emit({receipt:'3'});
  assert.equal(gutter.hidden,true);
  show(tabs,'1');
  emit({receipt:'4'});
  show(tabs,'4',{activePrivate:true});
  assert.equal(gutter.hidden,true);
  assert.equal(by('split-note').textContent,'');
  assert.equal(messages.length,0);
});

test('media controls use the background document and discard stale menu requests',()=>{
  const {ui,by,click,last,messages}=setup();
  const first={id:'1',title:'One'};
  const video={id:'2',title:'Two',document:'7:9',media:{audible:true,video:true}};
  ui.tabs(snapshot('1',[first,video]));
  const row=by('tabstrip').children[1];
  row.getBoundingClientRect=()=>({left:20,bottom:40});
  row.children[2].click();
  assert.deepEqual(last(),{v:1,action:'tabMedia',id:'2',document:'7:9',op:'mute'});
  row.oncontextmenu({preventDefault(){},stopPropagation(){}});
  assert.equal(by('tab-pip').hidden,false);
  click('tab-pip');
  assert.deepEqual(last(),{v:1,action:'tabMedia',id:'2',document:'7:9',op:'pip'});
  row.oncontextmenu({preventDefault(){},stopPropagation(){}});
  ui.tabs(snapshot('1',[first,{...video,document:'7:10',media:{muted:true}}]));
  const count=messages.length;
  click('tab-pip');
  assert.equal(messages.length,count);
  row.children[2].click();
  assert.deepEqual(last(),{v:1,action:'tabMedia',id:'2',document:'7:10',op:'restore'});
});
test('recent queries use only recognized search visits and preserve opaque history row IDs',()=>{
  const {ui,by,click,messages}=setup();
  click('library-open');click('library-queries');
  ui.library(state('history',[
    row('1-1','other','https://google.com.other.test/search?q=bad'),
    row('1-2','search','https://www.google.com/search?q=%D0%BA%D0%BE%D1%82+abc'),
    row('1-3','search','https://duckduckgo.com/?q=second'),
  ]));
  const list=by('library-list');
  assert.equal(list.children.length,2);
  by('library-search').value='кот abc';by('library-search').oninput();
  assert.equal(list.children.length,1);
  assert.equal(list.children[0].children[0].children[0].textContent,'кот abc');
  list.children[0].children[0].click();
  assert.deepEqual(messages.at(-2),{v:1,action:'libraryOpen',kind:'history',id:'1-2'});
});

test('first address click selects all, a second click and a drag keep the selection',()=>{
  const {by,document}=setup(),target=by('address');
  let selected=0;
  target.select=()=>selected++;
  for(const [active,x] of [[null,5],[target,5],[null,32]]) {
    document.activeElement=active;
    target.onmousedown({button:0,target,clientX:5});
    document.activeElement=target;
    target.onclick({target,clientX:x,detail:1});
  }
  assert.equal(selected,1);
});
test('manager and system popup keep toolbar, reject stale choice and use selected tab',()=>{
  const {ui,by,click,last}=setup();
  ui.tabs(snapshot('1',[{id:'1',title:'A',canPin:true},{id:'2',title:'B',canPin:true}],{nativePopup:true,managerEnabled:true}));
  click('library-open');assert.deepEqual(last(),{v:1,action:'manager',value:'bookmarks'});
  ui.library({...state('bookmarks',[]),managed:true,folders:['QA']});
  assert.notEqual(by('chrome').hidden,true);
  assert.equal(by('library').hidden,false);
  click('toggle-bar');assert.equal(last().action,'toggleBar');
  click('library-history');assert.deepEqual(last(),{v:1,action:'manager',value:'history'});
  const tab=by('tabstrip').children[1];
  tab.getBoundingClientRect=()=>({left:0,bottom:32});
  tab.oncontextmenu({isTrusted:true,preventDefault(){}});
  const popup=last();assert.equal(popup.action,'tabPopup');
  ui.tabChoice(popup.serial-1,0);assert.equal(last(),popup);
  ui.tabChoice(popup.serial,0);assert.deepEqual(last(),{v:1,action:'setTabPinned',id:'2',pinned:true});
});

test('Windows caption follows top layout, uses untargeted commands and restores the maximized window',()=>{
  const {ui,by,click,last,messages}=setup();
  const show = fields => ui.tabs(snapshot('1',[{id:'1',title:'A'}],fields));
  show({windowsCaption:true,maximized:true});
  assert.equal(by('windows-caption').hidden,false);
  assert.equal(by('win-zoom').title,'Восстановить');
  for(const [id,action] of [['win-min','minimizeWindow'],['win-zoom','zoomWindow'],['win-close','closeWindow']]){
    click(id);
    assert.deepEqual(last(),{v:1,action});
  }
  const tab=by('tabsrow');
  tab.onpointerdown({target:tab,button:0,pointerId:7,screenX:10,screenY:10});
  tab.onpointermove({pointerId:7,screenX:14,screenY:12});
  assert.deepEqual(last(),{v:1,action:'dragWindow'});
  show({windowsCaption:true,placement:'right'});
  assert.equal(by('windows-caption').hidden,true);
  const n=messages.length;
  click('win-close');
  assert.equal(messages.length,n);
});
test('tab shape survives a theme change and falls back for old preferences',()=>{
  const {ui,click,document,last}=setup();
  click('shape-round');
  assert.equal(last().toolbar.tabShape,'round');
  click('theme-dark');
  assert.equal(last().toolbar.tabShape,'round');
  const saved=last().toolbar;
  click('shape-straight');
  assert.equal(document.body.dataset.tabShape,'straight');
  ui.preferences(saved);
  assert.equal(document.body.dataset.tabShape,'round');
  ui.preferences({...saved,tabShape:undefined});
  assert.equal(document.body.dataset.tabShape,'theme');
});

test('Windows sponsor skipping is independent of the network filter and absent in private tabs',()=>{
  const {ui,by,document,last,messages}=setup();
  document.body.dataset.rustlePlatform='windows';
  const show = priv => ui.tabs(snapshot('1',[{id:'1',title:'Video',private:priv}],{
    activePrivate:priv, adblock:{state:'ready',platform:'preview',network:false,sponsor:priv?null:true,youtube:false}
  }));
  show(false);
  assert.equal(by('shieldSponsor').hidden,false);
  assert.equal(by('shieldSponsor').disabled,false);
  assert.equal(by('shieldYoutube').hidden,true);
  by('shield').value='sponsor'; by('shield').onchange();
  assert.deepEqual(last(),{v:1,action:'adblockToggle',layer:'sponsor',enabled:false});
  show(true);
  const n=messages.length;
  by('shield').value='sponsor'; by('shield').onchange();
  assert.equal(messages.length,n);
});

test('update controls only send fixed operations, never links or paths',()=>{
  const {ui,by,click,last,messages}=setup();
  ui.updateInfo({version:'0.1.0',build:123,available:124,enabled:true,status:'Ready'});
  assert.equal(by('release-info').hidden,false);
  click('release-check');
  assert.deepEqual(last(),{v:1,action:'updates',op:'check'});
  click('release-apply');
  assert.deepEqual(last(),{v:1,action:'updates',op:'install'});
  by('release-auto').checked=false;
  by('release-auto').onchange();
  assert.deepEqual(last(),{v:1,action:'updates',op:'disable'});
  ui.tabs(snapshot('1',[{id:'1',title:'P',private:true}],{activePrivate:true}));
  assert.equal(by('release-info').hidden,true);
  const n=messages.length;
  click('release-apply');click('release-check');
  assert.equal(messages.length,n);
});

test('bookmark manager reopens on all folders and a space change clears old bar buttons',()=>{
  const {ui,by,last}=setup();
  ui.tabs(snapshot('1',[{id:'1',title:'A'}],{managerEnabled:true}));
  const books={...state('bookmarks',[{...row('1-1','Project'),folder:'Work'}]),managed:true,folders:['Work']};
  ui.library(books);
  by('folder-filter').value='';
  ui.library({...books,visible:false,rows:[]});
  ui.library(books);
  assert.equal(by('folder-filter').value,'*');
  assert.equal(by('library-list').children.length,1);
  ui.bar(['School']);
  ui.bar(['Project','Docs']);
  const strip=by('bookmark-bar');
  assert.equal(strip.children.length,2);
  strip.children[1].click();
  assert.deepEqual(last(),{v:1,action:'barOpen',index:1});
  ui.bar([]);
  assert.equal(strip.hidden,true);
  assert.equal(strip.children.length,0);
});

test('bookmark folders preserve original indices, discard stale choices and accept only raster icons',()=>{
  const {ui,by,last}=setup();
  ui.tabs(snapshot('1',[{id:'1',title:'A'}],{nativePopup:true,managerEnabled:true}));
  const icon='data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABgAAAAYCAYAAADgdz34AAAAJUlEQVR4nGMoXbrgPy0xw6gFoxaMWjBqwagFoxaMWjBqwdCwAACBviCbEr7taAAAAABJRU5ErkJggg==';
  const rows=[{label:'A',group:'Projects'},{label:'Home',icon},{label:'B',group:'Projects'},{label:'Blocked',icon:'https://example.org/icon.png'}];
  ui.bar(rows);
  const strip=by('bookmark-bar');
  assert.equal(strip.children.length,3);
  assert.equal(strip.children[1].children[0].src,icon);
  assert.equal(strip.children[2].children.length,0);
  strip.children[0].click();
  const popup=last();
  assert.deepEqual(popup.labels,['A','B']);
  ui.tabChoice(popup.serial,1);
  assert.deepEqual(last(),{v:1,action:'barOpen',index:2});
  strip.children[0].click();
  ui.tabChoice(last().serial,0);
  assert.deepEqual(last(),{v:1,action:'barOpen',index:0});
  strip.children[0].click();
  const stale=last();
  ui.bar([]);
  ui.tabChoice(stale.serial,0);
  assert.equal(last(),stale);
});

test('ordered initials rank below exact matches and do not cross fields',()=>{
  const {ui,input,results}=paletteFixture([
    paletteTab('1','YouTube','video.test'),paletteTab('2','YTB','exact.test'),paletteTab('3','Yt','b.test')]);
  ui.togglePalette();
  input('ytb');
  assert.deepEqual(results.children.map(n=>n.id),['palette-tab-2','palette-tab-1']);
});

test('translation switches from package bytes to page progress and clears on navigation',()=>{
  const {ui,by}=setup('MacIntel');
  ui.status('Загружаю пакет · 72%');
  assert.equal(by('translation-progress').hidden,false);
  assert.equal(by('translation-bar').value,72);
  assert.equal(by('translation-short').textContent,'Загрузка');
  ui.status('Перевожу страницу · 0%');
  assert.equal(by('hint').textContent,'');
  assert.equal(by('translation-label').textContent,'Перевожу страницу');
  assert.equal(by('translation-bar').value,0);
  ui.status('Перевожу страницу · 100%');
  assert.equal(by('translation-percent').textContent,'100%');
  ui.status('Переведено');
  assert.equal(by('translation-progress').hidden,true);
  assert.equal(by('hint').textContent,'Переведено');
  ui.status('Перевожу выделение · 30%');
  assert.equal(by('translation-short').textContent,'Перевод');
  ui.page('https://example.test/',false,false);
  assert.equal(by('translation-progress').hidden,true);
});

test('page tools send current ID only and ignore private tabs',()=>{
  const {ui,click,by,messages,last}=setup('MacIntel');
  ui.tabs(snapshot('7',[paletteTab('7','Example','example.test')]));
  ui.page('https://example.test/',false,false);
  assert.equal(by('translate-page').hidden,false);
  click('translate-page');
  assert.deepEqual(last(),{v:1,action:'browserTool',id:'7',op:'translate',selection:false});
  by('translate-page').oncontextmenu({preventDefault(){}});
  assert.equal(last().selection,true);
  click('shot-page');
  assert.deepEqual(last(),{v:1,action:'browserTool',id:'7',op:'page'});
  click('shot-viewport');
  assert.equal(last().op,'viewport');
  click('read-page');
  assert.equal(last().op,'reader');
  click('tool-export');
  assert.equal(last().op,'export');
  ui.appearance([[0,0,920,92],[582,92,338,488]]);
  click('cust-tab-tools');
  assert.equal(last().op,'sets');
  by('set-name').value='Study';by('set-tags').value='math';by('set-color').value='blue';
  click('set-save');
  assert.deepEqual(last(),{v:1,action:'browserTool',id:'7',op:'saveSet',name:'Study',tags:'math',color:'blue'});
  const row={name:'<test>',tags:'math',color:'blue',count:2,key:'55'};
  ui.tabSets('7',[row]);
  assert.match(by('saved-sets').textContent,/<test>/);
  by('set-find').value='other';by('set-find').oninput();
  assert.doesNotMatch(by('saved-sets').textContent,/<test>/);
  ui.tabs(snapshot('8',[{id:'8',title:'Private',private:true}],{activePrivate:true}));
  const count=messages.length;
  assert.equal(by('translate-page').hidden,true);click('translate-page');
  ui.tabSets('7',[row]);click('tool-export');click('shot-page');
  assert.equal(messages.length,count);
  assert.equal(by('saved-sets').children.length,0);
});

test('toolbar moves one button and matcher rows are text only',()=>{
  const {ui,click,by,last}=setup('MacIntel');
  by('tool-move').value='downloads';click('tool-after');
  assert.ok(last().toolbar.order.indexOf('downloads')>last().toolbar.order.indexOf('ai'));
  const adblock={state:'ready',platform:'macos',network:true,estimate:2,
    matches:[['tracker.test','script'],['tracker.test','script']]};
  ui.tabs(snapshot('1',[{id:'1',title:'Example'}],{adblock}));
  assert.match(by('rule-log').textContent,/tracker.test · script × 2/);
});

test('tab preview waits, cancels on leave and covers sleeping tabs and skips private tabs',()=>{
  const {ui,by,timers,last}=setup('MacIntel');
  ui.tabs(snapshot('1',[{id:'1',title:'A',canPin:true},{id:'2',title:'B',canPin:true,unloaded:true},
    {id:'3',title:'C',canPin:true,private:true}],{nativePopup:true}));
  const [row,sleep,priv]=by('tabstrip').children;
  priv.onpointerenter({});assert.ok(!timers.has(550));
  sleep.onpointerenter({});assert.ok(timers.has(550));sleep.onpointerleave();
  row.getBoundingClientRect=()=>({left:30,width:120});
  row.onpointerenter({});row.onpointerleave();assert.ok(!timers.has(550));
  row.onpointerenter({});timers.get(550)();
  assert.deepEqual(last(),{v:1,action:'tabPreview',id:'1',anchor:90});
  row.onpointerleave();assert.deepEqual(last(),{v:1,action:'tabPreview',id:null});
});

test('Mac memory controls send scoped commands and stop polling on close',()=>{
  const {ui,click,by,messages,last,timers}=setup('MacIntel');
  ui.tabs(snapshot('7',[paletteTab('7','Example','example.test')]));
  ui.appearance([[0,0,920,92],[582,92,338,488]]);
  click('cust-tab-tools');
  assert.ok(messages.some(m=>m.op==='memory'));
  const data={total:20971520,settings:{mode:'eco',limit:1024},rows:[{id:'7',live:true,bytes:10485760}]};
  ui.memory('8',data);
  assert.equal(by('memory-tasks').children.length,0);
  ui.memory('7',data);
  assert.match(by('memory-tasks').textContent,/10 МиБ/);
  by('memory-mode').value='fast';
  ui.memory('7',data);
  click('memory-save');
  assert.deepEqual(last(),{v:1,action:'browserTool',id:'7',op:'memorySave',settings:{mode:'fast',limit:1024}});
  click('memory-free');
  assert.equal(last().op,'memoryFree');
  assert.ok(timers.has(3000));
  ui.appearance(null);
  assert.equal(timers.has(3000),false);
  assert.equal(by('memory-tasks').children.length,0);
});

test('Mac profile cache ignores stale estimates and clears only on explicit click',()=>{
  const {ui,click,by,messages,last}=setup('MacIntel');
  ui.tabs(snapshot('7',[paletteTab('7','Example','example.test')]));
  ui.appearance([[0,0,920,92],[582,92,338,488]]);
  click('cust-tab-tools');
  const {request}=messages.filter(m=>m.op==='cacheSize').at(-1);
  assert.ok(!messages.some(m=>m.op==='cacheClear'));
  ui.cacheSize('8',request,1048576,false);
  assert.equal(by('cache-clear').disabled,true);
  ui.cacheSize('7',request,2097152,false);
  assert.match(by('cache-size').textContent,/2 МиБ/);
  click('cache-clear');
  assert.deepEqual(last(),{v:1,action:'browserTool',id:'7',op:'cacheClear',request:request+1});
  ui.cacheSize('7',request,2097152,false);
  assert.equal(by('cache-clear').disabled,true);
  ui.cacheSize('7',request+1,0,true);
  assert.match(by('cache-size').textContent,/очищен · 0 МиБ/);
  ui.appearance(null);
  ui.cacheSize('7',request+1,0,true);
  assert.equal(by('cache-size').textContent,'');
});
