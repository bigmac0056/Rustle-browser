(() => {
  // Display-only. No host calls, permissions or command channel. A page can
  // lie about its own metadata; the host treats these values as untrusted.
  const stateKey = '__RUSTLE_DISPLAY_DATA_V3__';
  let state = window[stateKey];
  if (!state || typeof state !== 'object') {
    state = { key: '', icon: '', run: 0 };
    Object.defineProperty(window, stateKey, { value: state });
  }
  const limit = 65536;
  // A site may list a CDN or SVG icon before the local raster version.
  // Pick a single declared candidate. Never probe other hosts or guess URLs.
  const icons = document.querySelectorAll('link[rel~="icon" i][href],link[rel~="apple-touch-icon" i][href]');
  let raw = '';
  for (let i = 0; i < Math.min(icons.length, 16); i++) {
    const link = icons[i];
    if (!link.href || link.href.length > limit || link.type?.toLowerCase() === 'image/svg+xml') continue;
    try {
      const u = new URL(link.href, location.href);
      if (u.protocol === 'data:' && /^data:image\/(png|jpeg|gif|webp);base64,/i.test(u.href)) {
        raw = u.href;
        break;
      }
      if ((u.protocol === 'https:' || u.protocol === 'http:') && u.origin === location.origin
          && !u.username && !u.password && !/\.svgz?$/i.test(u.pathname)) {
        raw = u.href;
        break;
      }
    } catch (_) {}
  }
  if (raw !== state.key) {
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
          if (!res.ok || !/^image\/(png|jpeg|gif|webp|x-icon|vnd\.microsoft\.icon)$/.test(type || '') || !res.body) { ctl.abort(); return; }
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
          const bytes = parts.join('');
          const ico = type === 'image/x-icon' || type === 'image/vnd.microsoft.icon';
          if (ico && (bytes.length < 22 || !bytes.startsWith('\x00\x00\x01\x00'))) return;
          image = 'data:' + (ico ? 'image/x-icon' : type) + ';base64,' + btoa(bytes);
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
  let playing = false, audible = false, muted = false, video = false, pip = false;
  const media = document.querySelectorAll('video,audio');
  for (let i=0; i<Math.min(media.length,64); i++) {
    const m = media[i];
    muted ||= !!(m.muted && state.silenced?.get(m)?.src === m.currentSrc);
    pip ||= m.webkitPresentationMode === 'picture-in-picture' || document.pictureInPictureElement === m;
    if (m.paused || m.ended || !(m.readyState >= 2)) continue;
    playing = true;
    audible ||= !m.muted && m.volume > 0 && (!m.audioTracks || m.audioTracks.length > 0);
    video ||= !!(m.videoWidth && !m.disablePictureInPicture &&
      (document.pictureInPictureEnabled || m.webkitSupportsPresentationMode?.('picture-in-picture')));
  }
  let youtubeBlocked = false;
  if (/^https:\/\/(?:www\.|m\.|music\.)?youtube\.com\//.test(location.href)) {
    const notices = document.querySelectorAll('ytd-enforcement-message-view-model,yt-playability-error-supported-renderers,yt-player-error-message-renderer,#movie_player .ytp-error,.ytp-error-content-wrap');
    for (let i=0; i<Math.min(notices.length,8); i++) {
      const el = notices[i];
      if (el.getClientRects().length && /ad[ -]?block(?:er|ing)|блокиров(?:щик|к[аиу])[^.]{0,25}реклам/i.test(el.textContent.slice(0,4096))) {
        youtubeBlocked = true;
        break;
      }
    }
  }
  return {youtubeBlocked,playing,audible,muted,video,pip,url:location.href.slice(0,16385), title:document.title.slice(0,960),
          ready:document.readyState === "complete", x:Number(window.scrollX), y:Number(window.scrollY),
          icon:typeof state.icon === 'string' && state.icon.length <= 8192 ? state.icon : ''};
})()
