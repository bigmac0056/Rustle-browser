const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const script = fs.readFileSync('crates/rustle/assets/translate.js','utf8');
function fixture(lang = 'en-US') {
  const url = 'https://example.org/';
  const element = (tag='p') => ({
    nodeType:1, getClientRects:()=>[{}], closest:selector=>selector.split(',').includes(tag)
  });
  const words = ['  The page  ','Learn more','private','code','editor','123','Hidden'];
  const nodes = words.map((data,i)=>({data,isConnected:true,
    parentElement:element(['p','a','textarea','code','[contenteditable]','p','[hidden]'][i])}));
  const document = {body:{},documentElement:{lang},activeElement:element(),
    createTreeWalker(){let i=0;return {nextNode:()=>nodes[i++]}}};
  const window = {getSelection:()=>({rangeCount:1,getRangeAt:()=>({commonAncestorContainer:element()}),toString:()=>words[1]})};
  const run = vm.runInNewContext(script,{document,window,location:{href:url},NodeFilter:{SHOW_TEXT:4},
    getComputedStyle:()=>({visibility:'visible'})});
  return {run,url,nodes,document,words};
}
test('round trip keeps links, skips editors, stale documents and changed text',()=>{
  const {run,url,nodes,words}=fixture();
  assert.equal(run('page',url+'other',1),null);
  const p=run('page',url,1);
  assert.equal(p.lang,'en');
  assert.deepEqual([...p.texts],['The page','Learn more']);
  assert.equal(run('apply',url,2,['a','b']),0);
  assert.equal(run('apply',url,1,['a']),0);
  nodes[1].data='site update';
  assert.equal(run('apply',url,1,['<img>$&','b']),1);
  assert.equal(nodes[0].data,'  <img>$&  ');
  assert.equal(run('page',url,3).translated,true);
  assert.equal(run('restore',url),1);
  assert.equal(nodes[0].data,words[0]);
  assert.equal(nodes[1].data,'site update');
});
test('selection excludes input fields and does not replace the page',()=>{
  const {run,url,nodes,document}=fixture();
  assert.equal(run('selection',url).texts[0],'Learn more');
  document.activeElement=nodes[2].parentElement;
  assert.equal(run('selection',url),null);
});
test('fallback language and page limits',()=>{
  const {run,url,nodes}=fixture('');
  for(const [code,text] of [['kk','Қазақ тілі'],['ru','Открыть окно'],['en','This is the page']]){
    nodes[0].data=text;
    assert.equal(run('page',url,1).lang,code);
  }
  nodes[0].data='a'.repeat(8001);
  assert.equal(run('page',url,1).limit,true);
});

test('Chinese language tags choose the correct local language pack',()=>{
  for (const [tag,code] of [['zh-TW','zh-Hant'],['zh-Hant-HK','zh-Hant'],['zh-Hans','zh-Hans'],['zh-CN','zh-Hans']]){
    const {run,url}=fixture(tag);
    assert.equal(run('page',url,1).lang,code);
  }
  const {run,url,words}=fixture('en');
  words[1]='我喜欢学习新的语言';
  assert.equal(run('selection',url).lang,'zh-Hans');
});
