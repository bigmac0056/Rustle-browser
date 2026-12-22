'use strict';
const {test} = require('node:test');
const assert = require('node:assert/strict');
const html = require('node:fs').readFileSync(require('node:path').join(__dirname,'../crates/rustle/assets/content.html'),'utf8');
const script = /<script nonce="rustle-content">([\s\S]*?)<\/script>/.exec(html)[1];
function setup(hidden=false, initial=null){
  const timers=new Map();
  const targets = [], ids = new Map(), vars = new Map();
  function node(){
    return {dataset:{},style:{setProperty:(k,v)=>vars.set(k,v)},children:[],
      setAttribute(k,v){this[k]=v},focus(){},setCustomValidity(v){this.error=v},reportValidity(){},
      append(...xs){this.children.push(...xs)},replaceChildren(){this.children=[]},
      prepend(x){this.firstChild=x},content:{cloneNode:()=>node()}};
  }
  for(const m of html.matchAll(/\bid="([^"]+)"/g)){
    assert(!ids.has(m[1]),'duplicate '+m[1]);
    ids.set(m[1],node());
  }
  // These styles are injected by start_html only for the paired mountain preset.
  if (initial?.skin === 'porcelain' && initial.theme) {
    for (const id of ['day-palette','night-peak']) ids.set(id,node());
  }
  const by=id=>{assert(ids.has(id),'missing '+id);return ids.get(id)};
  const document={hidden,getElementById:by,createElement:node,createTextNode:nodeValue=>({nodeValue,nodeType:3}),
    documentElement:node(),body:node(),addEventListener(){}};
  if (initial) document.body.dataset.start=JSON.stringify(initial);
  const window={location:{assign:url=>targets.push(url)}};
  require('node:vm').runInNewContext(script,{document,window,URL,setTimeout(fn,ms){timers.set(ms,fn);return ms},clearTimeout(ms){timers.delete(ms)}});
  const input=by('search-input');
  function enter(value,extra={}){
    input.value=value;
    let cancelled=false;
    input.onkeydown({key:'Enter',preventDefault(){cancelled=true},...extra});
    return cancelled;
  }
  return {document,by,input,targets,vars,enter,timers,retry:window.rustleStartPage.retry,suggestions:window.rustleStartPage.suggestions,pristine:window.rustleStartPage.pristine,apply:window.rustleStartPage.apply};
}
test('Enter and submit navigate once via the chosen provider',()=>{
  const {by,enter,input,targets,apply}=setup();
  const q='Алматы + погода & снег?';
  assert.equal(enter(q),true);
  assert.equal(targets.length,1);
  let url=new URL(targets[0]);
  assert.equal(url.origin,'https://duckduckgo.com');
  assert.equal(url.searchParams.get('q'),q);
  apply({search_engine:'google'});
  input.value=q;
  by('search-form').onsubmit({preventDefault(){}});
  assert.equal(targets.length,2);
  url=new URL(targets[1]);
  assert.equal(url.origin+url.pathname,'https://www.google.com/search');
  assert.equal(url.searchParams.get('q'),q);
  by('engine-btn').onclick();
  enter('rust');
  assert.equal(targets[2],'https://duckduckgo.com/?q=rust');
});
test('IME, repeat and empty input do not navigate',()=>{
  const {enter,targets}=setup();
  assert.equal(enter('text',{isComposing:true}),false);
  assert.equal(enter('text',{keyCode:229}),false);
  assert.equal(enter('text',{repeat:true}),true);
  enter('   ');
  assert.deepEqual(targets,[]);
});
test('addresses and invalid input never go to search',()=>{
  const {enter,targets}=setup();
  for(const v of ['file:///tmp/example','javascript:alert(1)','https://user:pass@example.org','/tmp/private','../private','test@example.org','https://','~/.config']) enter(v);
  enter('example.org');
  enter('localhost:8765/test');
  assert.deepEqual(targets,['https://example.org/','http://localhost:8765/test']);
});
test('clock has independent size and updates without rebuilding tiles',()=>{
  const {apply,by,vars}=setup();
  const tile=by('tiles').children[0];
  apply({clock_size:145,scale_percent:85,clock_12h:true});
  assert.equal(vars.get('--clock'),'1.45');
  assert.equal(vars.get('--scale'),'0.85');
  assert.equal(by('period').hidden,false);
  apply({clock_size:65});
  assert.equal(vars.get('--clock'),'0.65');
  assert.equal(by('tiles').children[0],tile);
  apply({clock_size:999,clock_visible:false,tiles:[{title:'Bad',url:'javascript:alert(1)'}]});
  assert.equal(vars.get('--clock'),'1.8');
  assert.equal(by('clock-widget').hidden,true);
  assert.equal(by('tiles').children.length,0);
});
test('the bottom settings button only requests the native drawer',()=>{
  const {targets,by}=setup();
  by('open-customize').onclick();
  assert.deepEqual(targets,['rustle:appearance']);
  assert(!html.includes('window.ipc'));
  assert(!html.includes('customize-drawer'));
  assert(!html.includes('data-wallpaper="eva" data-eva'));
});

test('a background tab has clock digits before WebKit first shows it',()=>{
  const {by}=setup(true);
  assert.match(by('hours').textContent,/^\d\d:\d\d$/);
  for(let n=0;n<4;n++) assert.match(by('digit'+n).d,/^M/);
});

test('first render uses saved theme, scale and tiles before any callback',()=>{
  const initial={eva:false,scale_percent:110,search_engine:'google',
    tiles:[{title:"A & B's",url:'https://example.org/'}]};
  const {by,vars,apply,enter,targets}=setup(true,initial);
  assert.equal(vars.get('--scale'),'1.1');
  assert.equal(by('engine-name').textContent,'Google');
  const first=by('tiles').children[0];
  assert.equal(by('tiles').children.length,1);
  apply(initial);
  assert.equal(by('tiles').children[0],first);
  enter('rust language');
  assert.equal(new URL(targets[0]).host,'www.google.com');
});

test('custom skin is available at initial render, before clock updates',()=>{
  for (const skin of ['porcelain','tokyo','night','edge']) {
    const {document,by,apply}=setup(true,{skin,eva:false});
    assert.equal(document.body.dataset.skin,skin);
    assert.equal(document.body.dataset.eva,'false');
    apply({clock_size:90});
    assert.equal(document.body.dataset.skin,skin);
    assert.match(by('hours').textContent,/^\d\d:\d\d$/);
  }
});

test('pinning the renderer never includes draft text or triggers navigation',()=>{
  const {input,by,targets,pristine}=setup(false,{skin:'night',eva:false});
  assert.equal(pristine(),true);
  input.value='личный черновик';
  input.oninput({target:input});
  assert.equal(pristine(),false);
  input.value='';
  assert.equal(pristine(),false);
  assert.deepEqual(targets,[]);
});

test('search choice sends only the selected provider and keeps draft text local',()=>{
  const {input,by,targets,apply,enter}=setup(false,{search_engine:'duckduckgo'});
  input.value='local draft';
  by('engine-btn').onclick();
  assert.deepEqual(targets,['rustle:search/google']);
  apply({search_engine:'google'});
  assert.equal(input.value,'local draft');
  enter('rust');
  assert.equal(targets[1],'https://www.google.com/search?q=rust');
  by('engine-btn').onclick();
  assert.equal(targets[2],'rustle:search/duckduckgo');
  enter('rust');
  assert.equal(targets[3],'https://duckduckgo.com/?q=rust');
});

test('Porcelain follows the system or an explicit choice without losing the draft',()=>{
  const {by,apply,input}=setup(false,{skin:'porcelain',theme:'system',eva:false});
  input.value='local draft';
  for(const [theme,day,night] of [['dark','not all','all'],['light','all','not all'],
    ['system','(prefers-color-scheme: light)','(prefers-color-scheme: dark)']]){
    apply({skin:'porcelain',theme});
    assert.equal(by('day-palette').media,day);
    assert.equal(by('night-peak').media,night);
    assert.equal(input.value,'local draft');
  }
});
test('quick links are immediate, online choices are delayed and never direct links',()=>{
  const {input,targets,by,timers,suggestions}=setup(false,{search_engine:'google'});
  const list=by('search-options');
  input.value='git';input.oninput({});
  assert.equal(list.hidden,false);
  assert.equal(targets.length,0);
  timers.get(300)();
  const serial=Number(targets.pop().match(/^rustle:suggest\/(\d+)\?q=git$/)[1]);
  suggestions(serial,['https://example.org','git','git hub','git hub']);
  assert.equal(list.children.length,3);
  const key=key=>input.onkeydown({key,preventDefault(){}});
  key('ArrowDown');key('ArrowDown');key('Enter');
  assert.equal(new URL(targets.pop()).searchParams.get('q'),'https://example.org');
  assert.equal(list.hidden,true);
  suggestions(serial,['stale']);
  assert.equal(list.hidden,true);
  input.value='git';input.oninput({});key('ArrowUp');key('Enter');
  assert.equal(targets.pop(),'https://github.com/');
});
test('no online request for private, paste, address, composition or dismissed input',()=>{
  const {input,timers,document}=setup(false,{});
  for(const [value,evt] of [['https://example.org',{}],['git',{isComposing:true}],['email@host',{}],['text',{inputType:'insertFromPaste'}]]){
    input.value=value;input.oninput(evt);assert.ok(!timers.has(300));
  }
  input.value='git';input.oninput({});
  input.onkeydown({key:'Escape',preventDefault(){}});
  assert.ok(!timers.has(300));
  document.body.dataset.private='true';
  input.oninput({});assert.ok(!timers.has(300));
});
test('late suggestions and retries cannot override newer input',()=>{
  const {input,by,targets,timers,retry,suggestions}=setup(false,{});
  const type=value=>{
    input.value=value;input.oninput({});timers.get(300)();
    return Number(targets.pop().match(/suggest\/(\d+)/)[1]);
  };
  const old=type('cat'),current=type('catalog');
  retry(old);
  assert.deepEqual(targets,[]);
  retry(current);
  assert.equal(targets.pop(),'rustle:suggest/'+current+'?q=catalog');
  suggestions(current,['catalog of books']);
  suggestions(old,['cats']);
  assert.equal(by('search-options').children[0].children[0].textContent,'catalog of books');
});
