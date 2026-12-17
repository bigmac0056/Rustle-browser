(() => {
  // Display-only. No host calls, permissions or command channel. A page can
  // lie about its own metadata; the host treats these values as untrusted.
  const stateKey = '__RUSTLE_DISPLAY_DATA_V3__';
  let state = window[stateKey];
  if (!state || typeof state !== 'object') {
    state = { key: '', icon: '', run: 0 };
    Object.defineProperty(window, stateKey, { value: state });
  }
  const raw = document.querySelector('link[rel~="icon"][href]')?.href || '';
  const limit = 65536;
  if (raw !== state.key && raw.length <= limit) {
    state.key = raw;
    state.icon = '';
    const run = ++state.run;
    (async () => {
      if (!raw) return;
      const src = new URL(raw, location.href);
      let image;
      if (/^data:image\/(png|jpeg|gif|webp);base64,[a-z0-9+/=]+$/i.test(raw)) {
        image = src.href;
      } else if ((src.protocol === 'https:' || src.protocol === 'http:') && src.origin === location.origin) {
        const ctl = new AbortController();
        const timer = setTimeout(() => ctl.abort(), 2500);
        try {
          const res = await fetch(src.href, {mode:'same-origin', redirect:'error', credentials:'same-origin', signal:ctl.signal});
          const type = res.headers.get('content-type')?.split(';')[0].trim().toLowerCase();
          if (!res.ok || !/^image\/(png|jpeg|gif|webp)$/.test(type || '') || !res.body) { ctl.abort(); return; }
          const reader = res.body.getReader();
          const parts = [];
          let size = 0;
          while (true) {
            const {done,value} = await reader.read();
            if (done) break;
            size += value.length;
            if (size > limit) { await reader.cancel(); return; }
            for (let j=0; j<value.length; j+=4096) {
              parts.push(String.fromCharCode(...value.subarray(j,j+4096)));
            }
          }
          image = 'data:' + type + ';base64,' + btoa(parts.join(''));
        } finally {
          clearTimeout(timer);
        }
      } else return;
      const img = new Image();
      img.src = image;
      await img.decode();
      if (!img.naturalWidth || !img.naturalHeight || img.naturalWidth > 1024 || img.naturalHeight > 1024) return;
      const canvas = document.createElement('canvas');
      canvas.width = canvas.height = 24;
      canvas.getContext('2d').drawImage(img, 0, 0, 24, 24);
      const result = canvas.toDataURL('image/png');
      if (run === state.run) state.icon = result.length <= 8192 ? result : '';
    })().catch(() => {});
  }
  return {url:location.href.slice(0,16385), title:document.title.slice(0,960),
          ready:document.readyState === "complete", x:Number(window.scrollX), y:Number(window.scrollY),
          icon:typeof state.icon === 'string' && state.icon.length <= 8192 ? state.icon : ''};
})()
