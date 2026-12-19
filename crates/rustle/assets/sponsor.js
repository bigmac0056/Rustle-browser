((id, segments) => {
  const key = Symbol.for('rustle.sponsor');
  window[key]?.();
  if (!id) return;
  const matches = () => {
    const url = new URL(location.href);
    if (!['https://www.youtube.com', 'https://youtube.com', 'https://m.youtube.com',
          'https://music.youtube.com'].includes(url.origin)) return false;
    return url.pathname === '/watch' ? url.searchParams.get('v') === id :
      url.pathname === '/shorts/' + id || url.pathname === '/live/' + id;
  };
  if (!matches()) return;
  const lastSeek = new WeakMap();
  const skip = ({target: video}) => {
    if (!(video instanceof HTMLVideoElement) || video.paused || video.seeking || video.ended ||
        !Number.isFinite(video.duration) || !matches()) return;
    const player = video.closest('.html5-video-player');
    if (!player || player.matches('.ad-showing,.ad-interrupting,.ytp-live') ||
        (player.getVideoData?.()?.video_id || id) !== id) return;
    if (location.pathname.startsWith('/shorts/') && !video.closest('ytd-reel-video-renderer[is-active]')) return;
    const now = video.currentTime;
    // A player can clamp a seek to a frame just before the requested end.
    if (Math.abs(now - lastSeek.get(video)) < 0.1) return;
    lastSeek.delete(video);
    for (const [start,end,duration] of segments) {
      if (now >= start && now < end && end <= video.duration + 1 &&
          (!duration || Math.abs(duration - video.duration) <= 2)) {
        const to = Math.min(end, video.duration);
        if (to <= now) continue;
        lastSeek.set(video, to);
        video.currentTime = to;
        break;
      }
    }
  };
  const events = ['playing','timeupdate','seeked'];
  window[key] = () => {
    for (const event of events) document.removeEventListener(event, skip, true);
    window.removeEventListener('pagehide', window[key]);
    delete window[key];
  };
  window.addEventListener('pagehide', window[key], {once: true});
  for (const event of events) document.addEventListener(event, skip, true);
  for (const video of document.querySelectorAll('video')) skip({target: video});
})
