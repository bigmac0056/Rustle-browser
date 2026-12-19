browser.runtime.onMessage.addListener((message, sender, reply) => {
  if (message !== 'ping') return false;
  (async () => {
    await browser.storage.local.set({test:'pong'});
    const registered = await browser.scripting.getRegisteredContentScripts();
    if (!registered.length) {
      await browser.scripting.registerContentScripts(['MAIN','ISOLATED'].map(world => ({
        id:world.toLowerCase(), world, matches:['http://localhost/*'],
        js:[world.toLowerCase()+'.js'], runAt:'document_start',
        persistAcrossSessions:false
      })));
    }
    reply((await browser.storage.local.get('test')).test);
  })().catch(() => reply('error'));
  return true;
});
