// Same DocumentStart source as WKUserScript, without a browser profile or network.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const path = require('node:path');
const source = fs.readFileSync(path.join(__dirname, '../crates/rustle/assets/youtube.js'), 'utf8');
function page(hostname = 'www.youtube.com', protocol = 'https:') {
  const context = vm.createContext({location: {hostname, protocol}});
  const run = code => vm.runInContext(code, context);
  run(`
    const window = globalThis;
    const document = {documentElement:{},adoptedStyleSheets:['existing']};
    class CSSStyleSheet { replaceSync(css) { this.css = css; } }
    class Response {
      constructor(value) { this.value = value; }
      async json() { return this.value; }
    }
    class XMLHttpRequest {
      constructor(value, type) { this.value = value; this.responseType = type; }
      get response() { return this.value; }
    }
    const original = [JSON.parse, Response.prototype.json,
      Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, 'response').get];
    const payload = {playabilityStatus: {status:'OK'}, videoDetails:{videoId:'abc'},
      streamingData: {formats:[{url:'video'}]}, captions: {lang:'ru'},
      adPlacements:[{start:0},{start:240}], adSlots:[{slot:2}], playerAds:[{}]};
    const wire = JSON.stringify(payload);
  `);
  run(source + '(["www.youtube.com","m.youtube.com"]);');
  return run;
}

function checkVideo(p) {
  assert.equal(p.playabilityStatus.status, 'OK');
  assert.equal(p.streamingData.formats[0].url, 'video');
  assert.equal(p.captions.lang, 'ru');
  for (const k of ['adPlacements', 'adSlots', 'playerAds']) assert.ok(!Object.hasOwn(p,k));
}

test('DocumentStart filters the first inline assignment and subsequent replacements', () => {
  const run = page();
  checkVideo(run('var ytInitialPlayerResponse = payload; window.ytInitialPlayerResponse'));
  assert.equal(run('ytInitialPlayerResponse === payload'), true);
  checkVideo(run('window.ytInitialPlayerResponse = {...payload,adSlots:[1]}; ytInitialPlayerResponse'));
  assert.equal(run('ytInitialPlayerResponse = null; ytInitialPlayerResponse'), null);
});

test('next video and mid-roll data via text, fetch and JSON XHR retain playback fields', async () => {
  const run = page('m.youtube.com');
  checkVideo(run('JSON.parse(wire)'));
  checkVideo(run('JSON.parse(JSON.stringify({playerResponse:payload})).playerResponse'));
  checkVideo((await run('new Response({player:payload}).json()')).player);
  const xhr = page();
  assert.equal(xhr("new XMLHttpRequest(payload,'text').response.adPlacements.length"), 2);
  checkVideo(xhr("new XMLHttpRequest(payload,'json').response"));
  assert.equal(run('JSON.parse(\'{"responseContext":{},"adSlots":[1]}\').adSlots'), undefined);
});

test('unrelated data, parse errors and revivers keep their original behavior', () => {
  const run = page();
  assert.equal(run('JSON.parse(\'{"adSlots":2}\').adSlots'), 2);
  assert.equal(run('JSON.parse(wire, (k,v)=>v).playerAds.length'), 1);
  assert.throws(() => run("JSON.parse('{')"), {name:'SyntaxError'});
  assert.equal(run('JSON.parse("null")'), null);
});

test('non-HTTPS, excluded and lookalike hosts keep every native API intact', () => {
  for (const [host,protocol] of [['www.youtube.com','http:'],['music.youtube.com'],
      ['www.youtube.com.example.org'],['example.org']]) {
    const run = page(host,protocol);
    assert.equal(run(`JSON.parse === original[0] && Response.prototype.json === original[1] &&
      Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, 'response').get === original[2] &&
      !Object.hasOwn(window, 'ytInitialPlayerResponse')`), true);
  }
});

test('feed rules hide ad renderers only for enabled HTTPS hosts and preserve site sheets',()=>{
  const run=page();
  assert.equal(run('document.adoptedStyleSheets[0]'),'existing');
  const css=run('document.adoptedStyleSheets[1].css');
  assert.match(css,/ytd-ad-slot-renderer/);
  assert.match(css,/ytd-rich-item-renderer.*:has/);
  assert.doesNotMatch(css,/title|badge|aria-label/);
  for(const run of [page('www.youtube.com.example'),page('www.youtube.com','http:'),page('music.youtube.com')])
    assert.equal(run('document.adoptedStyleSheets.length'),1);
});
