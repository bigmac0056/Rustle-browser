// Offline JavaScript contract tests; native Rust must independently enforce
// scope, highlighting, one-shot tokens and whether an action can run at all.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const html = fs.readFileSync(path.join(__dirname,'../crates/rustle/assets/ai.html'),'utf8');
const script = /<script nonce="rustle-ai">([\s\S]*?)<\/script>/.exec(html)[1];
class Text {
  constructor(data='') { this.data=String(data); }
  get textContent() { return this.data; }
  appendData(s) { this.data+=s; }
}
class Element {
  constructor(tag) { this.tag=tag; this.nodes=[]; this.value=''; }
  get children() { return this.nodes.filter(n=>n instanceof Element); }
  get childElementCount() { return this.children.length; }
  get firstElementChild() { return this.children[0]; }
  get options() { return this.children; }
  append(...xs) {
    for (const x of xs) {
      if (x.tag==='fragment') { this.append(...x.nodes); continue; }
      const n=typeof x==='string' ? new Text(x) : x; n.parent=this; this.nodes.push(n);
      if (this.tag==='select' && this.nodes.length===1) this.value=n.value;
    }
  }
  replaceChildren(...xs) { this.nodes=[]; if (this.tag==='select') this.value=''; this.append(...xs); }
  remove() { this.parent.nodes=this.parent.nodes.filter(n=>n!==this); }
  get textContent() { return this.nodes.map(n=>n.textContent).join(''); }
  set textContent(s) { this.replaceChildren(new Text(s)); }
  setAttribute(key,value) { this[key]=String(value); }
  set innerHTML(_) { assert.fail('dynamic HTML is forbidden'); }
  set href(_) { assert.fail('model output and target metadata must not become live links'); }
  set src(_) { assert.fail('model output and target metadata must not become live resources'); }
  click() { if (!this.disabled && this.onclick) this.onclick(); }
  focus() {}
}
const base={
  id:'local',name:'Fixture profile',provider_type:'ollama',model:'fixture',
  base_url:'http://127.0.0.1:11434',max_context_chars:2048,agent_enabled:true,
};
const question='Найди нужный элемент';
const metadata='№1 — <b>Локальная метка</b> 😀';
const approvedPreview={token:'20',profileId:'local',question,mode:'agent',text:metadata,destination:'Fixture model · 127.0.0.1:11434'};
function setup(p=base) {
  const elements=new Map(), messages=[];
  for (const m of html.matchAll(/<(\w+)\b[^>]*?\bid="([^"]+)"([^>]*)>/g)) {
    const e=new Element(m[1]); e.hidden=/\bhidden\b/.test(m[3]); e.disabled=/\bdisabled\b/.test(m[3]); elements.set(m[2],e);
  }
  const by=id=>{ assert.ok(elements.has(id),'Missing #'+id); return elements.get(id); };
  for (const value of ['chat','page','selection','agent']) {
    const o=value==='agent' ? by('ai-agent-mode') : new Element('option');
    o.value=value; by('ai-mode').append(o);
  }
  const allowed=new Set('option p pre code strong ul ol li blockquote h3 h4 h5 article div'.split(' '));
  const document={getElementById:by,createTextNode:s=>new Text(s),createDocumentFragment:()=>new Element('fragment'),
    createElement(tag) { assert.ok(allowed.has(tag),'unsafe element: '+tag); return new Element(tag); }};
  const window={ipc:{postMessage:s=>messages.push(JSON.parse(s))}};
  vm.runInNewContext(script,{window,document,URL},{filename:'ai.html',timeout:1200});
  assert.deepEqual(messages.pop(),{v:1,action:'aiReady'});
  const ui=window.rustleAi;
  ui.profiles([p]);
  const click=id=>by(id).click();
  const mode=value=>{ by('ai-mode').value=value; by('ai-mode').onchange(); };
  const ask=()=>{ by('ai-question').value=question; by('ai-question').oninput(); click('ai-submit'); };
  const last=()=>messages.at(-1);
  return {ui,by,click,mode,ask,last,messages};
}
function reviewStart(s,id='31') {
  s.ui.capabilities({reviewedActions:true}); s.mode('agent'); s.ask(); s.ui.preview(approvedPreview);
  assert.equal(s.by('ai-preview').hidden,false); s.click('ai-confirm');
  s.ui.begin({id,profileId:'local',question,mode:'agent'});
}
const proposal = {id:'31',token:'50',kind:'type',number:2,host:'example.test',
  descriptor:'<img src=x onerror=alert(1)>',text:'  untouched 😀\n<svg>text</svg>  '};
test('explicit opt-in and platform/profile gates; initial chat remains chat',()=>{
  const plain=setup({...base,agent_enabled:false});
  plain.ui.capabilities({reviewedActions:true});
  assert.ok(plain.by('ai-agent-mode').hidden && plain.by('ai-agent-mode').disabled);
  plain.mode('agent'); plain.ask(); assert.equal(plain.last().mode,'chat');
  const s=setup();
  assert.equal(s.by('ai-mode').value,'chat'); assert.equal(s.by('ai-agent-mode').hidden,true);
  s.ui.capabilities({reviewedActions:true}); assert.equal(s.by('ai-agent-mode').hidden,false);
  assert.equal(s.by('ai-mode').value,'chat');
  s.mode('agent'); s.ask();
  assert.equal(s.last().mode,'agent'); assert.equal(s.by('ai-stop').hidden,false);
  s.ui.capabilities({reviewedActions:false}); s.ui.preview(approvedPreview);
  assert.equal(s.by('ai-preview').hidden,true); assert.equal(s.by('ai-mode').value,'chat');
});
test('sent preview is not action consent; only one explicit review click sends a separate token',()=>{
  const s=setup();
  s.ui.capabilities({reviewedActions:true}); s.mode('agent'); s.ask();
  assert.deepEqual(s.last(),{v:1,action:'aiAsk',profileId:'local',question,mode:'agent'});
  s.ui.preview(approvedPreview);
  assert.equal(s.by('ai-preview-text').textContent,metadata);
  assert.match(s.by('ai-destination').textContent,/Fixture model/);
  assert.equal(s.messages.length,1);
  s.click('ai-confirm'); assert.deepEqual(s.last(),{v:1,action:'aiSendPreview',token:'20'});
  s.ui.begin({id:'31',profileId:'local',question,mode:'agent'});
  s.ui.delta({id:'31',text:'{"op":"type","target":2,"text":"anything"}'});
  s.ui.proposal(proposal); // too early: the answer isn't complete
  assert.equal(s.by('ai-action-proposal').hidden,true);
  s.ui.end({id:'31'}); assert.equal(s.by('ai-action-proposal').hidden,true);
  s.ui.proposal({...proposal,id:'17'}); assert.equal(s.by('ai-action-proposal').hidden,true);
  s.ui.proposal(proposal);
  assert.equal(s.by('ai-action-proposal').hidden,false);
  assert.match(s.by('ai-action-kind').textContent,/№2/);
  assert.equal(s.by('ai-action-host').textContent,'example.test');
  assert.equal(s.by('ai-action-descriptor').textContent,proposal.descriptor);
  assert.equal(s.by('ai-action-text').textContent,proposal.text);
  assert.equal(s.messages.length,2);
  s.click('ai-approve-action'); s.click('ai-approve-action'); s.ui.proposal(proposal);
  assert.equal(s.messages.length,3);
  assert.deepEqual(s.last(),{v:1,action:'aiApproveAction',token:'50'});
  assert.equal(s.by('ai-action-proposal').hidden,true);
  s.ui.proposalCleared({token:'50',text:'Готово'});
  assert.equal(s.by('ai-status').textContent,'Готово');
});
test('navigation is inert text, rejection/Stop and unscoped invalidation defeat stale challenges',()=>{
  const s=setup();
  reviewStart(s);
  s.ui.end({id:'31'});
  s.ui.proposal({...proposal,kind:'navigate',destination:'https://example.test/?q=%3Csvg%3E'});
  assert.equal(s.by('ai-action-destination').textContent,'https://example.test/?q=%3Csvg%3E');
  s.click('ai-reject-action'); s.ui.proposal(proposal); s.click('ai-approve-action');
  assert.equal(s.by('ai-action-proposal').hidden,true);
  assert.deepEqual(s.last(),{v:1,action:'aiRejectAction',token:'50'});
  reviewStart(s,'32'); s.ui.end({id:'32'});
  s.ui.proposal({...proposal,id:'32',token:'51'});
  s.ui.proposalCleared({id:'31',token:'50'}); assert.equal(s.by('ai-action-proposal').hidden,false);
  s.click('ai-stop'); s.click('ai-approve-action');
  assert.deepEqual(s.last(),{v:1,action:'aiStop'});
  assert.equal(s.by('ai-action-proposal').hidden,true);
  reviewStart(s,'33'); s.ui.end({id:'33'}); s.ui.proposal({...proposal,id:'33',token:'52'});
  s.ui.proposalCleared({text:'Страница изменилась'}); s.click('ai-approve-action');
  assert.equal(s.by('ai-action-proposal').hidden,true);
  assert.ok(s.messages.every(m=>m.action!=='aiApproveAction'));
});
test('ordinary chat JSON and failed agent output never render an action',()=>{
  const s=setup();
  s.ui.capabilities({reviewedActions:true}); s.ask(); assert.equal(s.last().mode,'chat');
  s.ui.begin({id:'31',profileId:'local',question,mode:'chat'});
  const reply='{"op":"click","target":1} <script>window.rustleAi</script>';
  s.ui.delta({id:'31',text:reply}); s.ui.end({id:'31'});
  s.ui.proposal(proposal); s.click('ai-approve-action');
  assert.equal(s.by('ai-action-proposal').hidden,true);
  assert.match(s.by('ai-history').textContent,/<script>window\.rustleAi<\/script>/);
  reviewStart(s,'33'); s.ui.end({id:'33',error:'Ошибка'});
  s.ui.proposal({...proposal,id:'33'}); s.click('ai-approve-action');
  assert.equal(s.by('ai-action-proposal').hidden,true);
  assert.ok(s.messages.every(m=>m.action!=='aiApproveAction'));
});
