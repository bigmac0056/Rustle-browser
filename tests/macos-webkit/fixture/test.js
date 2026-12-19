document.documentElement.dataset.extension = 'injected';
browser.runtime.sendMessage('ping').then(value => {
  document.documentElement.dataset.extension = value;
  document.documentElement.dataset.world = String(window.rustleLabIsolated === true && !window.rustleLabPage);
});
