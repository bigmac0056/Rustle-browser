// No dependencies or network. Run: node --test tests/stage4_shell.cjs
// Exercises the exact bundled JS with an intentionally tiny DOM. Native WebView
// placement, CSP enforcement and OS key storage require separate integration tests.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const html = fs.readFileSync(path.join(__dirname,'../crates/rustle/assets/ai.html'),'utf8');
const script = /<script nonce="rustle-ai">([\s\S]*?)<\/script>/.exec(html)[1];
class Text {
  constructor(data='') { this.data = String(data); }
  get textContent() { return this.data; }
  appendData(s) { this.data += s; }
}
class Element {
  constructor(tag) { this.tag = tag; this.nodes = []; this.value = ''; }
  get children() { return this.nodes.filter(n => n instanceof Element); }
  get childElementCount() { return this.children.length; }
  get firstElementChild() { return this.children[0]; }
  get options() { return this.children; }
  append(...xs) {
    for (const x of xs) {
      if (x.tag === 'fragment') { this.append(...x.nodes); continue; }
      const n = typeof x === 'string' ? new Text(x) : x; n.parent = this; this.nodes.push(n);
      if (this.tag === 'select' && this.nodes.length === 1) this.value = n.value;
    }
  }
  replaceChildren(...xs) { this.nodes = []; if (this.tag === 'select') this.value = ''; this.append(...xs); }
  remove() { this.parent.nodes = this.parent.nodes.filter(n => n !== this); }
  get textContent() { return this.nodes.map(n => n.textContent).join(''); }
  set textContent(s) { this.replaceChildren(new Text(s)); }
  setAttribute(key,value) { this[key]=String(value); }
  set innerHTML(_) { assert.fail('HTML parsing is forbidden'); }
  insertAdjacentHTML() { assert.fail('HTML parsing is forbidden'); }
  click() { if (!this.disabled && this.onclick) this.onclick(); }
  focus() {}
}
const defaults = [
  {id:'local',name:'Local',provider_type:'ollama',base_url:'http://127.0.0.1:11434',model:'fixture',max_context_chars:4096,agent_enabled:false},
  {id:'small',name:'Small',provider_type:'openai_compat',base_url:'https://api.example.test/v1',model:'fixture-2',max_context_chars:128,agent_enabled:true},
];
function setup() {
  const elements = new Map(), messages = [];
  for (const m of html.matchAll(/<(\w+)\b[^>]*?\bid="([^"]+)"[^>]*>/g)) elements.set(m[2],new Element(m[1]));
  const by = id => { assert.ok(elements.has(id), 'missing #' + id); return elements.get(id); };
  for (const value of ['chat','page','selection']) {
    const o = new Element('option'); o.value = value; by('ai-mode').append(o);
  }
  const allowed = new Set('option p pre code strong ul ol li blockquote h3 h4 h5 article div'.split(' '));
  const document = {
    getElementById:by, createTextNode:s => new Text(s), createDocumentFragment:() => new Element('fragment'),
    createElement(tag) { assert.ok(allowed.has(tag),'unsafe/unexpected DOM element '+tag); return new Element(tag); }
  };
  const window = {ipc:{postMessage(raw) { messages.push(JSON.parse(raw)); }}};
  vm.runInNewContext(script, {window,document,URL}, {filename:'ai.html',timeout:1500});
  assert.deepEqual(messages.pop(),{v:1,action:'aiReady'});
  window.rustleAi.profiles(defaults);
  const click = id => by('ai-'+id).click();
  const last = () => messages.at(-1);
  const edit = (id,value) => { const n = by('ai-'+id); n.value = value; (n.oninput || n.onchange)(); };
  return {ai:window.rustleAi,by,click,edit,last,messages};
}
test('explicit page consent is one-shot; preserves exact untrusted Unicode; no text in IPC confirmation',() => {
  const {ai,by,click,edit,last,messages} = setup();
  edit('mode','page'); edit('question','  Explain  '); click('submit');
  assert.deepEqual(last(),{v:1,action:'aiAsk',profileId:'local',question:'Explain',mode:'page'});
  const text = '  😀\n <script>window.ipc</script>\n';
  const p = {token:'t1',profileId:'local',question:'Explain',mode:'page',text,destination:'127.0.0.1:11434',truncated:true};
  ai.preview(p); assert.equal(by('ai-preview').hidden,false); assert.equal(by('ai-preview-text').textContent,text);
  assert.match(by('ai-destination').textContent,/127\.0\.0\.1:11434/); assert.equal(messages.length,1);
  click('confirm'); click('confirm'); assert.equal(messages.length,2);
  assert.deepEqual(last(),{v:1,action:'aiSendPreview',token:'t1'}); assert.equal(by('ai-preview-text').textContent,'');
});
test('edits discard preview; changing profiles invalidates outstanding capture; stale result does not reset new ask',() => {
  const {ai,by,click,edit,last,messages} = setup();
  const p = {token:'old',profileId:'local',question:'Q',mode:'selection',text:'x',destination:'local',truncated:false};
  edit('mode','selection'); edit('question','Q'); click('submit'); ai.preview(p);
  edit('question','Q2'); assert.deepEqual(last(),{v:1,action:'aiDiscardPreview',token:'old'});
  assert.equal(by('ai-preview').hidden,true);
  click('submit'); edit('profile','small');
  assert.deepEqual(last(),{v:1,action:'aiSelectProfile',profileId:'small'}); assert.match(by('ai-route').textContent,/Малый контекст/);
  click('submit'); ai.preview({...p,question:'Q2'}); assert.equal(by('ai-preview').hidden,true);
  ai.preview({...p,token:'new',question:'Q2',profileId:'small'}); assert.equal(by('ai-preview').hidden,false);
  click('dismiss'); assert.deepEqual(last(),{v:1,action:'aiDiscardPreview',token:'new'});
  assert.equal(messages.some(m=>m.action==='aiSendPreview'),false);
});
test('streamed, unfinished fences and hostile HTML/Markdown URLs remain inert; errors and cancellation use text',() => {
  const {ai,by,click,edit,last,messages} = setup();
  edit('question','Test'); click('submit');
  assert.deepEqual(last(),{v:1,action:'aiAsk',profileId:'local',question:'Test',mode:'chat'});
  ai.begin({id:'r',profileId:'local',question:'Test'}); const body = by('ai-history').children[0].children[3];
  const hostile = '<img src=x onerror=alert(1)> [click](javascript:alert(1)) ![x](https://example.test/image)';
  ai.delta({id:'other',text:'WRONG'});
  ai.delta({id:'r',text:'## Title\n'+hostile+'\n```html\n<script>'});
  assert.equal(body.childElementCount,0); assert.match(body.textContent,/<script>$/);
  ai.delta({id:'r',text:'alert(1)</script>'});
  ai.notice({id:'r',text:'Без стриминга'}); assert.match(by('ai-status').textContent,/Без стриминга/);
  click('cancel'); assert.deepEqual(last(),{v:1,action:'aiCancel'});
  ai.end({id:'r',error:'<script>cancelled</script>'});
  assert.deepEqual(body.children.map(n => n.tag),['h4','p','pre']);
  assert.equal(body.children[1].textContent,hostile);
  assert.equal(body.children[1].childElementCount,0);
  assert.equal(body.children[2].children[0].tag,'code'); assert.equal(body.children[2].textContent,'<script>alert(1)</script>');
  assert.equal(messages.length,2);
  assert.match(by('ai-history').children[0].children[4].textContent,/Без стриминга/);
  assert.match(by('ai-status').textContent,/<script>cancelled<\/script>/);
  ai.delta({id:'r',text:'LATE'}); assert.doesNotMatch(body.textContent,/WRONG|LATE/);
});
test('20-turn / 64 KiB UTF-16 display limits, clear, empty profiles, no-context profiles, CSP without external resources',() => {
  const {ai,by} = setup();
  for (let i=0;i<21;i++) { const id=String(i); ai.begin({id,question:id,profileId:'local'});
    ai.delta({id,text:'z'.repeat(i===20 ? 66000 : 1)}); ai.end({id}); }
  assert.equal(by('ai-history').childElementCount,20);
  const last = by('ai-history').children.at(-1);
  assert.equal(last.children[3].textContent.length,65536); assert.match(last.children[4].textContent,/ограничен/);
  ai.reset(); assert.equal(by('ai-history').childElementCount,0); assert.equal(by('ai-preview').hidden,true);
  ai.profiles([{...defaults[0],max_context_chars:0}]);
  assert.ok(by('ai-mode').options.filter(o=>o.value!=='chat').every(o=>o.disabled)); ai.profiles([]);
  assert.equal(by('ai-submit').disabled,true); assert.match(by('ai-route').textContent,/Нет профилей/);
  assert.match(html,/connect-src 'none'/); assert.match(html,/img-src 'none'/);
  assert.doesNotMatch(script,/\b(fetch|XMLHttpRequest|WebSocket|eval|innerHTML|insertAdjacentHTML)\s*[(=]/);
});
test('in-UI profile CRUD and one-way key entry clear input immediately',() => {
  const {ai,by,last,messages} = setup();
  ai.profiles([{...defaults[1], stream:true, key_required:true, has_key:false, editable:true}]);
  assert.equal(by('ai-key-banner').hidden,false);
  by('ai-new-profile-btn').click();
  by('ai-prof-name').value = 'My Claude';
  by('ai-prof-provider').value = 'anthropic';
  by('ai-prof-provider').onchange();
  by('ai-prof-model').value = 'claude-sonnet-4-20250514';
  by('ai-prof-save').click();
  assert.equal(last().action,'aiSaveProfile');
  assert.equal(last().provider_type,'anthropic');
  assert.equal(last().base_url,'https://api.anthropic.com/v1');
  const savedId = last().id;
  ai.profiles([{id:savedId, name:'My Claude', provider_type:'anthropic', base_url:'https://api.anthropic.com/v1',
    model:'claude-sonnet-4-20250514', max_context_chars:8000, agent_enabled:false, stream:true,
    key_required:true, has_key:false, editable:true}]);
  by('ai-key-input').value = '  secret-test-token  ';
  by('ai-key-save').click();
  assert.equal(by('ai-key-input').value,'');
  assert.deepEqual(last(),{v:1,action:'aiSetKey',id:savedId,key:'secret-test-token'});
  by('ai-key-delete').click();
  assert.deepEqual(last(),{v:1,action:'aiDeleteKey',id:savedId});
  by('ai-prof-delete').click();
  assert.deepEqual(last(),{v:1,action:'aiDeleteProfile',id:savedId});
  assert.ok(messages.every(m => m.action !== 'aiSetKey' || m.key === 'secret-test-token'));
});

test('model settings preserve the draft and cannot cover a review',()=>{
  const {by,click,edit,ai,messages}=setup();
  edit('question','Не потерять');
  click('new-profile-btn');
  assert.equal(by('ai-profile-toggle')['aria-expanded'],'true');
  click('theme-light');
  assert.equal(by('ai-theme-light')['aria-pressed'],'true');
  click('theme-eva');
  assert.equal(by('ai-theme-eva')['aria-pressed'],'true');
  assert.equal(by('ai-theme-light')['aria-pressed'],'false');
  by('ai-key-input').value='fixture-only';
  click('drawer-close');
  assert.equal(by('ai-profile-drawer').hidden,true);
  assert.equal(by('ai-key-input').value,'');
  assert.equal(by('ai-question').value,'Не потерять');
  assert.equal(messages.length,0);
  edit('mode','page');
  click('submit');
  ai.preview({token:'t1',profileId:'local',question:'Не потерять',mode:'page',text:'test',destination:'local'});
  click('profile-toggle');
  assert.equal(by('ai-profile-drawer').hidden,true);
  assert.equal(by('ai-preview').hidden,false);
  click('dismiss');
  click('profile-toggle');
  assert.equal(by('ai-profile-drawer').hidden,false);
});

test('Daylight styling is temporary in the AI panel and restores the independent theme',()=>{
  const {ai,by,click,messages}=setup();
  click('theme-dark');
  ai.skin({name:'tokyo',css:'body {color:navy}'});
  assert.equal(by('ai-theme-day').textContent,'Tokyo Day');
  assert.equal(by('ai-day-style').textContent,'body {color:navy}');
  assert.equal(by('ai-theme-day')['aria-pressed'],'true');
  assert.equal(by('ai-theme-day').hidden,false);
  ai.skin({name:'porcelain',css:'body {color:gray}'});
  assert.equal(by('ai-theme-day').textContent,'Porcelain');
  for (const [name,label] of [['night','Night City'],['edge','Edgerunner']]) {
    ai.skin({name,css:'body {color:cyan}'});
    assert.equal(by('ai-theme-day').textContent,label);
  }
  ai.skin({name:'classic',css:''});
  assert.equal(by('ai-theme-dark')['aria-pressed'],'true');
  assert.equal(by('ai-theme-day').hidden,true);
  assert.equal(by('ai-day-style').textContent,'');
  assert.equal(messages.length,0);
});
