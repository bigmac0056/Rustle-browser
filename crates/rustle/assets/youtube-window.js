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

  let active = null;
  function restore() {
    if (!active) return;
    const { player, undo, observer } = active;
    active = null;
    observer.disconnect();
    player.removeEventListener('toggle', check);
    if (player.matches(':popover-open')) player.hidePopover();
    player.removeAttribute('popover');
    undo.forEach(fn => fn());
    window.dispatchEvent(new Event('resize'));
  }
  function check() {
    if (active && (!active.player.isConnected || !active.player.matches(':popover-open'))) restore();
  }
  function toggle(event) {
    if (event.shiftKey || event.altKey || event.metaKey || event.ctrlKey || !event.isTrusted ||
        document.fullscreenElement || document.webkitFullscreenElement) return;
    if (active) {
      event.preventDefault();
      event.stopImmediatePropagation();
      restore();
      return;
    }
    const player = document.querySelector('#movie_player');
    const video = player?.querySelector('video.html5-main-video');
    if (!player?.showPopover || !video || player.hasAttribute('popover') ||
        location.pathname !== '/watch') return;
    player.setAttribute('popover','manual');
    try { player.showPopover(); }
    catch { player.removeAttribute('popover'); return; }
    event.preventDefault();
    event.stopImmediatePropagation();
    const undo = [];
    function set(node, rules) {
      for (const [key, value] of Object.entries(rules)) {
        const old = node.style.getPropertyValue(key);
        const priority = node.style.getPropertyPriority(key);
        node.style.setProperty(key, value, 'important');
        undo.push(() => {
          if (node.style.getPropertyPriority(key) === 'important')
            node.style.setProperty(key, old, priority);
        });
      }
    }
    set(document.documentElement, {overflow:'hidden'});
    set(player, {position:'fixed', inset:'0', margin:'0', padding:'0', border:'0',
      width:'100vw', height:'100vh', 'max-width':'none', 'max-height':'none', 'background-color':'black'});
    set(video, {width:'100%',height:'100%',left:'0',top:'0','object-fit':'contain'});
    const controls = player.querySelector('.ytp-chrome-bottom');
    if (controls) set(controls, {width:'calc(100% - 24px)', left:'12px'});
    const observer = new MutationObserver(check);
    observer.observe(document.documentElement,{childList:true,subtree:true});
    active = {player,undo,observer};
    player.addEventListener('toggle',check);
    window.dispatchEvent(new Event('resize'));
  }
  window.addEventListener('click', e => {
    if (e.target.closest?.('#movie_player .ytp-fullscreen-button')) toggle(e);
  }, true);
  window.addEventListener('dblclick', e => {
    if (e.target.matches?.('#movie_player video.html5-main-video')) toggle(e);
  }, true);
  window.addEventListener('keydown', e => {
    if (e.repeat || e.isComposing) return;
    if (e.key === 'Escape' && active) {
      e.preventDefault();
      e.stopImmediatePropagation();
      restore();
    } else if (e.code === 'KeyF' && !e.target.isContentEditable &&
               !e.target.closest?.('input,textarea,select,[role=textbox]')) toggle(e);
  }, true);
  for (const type of ['yt-navigate-start','pagehide','popstate'])
    window.addEventListener(type, restore, true);
})();
