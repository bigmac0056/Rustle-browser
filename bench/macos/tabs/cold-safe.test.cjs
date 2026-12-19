const { test } = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const probe = new vm.Script(fs.readFileSync(__dirname + '/cold-safe.js', 'utf8'));

function eligible(elements, special = false) {
  const document = {
    readyState: 'complete',
    querySelector: () => special,
    querySelectorAll: () => elements,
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
