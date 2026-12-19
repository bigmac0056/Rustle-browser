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
function setup(credentialStorage = 'native', platform = 'Win32') {
  const elements = new Map(), messages = [];
  for (const m of html.matchAll(/<(\w+)\b[^>]*?\bid="([^"]+)"[^>]*>/g)) elements.set(m[2],new Element(m[1]));
  const by = id => { assert.ok(elements.has(id), 'missing #' + id); return elements.get(id); };
  for (const value of ['chat','page','selection']) {
    const o = new Element('option'); o.value = value; by('ai-mode').append(o);
  }
  const allowed = new Set('option p pre code strong ul ol li blockquote h3 h4 h5 article div'.split(' '));
  const events = new Map();
  const document = {
    documentElement:{dataset:{credentialStorage}},
    getElementById:by, addEventListener:(type,listener)=>events.set(type,listener),
    createTextNode:s => new Text(s), createDocumentFragment:() => new Element('fragment'),
    createElement(tag) { assert.ok(allowed.has(tag),'unsafe/unexpected DOM element '+tag); return new Element(tag); }
  };
  const window = {navigator:{platform},ipc:{postMessage(raw) { messages.push(JSON.parse(raw)); }}};
  vm.runInNewContext(script, {window,document,URL}, {filename:'ai.html',timeout:1500});
  assert.deepEqual(messages.pop(),{v:1,action:'aiReady'});
  window.rustleAi.profiles(defaults);
  const click = id => by('ai-'+id).click();
  const last = () => messages.at(-1);
  const edit = (id,value) => { const n = by('ai-'+id); n.value = value; (n.oninput || n.onchange)(); };
  return {ai:window.rustleAi,by,click,edit,last,messages,events};
}
test('composer advertises only the shortcut for the active OS',()=>{
  assert.equal(setup('native','Win32').by('ai-submit-shortcut').textContent,'Ctrl + Enter');
  assert.equal(setup('native','MacIntel').by('ai-submit-shortcut').textContent,'⌘ + Enter');
});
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

test('a build without protected storage never collects keys or dispatches secret IPC', () => {
  const {ai,by,click,edit,messages} = setup('unavailable');
  ai.profiles([{...defaults[1], key_required:true, has_key:false, editable:true}]);
  click('profile-toggle');
  assert.equal(by('ai-key-controls').hidden, true);
  assert.equal(by('ai-key-input').disabled, true);
  assert.match(by('ai-key-hint').textContent, /нет защищённого хранилища/);
  by('ai-key-input').value = 'synthetic-only';
  by('ai-key-save').onclick();
  by('ai-key-delete').onclick();
  assert.equal(by('ai-key-input').value, '');
  edit('question', 'Test');
  assert.equal(by('ai-submit').disabled, true);
  assert.ok(!messages.some(m => m.action === 'aiSetKey' || m.action === 'aiDeleteKey'));
  ai.profiles([{...defaults[0], key_required:false, editable:true}]);
  assert.equal(by('ai-submit').disabled, false);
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

const localMock='Локальное сравнение (макет)';
const comparePair=(pairToken='100',profileId='local')=>({pairToken,profileId});
const frozen=(token='200',profileId='local',question='Что различается?')=>({
  token,profileId,question,destination:localMock,pages:[
    {name:'Слева <img onerror=run()>',origin:'https://left.test:8443',text:'  Заголовок 😀\n<script>не выполнять</script>\n',truncated:false},
    {name:'Справа',origin:'http://[::1]:8123',text:'Правый текст\n<svg onload=network()>\n  ',truncated:true}
  ]
});
const compareOp=(action,fields)=>({v:1,action:'aiCompare'+action,...fields});
function compareStart(f,pair='100',profileId='local',q='Что различается?') {
  f.ai.compareAvailability(comparePair(pair,profileId));
  f.click('compare-open'); f.edit('compare-question',q); f.click('compare-prepare');
}
test('Local compare renders both exact frozen snapshots and applies each receipt once, separate from AI chat',()=>{
  const f=setup(), {ai,by,click,edit,last,messages}=f;
  const question='Что различается?';
  edit('question','обычный неотправленный черновик');
  compareStart(f,'100','local','  '+question+'  ');
  assert.deepEqual(last(),compareOp('Prepare',{pairToken:'100',profileId:'local',question}));
  const p=frozen();
  ai.compareResult({token:p.token,summary:'late no apply'});
  assert.equal(by('ai-compare-result').hidden,true);
  ai.comparePreview(p);
  assert.equal(by('ai-compare-preview').hidden,false);
  assert.equal(by('ai-compare-preview-question').textContent,question);
  for (const [i,side] of ['left','right'].entries()) {
    for (const key of ['name','origin','text']) {
      assert.equal(by('ai-compare-'+side+'-'+key).textContent,p.pages[i][key]);
      assert.equal(by('ai-compare-'+side+'-'+key).childElementCount,0);
    }
    assert.equal(by('ai-compare-'+side+'-truncated').hidden,!p.pages[i].truncated);
  }
  assert.equal(messages.length,1);
  by('ai-submit').onclick(); // forged normal send while comparison UI is foreground
  click('compare-apply'); click('compare-apply'); ai.comparePreview(p);
  assert.deepEqual(last(),compareOp('Apply',{token:'200'}));
  assert.equal(messages.length,2);
  assert.equal(by('ai-compare-left-text').textContent,'');
  ai.compareResult({token:'201',summary:'wrong'});
  assert.equal(by('ai-compare-result').hidden,true);
  const result='<img src=evil onerror=run()>\nмакет, не чат';
  ai.compareResult({token:'200',summary:result});
  assert.equal(by('ai-compare-result-text').textContent,result);
  assert.equal(by('ai-compare-result-text').childElementCount,0);
  assert.equal(by('ai-compare-result').hidden,false);
  assert.equal(by('ai-history').childElementCount,0);
  assert.equal(by('ai-question').value,'обычный неотправленный черновик');
  click('compare-cancel');
  assert.equal(by('ai-compare-result-text').textContent,'');
  assert.equal(by('ai-compare-panel').hidden,true);
  assert.equal(messages.length,2);
  assert.match(html,/connect-src 'none'/);
  assert.match(html,/Локальное сравнение \(макет\)/);
});
test('Local compare capability requires a current existing AI profile and drops stale/private or malformed tokens',()=>{
  const {ai,by,click,edit,last,messages}=setup();
  assert.equal(by('ai-compare-open').hidden,true);
  for (const packet of [comparePair('01'),comparePair('0'),comparePair('18446744073709551616'),comparePair('34','missing')]) {
    ai.compareAvailability(packet); click('compare-open'); click('compare-prepare');
    assert.equal(by('ai-compare-panel').hidden,true);
    assert.equal(by('ai-compare-open').hidden,true);
  }
  assert.equal(messages.length,0);
  ai.compareAvailability(comparePair('40'));
  assert.equal(by('ai-compare-open').hidden,false);
  click('compare-open');
  edit('compare-question','😀'.repeat(401));
  click('compare-prepare');
  assert.equal(messages.length,0);
  edit('compare-question','😀'.repeat(400));
  click('compare-prepare');
  assert.equal(Array.from(last().question).length,400);
  ai.compareAvailability(null); // private / closed split / unsupported platform
  ai.comparePreview(frozen('60','local','😀'.repeat(400)));
  ai.compareAvailability(comparePair('40')); // a retired pair never returns
  assert.equal(by('ai-compare-panel').hidden,true);
  assert.equal(by('ai-compare-open').hidden,true);
  assert.equal(by('ai-compare-left-text').textContent,'');
  assert.equal(messages.length,1);
});
test('Local compare cancel drains a late preparation receipt and never reconsents to the same receipt',()=>{
  const f=setup(), {ai,by,click,last,messages,events}=f;
  compareStart(f);
  events.get('keydown')({key:'Escape',isComposing:true,preventDefault(){}});
  assert.equal(by('ai-compare-panel').hidden,false);
  events.get('keydown')({key:'Escape',preventDefault(){}});
  assert.equal(by('ai-compare-panel').hidden,true);
  assert.equal(by('ai-compare-open').disabled,true);
  assert.equal(messages.length,1); // no token yet
  const p=frozen();
  ai.comparePreview(p);
  assert.deepEqual(last(),compareOp('Cancel',{token:'200'}));
  assert.equal(by('ai-compare-open').disabled,true);
  assert.equal(by('ai-compare-left-text').textContent,'');
  ai.comparePreview(null);
  assert.equal(by('ai-compare-open').disabled,false);
  compareStart(f);
  ai.comparePreview(p); click('compare-apply');
  assert.equal(by('ai-compare-preview').hidden,true);
  ai.comparePreview({...p,token:'201'});
  click('compare-cancel');
  assert.deepEqual(last(),compareOp('Cancel',{token:'201'}));
  ai.comparePreview(null); ai.comparePreview({...p,token:'201'}); click('compare-apply');
  assert.ok(messages.every(m=>m.action!=='aiCompareApply'));
});
test('Local compare explains guard failure without changing ordinary chat, but cancellation and scope loss are silent',()=>{
  const f=setup(), {ai,by,click,edit,last,messages}=f;
  edit('question','мой отдельный черновик');
  ai.notice({text:'Обычный статус чата'});
  const feedback=by('ai-compare-feedback');
  ai.comparePreview(null); // no operation in progress
  assert.equal(feedback.textContent,'');
  compareStart(f);
  ai.comparePreview(null);
  assert.equal(by('ai-compare-panel').hidden,true);
  assert.equal(by('ai-compare-open').disabled,false);
  assert.match(feedback.textContent,/Сравнение не удалось/);
  assert.equal(by('ai-status').textContent,'Обычный статус чата');
  assert.equal(by('ai-question').value,'мой отдельный черновик');
  assert.equal(messages.length,1);
  ai.comparePreview(null); // a duplicate clear must not erase the previous explanation
  assert.match(feedback.textContent,/Сравнение не удалось/);
  compareStart(f);
  assert.equal(feedback.textContent,'');
  click('compare-cancel');
  ai.comparePreview(null);
  assert.equal(feedback.textContent,'');
  compareStart(f);
  ai.comparePreview(frozen());
  click('compare-apply');
  ai.comparePreview(null);
  assert.match(feedback.textContent,/Сравнение не удалось/);
  assert.equal(by('ai-compare-result').hidden,true);
  ai.compareAvailability(null);
  assert.equal(feedback.textContent,'');
  assert.equal(by('ai-compare-launch').hidden,true);
  assert.deepEqual(last(),compareOp('Apply',{token:'200'}));
  assert.match(html,/id="ai-compare-feedback"[^>]*role="status"/);
});
test('Local compare cancels native checking and never displays a raced result for that receipt',()=>{
  const f=setup(), {ai,by,click,last,messages}=f;
  compareStart(f);
  ai.comparePreview(frozen());
  click('compare-apply');
  assert.deepEqual(last(),compareOp('Apply',{token:'200'}));
  click('compare-cancel');
  assert.deepEqual(last(),compareOp('Cancel',{token:'200'}));
  assert.equal(by('ai-compare-panel').hidden,true);
  assert.equal(by('ai-compare-open').disabled,true);
  ai.compareResult(null);
  ai.compareResult({token:'200'});
  ai.compareResult({token:'201',summary:'wrong receipt'});
  assert.equal(by('ai-compare-open').disabled,true);
  ai.compareResult({token:'200',summary:'already finished when cancel arrived'});
  assert.equal(by('ai-compare-open').disabled,false);
  assert.equal(by('ai-compare-result').hidden,true);
  assert.equal(by('ai-compare-result-text').textContent,'');
  assert.deepEqual(messages.map(m=>m.action),['aiComparePrepare','aiCompareApply','aiCompareCancel']);
});
test('Choosing another existing AI profile invalidates local consent including A→B→A and late results',()=>{
  const f=setup(), {ai,by,click,edit,last,messages}=f;
  const first=frozen('200');
  compareStart(f,'100');
  ai.comparePreview(first);
  edit('profile','small');
  assert.deepEqual(messages.at(-2),compareOp('Cancel',{token:'200'}));
  assert.deepEqual(last(),{v:1,action:'aiSelectProfile',profileId:'small'});
  assert.equal(by('ai-compare-preview').hidden,true);
  assert.equal(by('ai-compare-left-text').textContent,'');
  edit('profile','local');
  ai.compareAvailability(comparePair('100'));
  assert.equal(by('ai-compare-open').hidden,true);
  compareStart(f,'300');
  ai.comparePreview({...first,token:'250'}); // older capture even though the profile and question match again
  assert.equal(by('ai-compare-preview').hidden,true);
  ai.comparePreview({...first,token:'320'});
  click('compare-apply');
  ai.compareAvailability(null);
  ai.compareResult({token:'320',summary:'must not display'});
  assert.equal(by('ai-compare-result-text').textContent,'');
  assert.ok(messages.every(m=>!['aiAsk','aiSendPreview','aiApproveAction','aiStop'].includes(m.action)));
});
test('Out-of-bounds local preview fields fail closed before confirmation, without altering the ordinary draft',()=>{
  const f=setup(), {ai,by,click,edit,last,messages}=f;
  edit('question','обычный ввод');
  const p=frozen();
  const invalid=[
    {...p,pages:[{...p.pages[0],origin:'https://left.test/page?secret=1'},p.pages[1]]},
    {...p,pages:[p.pages[0],{...p.pages[1],text:'😀'.repeat(4001)}]},
    {...p,pages:[{...p.pages[0],name:'/private/file'},p.pages[1]]},
    {...p,pages:[{...p.pages[0],truncated:'yes'},p.pages[1]]},
  ];
  for (const [i,bad] of invalid.entries()) {
    compareStart(f,String(100+3*i));
    ai.comparePreview({...bad,token:String(101+3*i)});
    assert.deepEqual(last(),compareOp('Cancel',{token:String(101+3*i)}));
    assert.equal(by('ai-compare-preview').hidden,true);
    assert.equal(by('ai-question').value,'обычный ввод');
    ai.comparePreview(null);
    click('compare-apply');
  }
  assert.ok(messages.every(m=>m.action!=='aiCompareApply'));
});
