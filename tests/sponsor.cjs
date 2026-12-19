const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const path = require('node:path');
const source = fs.readFileSync(path.join(__dirname,'../crates/rustle/assets/sponsor.js'),'utf8');

test('SponsorBlock checks active player, URL, timing and detaches on disable', () => {
  const events = new Map();
  const document = {
    addEventListener: (name,fn) => events.set(name,fn),
    removeEventListener: (name,fn) => {if (events.get(name) === fn) events.delete(name)},
    querySelectorAll: () => []
  };
  const id = 'abcdefghijk';
  const location = {href:'https://www.youtube.com/watch?v=' + id, pathname:'/watch'};
  const player = {matches:()=>false,getVideoData:()=>({video_id:id})};
  class HTMLVideoElement {closest() {return player}}
  const target = Object.assign(new HTMLVideoElement(),{duration:120,currentTime:10});
  const apply = vm.runInNewContext(source,{window:document,document,location,URL,HTMLVideoElement});
  const tick = () => events.get('timeupdate')?.({target});
  apply(id,[[10,25,120]]);
  for (const prop of ['paused','seeking','ended']) {
    target[prop] = true;
    tick();
    assert.equal(target.currentTime,10);
    target[prop] = false;
  }
  player.matches = () => true;
  tick();
  assert.equal(target.currentTime,10);
  player.matches = () => false;
  target.duration = 90;
  tick();
  assert.equal(target.currentTime,10);
  target.duration = 120;
  tick();
  assert.equal(target.currentTime,25);
  target.currentTime = 24.99;
  tick();
  assert.equal(target.currentTime,24.99);
  target.currentTime = 11;
  location.href += 'x';
  tick();
  assert.equal(target.currentTime,11);
  location.href = location.href.slice(0,-1);
  player.getVideoData = () => ({video_id:'another'});
  tick();
  assert.equal(target.currentTime,11);
  player.getVideoData = () => ({video_id:id});
  apply(null,[]);
  assert.equal(events.size,0);
  tick();
  assert.equal(target.currentTime,11);
  apply(id,[[10,25,120]]);
  events.get('pagehide')();
  assert.equal(events.size,0);
});
