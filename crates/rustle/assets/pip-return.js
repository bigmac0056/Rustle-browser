// Sample in WKContentWorld.defaultClientWorld, never the site's JS world.
// Rustle drives the clock, including when the source view is hidden.
(() => {
  const current = document.pictureInPictureElement ||
    [...document.querySelectorAll('video')].slice(0,64)
      .find(v => v.webkitPresentationMode === 'picture-in-picture');
  if (current) {
    window.__rustlePipVideo = current;
    return 'pip';
  }
  const video = window.__rustlePipVideo;
  delete window.__rustlePipVideo;
  if (!video) return 'idle';
  return video.isConnected && !video.paused && !video.ended &&
    (!video.webkitPresentationMode || video.webkitPresentationMode === 'inline')
    ? 'return' : 'dismiss';
})()
