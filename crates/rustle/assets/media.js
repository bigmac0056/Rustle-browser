// Fixed actions for the main document. No page-supplied command or native bridge.
(op => {
  const media = Array.from(document.querySelectorAll('video,audio')).slice(0,64);
  const playing = m => !m.paused && !m.ended && m.readyState >= 2;
  const pip = m => m.webkitPresentationMode === 'picture-in-picture' || document.pictureInPictureElement === m;
  const state = window.__RUSTLE_DISPLAY_DATA_V3__;
  if (['pip','leave','return'].includes(op)) {
    const video = media.find(pip) || media.filter(m => m.tagName === 'VIDEO' && playing(m) && m.videoWidth && !m.disablePictureInPicture)
      .sort((a,b) => b.clientWidth*b.clientHeight - a.clientWidth*a.clientHeight)[0];
    if (!video || (op !== 'pip' && !state)) return;
    if (op === 'leave') {
      if (pip(video) || video.muted || !video.volume || video.clientWidth < 200 || video.clientHeight < 100) return;
      state.autoPip = video;
    } else {
      if (op === 'return' && (state.autoPip !== video || !pip(video))) return;
      if (state) state.autoPip = null;
    }
    if (video.webkitSupportsPresentationMode?.('picture-in-picture') && video.webkitSetPresentationMode) {
      video.webkitSetPresentationMode(pip(video) ? 'inline' : 'picture-in-picture');
    } else if (document.pictureInPictureEnabled) {
      const result = pip(video) ? document.exitPictureInPicture() : video.requestPictureInPicture();
      result?.catch(() => {});
    }
    return;
  }
  if (!state) return;
  if (op === 'mute') {
    state.silenced = new WeakMap();
    for (const m of media) if (playing(m) && !m.muted && m.volume > 0) {
      const entry = {src:m.currentSrc, resume:false};
      state.silenced.set(m,entry);
      // WebKit may pause on mute before document.hidden reflects the switch.
      // Only resume on explicit restore and only for immediate suspension.
      if (m.tagName === 'VIDEO' && m.addEventListener) {
        const start = performance.now();
        const paused = () => {
          entry.resume = performance.now() - start < 150 && !m.ended && !m.seeking;
          if (entry.resume) m.addEventListener('play',() => {entry.resume=false;},{once:true});
        };
        m.addEventListener('pause',paused,{once:true});
        setTimeout(() => m.removeEventListener('pause',paused),180);
      }
      m.muted = true;
      if (m.paused && !m.ended && !m.seeking) entry.resume = true;
    }
  } else if (op === 'restore' && state.silenced) {
    for (const m of media) {
      const entry=state.silenced.get(m);
      if (!entry || entry.src !== m.currentSrc || !m.muted) continue;
      m.muted = false;
      if (entry.resume && m.paused && !m.ended) m.play()?.catch(() => {});
    }
    state.silenced = null;
  }
})
