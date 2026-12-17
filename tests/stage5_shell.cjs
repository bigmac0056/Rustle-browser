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
  constructor(tag) { this.tag=tag; this.children=[]; this.attrs=new Map(); this.dataset={}; this.value=''; this.raw=''; }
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
  scrollIntoView() {}
  focus() {}
}
function setup() {
  const elements = new Map(), messages = [];
  for (const m of html.matchAll(/<(\w+)\b[^>]*?\bid="([^"]+)"([^>]*)>/g)) {
    const n=new Element(m[1]);
    n.hidden=/\bhidden\b/.test(m[3]); n.disabled=/\bdisabled\b/.test(m[3]); elements.set(m[2],n);
  }
  const by=id=>elements.get(id);
  const allowed = new Set('button div p span option img'.split(' '));
  const events = new Map();
  const document = {body:new Element('body'),getElementById:by,addEventListener:(evt,fn)=>events.set(evt,fn),
    createElement(tag) { assert.ok(allowed.has(tag),'unexpected element: '+tag); return new Element(tag); },
    createDocumentFragment:()=>new Element('fragment')};
  const window={ipc:{postMessage:raw=>messages.push(JSON.parse(raw))}};
  vm.runInNewContext(script,{window,document,URL,atob},{filename:'shell.html',timeout:1500});
  assert.deepEqual(messages.pop(),{v:1,action:'ready'});
  const ui=window.rustleUi, click=id=>by(id).click();
  return {ui,by,click,messages,events,last:()=>messages.at(-1)};
}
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
