// CPU-only fixture for the host-evaluated capture script; no renderer or network.
'use strict';
const fs=require('node:fs');
const vm=require('node:vm');
const path=require('node:path');
const assert=require('node:assert/strict');
const {test}=require('node:test');
const source=fs.readFileSync(path.join(__dirname,'../crates/rustle/assets/compare_capture.js'),'utf8');

function text(value, visible=true) {
  return {nodeType:3,length:value.length,visible,substringData(start,limit) {
    return value.slice(start,start+limit);
  }};
}
function element(tag, attrs={}, children=[]) {
  const node={nodeType:1, attrs, tag, isContentEditable:false, firstChild:children[0],
    matches(selector) {
      return selector.split(',').some(part=>{
        if (part===tag) return true;
        const m=/^\[([\w-]+)(?:="([^"]+)"(?: i)?)?\]$/.exec(part);
        return m && attrs[m[1]]!==undefined && (m[2]===undefined ||
          String(attrs[m[1]]).toLowerCase()===m[2].toLowerCase());
      });
    },
    querySelector(selector) {
      for (const child of children) if (child.nodeType===1) {
        if (child.matches(selector)) return child;
        const other=child.querySelector(selector);
        if (other) return other;
      }
      return null;
    },
  };
  for (const [i,child] of children.entries()) {
    child.parentElement=node;
    child.nextSibling=children[i+1];
  }
  return node;
}
function fixture(children) {
  const document={
    body:element('body',{},children), hidden:false, readyState:'complete',
    designMode:'off',title:'  Fixture   name  ',
    createRange() {
      return {selectNodeContents(n) { this.node=n; },getBoundingClientRect() {
        return this.node.visible ? {left:0,right:48,top:0,bottom:16,width:48,height:16}
          :{left:0,right:0,top:0,bottom:0,width:0,height:0};
      }};
    }
  };
  const context=vm.createContext({document,location:{href:'https://fixture.test/q?in-rust-only'},
    innerWidth:640,innerHeight:400,getComputedStyle(node) {
      return {display:'block',visibility:'visible',opacity:'1',contentVisibility:'visible',
        clip:'auto',clipPath:'none',...node.attrs.style};
    }});
  const capture=(token,collect=true)=>JSON.parse(JSON.stringify(vm.runInContext(
    source+'('+JSON.stringify(token)+','+collect+')',context)));
  return {capture,document,context};
}

test('isolated capture ignores controls, frame/hidden/editable text, chrome and offscreen nodes',()=>{
  const forbidden=[
    element('form',{},[text('form-canary'),element('input',{type:'password'},[text('password-canary')])]),
    element('div',{contenteditable:'true'},[text('editor-canary')]),
    element('div',{role:'searchbox'},[text('aria-canary')]),
    element('iframe',{},[text('frame-canary')]),
    element('div',{hidden:true},[text('hidden-canary')]),
    element('div',{style:{opacity:'0'}},[text('transparent-canary')]),
    element('div',{style:{clipPath:'inset(50%)'}},[text('clipped-canary')]),
    text('offscreen-canary',false),
  ];
  const {capture}=fixture([element('header',{},[text('chrome-canary')]),element('main',{},
    [text('  First   line '),...forbidden,element('p',{},[text(' Second ')]),text('   last')])]);
  const snap=capture('41');
  assert.deepEqual(snap,{marker:'41',href:'https://fixture.test/q?in-rust-only',
    name:'Fixture name',text:'First line Second last',truncated:false});
  assert.deepEqual(capture('41',false),{marker:'41',href:'https://fixture.test/q?in-rust-only'});
  assert.equal(capture('40'),null);
});

test('Unicode output has scalar cap and marker cannot validate a replaced document',()=>{
  const {capture,document,context}=fixture([element('article',{},[text('🦀'.repeat(4010))])]);
  const snap=capture('19');
  assert.equal(Array.from(snap.text).length,4000);
  assert.equal(snap.truncated,true);
  context.document={...document};
  assert.equal(capture('19',false),null);
  context.document.designMode='on';
  assert.equal(capture('20'),null);
});
