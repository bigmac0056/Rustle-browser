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
  focus() { if (this.document) this.document.activeElement=this; }
}
function setup() {
  const elements = new Map(), messages = [];
  for (const m of html.matchAll(/<(\w+)\b[^>]*?\bid="([^"]+)"([^>]*)>/g)) {
    const n=new Element(m[1]); n.id=m[2]; n.staticNode=true;
    n.hidden=/\bhidden\b/.test(m[3]); n.disabled=/\bdisabled\b/.test(m[3]); elements.set(m[2],n);
  }
  const by=id=>elements.get(id);
  const allowed = new Set('button div p span option img'.split(' '));
  const events = new Map();
  const document = {body:new Element('body'),hasFocus:()=>true,getElementById:by,addEventListener:(evt,fn)=>events.set(evt,fn),
    createElement(tag) { assert.ok(allowed.has(tag),'unexpected element: '+tag); const n=new Element(tag); n.document=document; return n; },
    createDocumentFragment:()=>new Element('fragment')};
  for (const n of elements.values()) n.document=document;
  const windowEvents=new Map(), frames=new Map();
  let frame=0;
  const window={ipc:{postMessage:raw=>messages.push(JSON.parse(raw))},innerWidth:680,innerHeight:480,
    addEventListener:(evt,fn)=>windowEvents.set(evt,fn),
    requestAnimationFrame(fn) { frames.set(++frame,fn); return frame; },
    cancelAnimationFrame(id) { frames.delete(id); }
  };
  vm.runInNewContext(script,{window,document,URL,atob},{filename:'shell.html',timeout:1500});
  assert.deepEqual(messages.pop(),{v:1,action:'ready'});
  const ui=window.rustleUi, click=id=>by(id).click();
  return {document,ui,by,click,messages,events,windowEvents,frames,last:()=>messages.at(-1)};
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
  for(const id of ['library-open','ai-open','downloads','bookmark-add','shield','reopenTab']) {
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
      assert.equal(by(name).attrs.get('aria-pressed'),'false');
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

function reorderFixture(placement, tabs) {
  const context=setup();
  const {ui,by,document,events,frames}=context;
  const vertical=placement==='left'||placement==='right';
  const box=(x,y,w,h)=>({left:x,right:x+w,top:y,bottom:y+h});
  const pins=by('pins'), regular=by('tabstrip');
  const draw=(container,area) => {
    container.getBoundingClientRect=()=>area;
    container.clientWidth=area.right-area.left;container.clientHeight=area.bottom-area.top;
    container.children.forEach((row,i) => {
      row.getBoundingClientRect=()=>vertical
        ? box(area.left,area.top+i*28-container.scrollTop,110,26)
        : box(area.left+i*64-container.scrollLeft,area.top,60,26);
    });
    container.scrollWidth=vertical ? container.clientWidth : container.children.length*64;
    container.scrollHeight=vertical ? container.children.length*28 : container.clientHeight;
  };
  function show(order=tabs, nextPlacement=placement) {
    ui.tabs(snapshot(tabs[0].id,order,{placement:nextPlacement}));
    draw(pins,vertical ? box(8,25,110,65) : box(8,25,120,26));
    draw(regular,vertical ? box(8,102,110,110) : box(135,25,180,26));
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
