'use strict';
const {test} = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const script = require('node:fs').readFileSync(
  require('node:path').join(__dirname, '../crates/rustle/assets/metadata.js'), 'utf8');

// Exercise candidate selection and limits. Native image decoding runs in WebKit.
async function inspect(links, type, bytes) {
  const requests = [];
  const images = [];
  const document = {
    readyState: 'complete', title: 'Test',
    querySelectorAll: () => links.map(href=>({href})),
    createElement: () => ({
      getContext: () => ({drawImage(){}}),
      toDataURL: () => 'data:image/png;base64,TEST'
    })
  };
  const context = vm.createContext({
    window: {}, document, location: new URL('https://example.test/'),
    URL, btoa, AbortController, setTimeout, clearTimeout,
    Image: class {
      naturalWidth = 16;
      naturalHeight = 16;
      async decode() { images.push(this.src); }
    },
    fetch: async (url, options) => {
      requests.push([url, options.mode, options.redirect]);
      return new Response(bytes, {headers:{'Content-Type':type}});
    }
  });
  vm.runInContext(script, context);
  await new Promise(resolve=>setImmediate(resolve));
  const {icon} = vm.runInContext(script, context);
  return {requests,images,icon};
}

test('one declared local ICO candidate is normalized, without following redirects', async () => {
  const bytes = Buffer.alloc(24);
  bytes.set([0,0,1,0,1,0]);
  for (const mime of ['image/vnd.microsoft.icon','image/x-icon']) {
    const {requests,images,icon} = await inspect([
      'https://cdn.example.test/icon.png', '/vector.svg', '/favicon.ico'
    ],mime,bytes);
    assert.deepEqual(requests,[['https://example.test/favicon.ico','same-origin','error']]);
    assert.match(images[0],/^data:image\/x-icon;base64,/);
    assert.equal(icon,'data:image/png;base64,TEST');
  }
});
test('unsupported URLs, incorrect ICO headers and oversized images stay out of the shell', async () => {
  const {requests} = await inspect(['https://other.test/logo.png','https://a:b@example.test/icon.ico','file:///tmp/icon','/icon.svg'], 'image/png', Buffer.alloc(2));
  assert.deepEqual(requests,[]);
  for (const [mime, size] of [['image/x-icon',24],['image/svg+xml',20],['image/png',65537]]) {
    const {images,icon} = await inspect(['/favicon.ico'], mime, Buffer.alloc(size));
    assert.deepEqual(images,[]);
    assert.equal(icon,'');
  }
});
