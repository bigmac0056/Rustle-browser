const { test } = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const probe = new vm.Script(fs.readFileSync(__dirname + '/../crates/rustle/assets/cold-safe.js', 'utf8'));

function eligible(elements, special = false, nodes = []) {
  const document = {
    readyState: 'complete',
    querySelector: () => special,
    querySelectorAll: selector => selector === '*' ? nodes : elements,
  };
  return probe.runInNewContext({ window: {}, document });
}
test('allows an unchanged document', () => {
  assert.equal(eligible([]), true);
  assert.equal(eligible([{tagName: 'INPUT', value: 'abc', defaultValue: 'abc'}]), true);
});
test('rejects edits without exporting field values', () => {
  const fields = [
    {tagName: 'INPUT', value: 'draft', defaultValue: ''},
    {tagName: 'TEXTAREA', value: '', defaultValue: 'old'},
    {tagName: 'INPUT', checked: false, defaultChecked: true},
    {tagName: 'OPTION', selected: true, defaultSelected: false},
    {tagName: 'INPUT', type: 'password', value: 'x', defaultValue: 'x'},
  ];
  for (const field of fields) assert.equal(eligible([field]), false);
});
test('rejects embedded content and media', () => {
  assert.equal(eligible([], true), false);
  assert.equal(eligible([{tagName: 'AUDIO', paused: false}]), false);
  assert.equal(eligible([{tagName: 'VIDEO', paused: true, srcObject: {}}]), false);
  assert.equal(eligible([{tagName: 'VIDEO', paused: true, webkitPresentationMode: 'picture-in-picture'}]), false);
});
test('protects component trees', () => {
  assert.equal(eligible([], false, [{localName: 'div', shadowRoot: {}}]), false);
  assert.equal(eligible([], false, [{localName: 'draft-editor'}]), false);
  assert.equal(eligible([], false, [{localName: 'article'}]), true);
});

const videoProbe = new vm.Script(fs.readFileSync(__dirname+'/../crates/rustle/assets/youtube-cold.js','utf8'));
function videoEligible(fields, edited=false, playing=false) {
  const document = {
    readyState:'complete', hasFocus:()=>false, querySelector:()=>null,
    querySelectorAll:q=>q==='video,audio'?[{paused:!playing}]:q.startsWith('input,')?fields:[]
  };
  return videoProbe.runInNewContext({document, location:{origin:'https://www.youtube.com',pathname:'/watch'},
    window:{__rustleUneditedVideoPage:!edited}});
}
test('YouTube permits an empty uploader and automatic share checkbox only while unedited',()=>{
  const file={type:'file',files:[],matches:q=>q==='input,textarea'};
  const share={type:'checkbox',checked:true,defaultChecked:false,matches:q=>q==='input,textarea'||q.includes('ytp-share-panel-include-playlist-checkbox')};
  assert.equal(videoEligible([file,share]),true);
  assert.equal(videoEligible([file,share],true),false);
  assert.equal(videoEligible([file,share],false,true),false);
  assert.equal(videoEligible([{...file,files:[{}]}]),false);
  assert.equal(videoEligible([{...file,type:'text',value:'draft',defaultValue:''}]),false);
  assert.equal(videoEligible([{...share,matches:file.matches}]),false);
});
