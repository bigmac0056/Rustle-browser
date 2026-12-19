// Run against the patched copy of cold-safe.js from build.py, after applying guard.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');

const source = process.env.RUSTLE_GUARD_TEST_FILE;
test('guard protects potential component drafts without blocking plain pages', {skip: !source}, () => {
  const probe = new vm.Script(fs.readFileSync(source, 'utf8'));
  function accepted(nodes) {
    const document = {
      readyState: 'complete',
      querySelector: () => false,
      querySelectorAll: selector => selector === '*' ? nodes : [],
    };
    return probe.runInNewContext({window: {}, document});
  }
  assert.equal(accepted([{localName: 'input'}]), true);
  assert.equal(accepted([{localName: 'div', shadowRoot: {}}]), false);
  assert.equal(accepted([{localName: 'app-editor'}]), false);
});
