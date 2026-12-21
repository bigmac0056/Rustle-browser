// Top-level macOS WebKit content only. No native bridge or site data export.
(() => {
  if (location.origin !== 'https://www.youtube.com' || window.top !== window) return;
  // Remember edits even after the site replaces its form or resets defaults.
  let edited = false;
  for (const type of ['input', 'change', 'beforeinput']) {
    window.addEventListener(type, e => {
      if (e.isTrusted && !e.target.closest?.('#movie_player .ytp-chrome-controls')) edited = true;
    }, true);
  }
  Object.defineProperty(window, '__rustleUneditedVideoPage', { get: () => !edited });
  // Leave fullscreen gestures and Escape to YouTube and WebKit.
})();
