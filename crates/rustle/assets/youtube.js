// Called at DocumentStart with the exact, enabled hosts supplied by Rust.
((hosts) => {
  if (location.protocol !== 'https:' || !hosts.includes(location.hostname.replace(/\.$/, ''))) return;

  // Feed ads are separate from player ad slots. Match the ad renderer, never
  // a translated label or a title. CSS follows SPA updates and recycled cards.
  if (typeof document !== 'undefined') {
    const ads = ':is(ytd-ad-slot-renderer,ytd-in-feed-ad-layout-renderer,ytd-promoted-sparkles-web-renderer,ytd-promoted-video-renderer,ytm-promoted-sparkles-web-renderer,ytm-ad-slot-renderer,ad-slot-renderer)';
    const css = ads + ', :is(ytd-rich-item-renderer,ytm-rich-item-renderer,yt-lockup-view-model):has(' + ads + ') { display:none !important }';
    const install = () => {
      try {
        const sheet = new CSSStyleSheet();
        sheet.replaceSync(css);
        document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
      } catch {
        const style = document.createElement('style');
        style.textContent = css;
        (document.head || document.documentElement)?.append(style);
      }
    };
    if (document.documentElement) install();
    else document.addEventListener('DOMContentLoaded', install, {once:true});
  }

  // Work on decoded player objects only. Keep the original streams, captions,
  // status, tracking parameters and object identity. No media URL is blocked.
  const owns = Function.call.bind(Object.prototype.hasOwnProperty);
  function strip(player) {
    if (!player || typeof player !== 'object') return;
    delete player.adPlacements;
    delete player.adSlots;
    delete player.playerAds;
  }

  function clean(value) {
    if (!value || typeof value !== 'object') return value;
    if (owns(value, 'playabilityStatus') || owns(value, 'streamingData') ||
        owns(value, 'videoDetails') || owns(value, 'responseContext')) strip(value);
    if (owns(value, 'playerResponse')) strip(value.playerResponse);
    if (owns(value, 'player')) strip(value.player);
    return value;
  }

  // The first inline script assigns an object literal, bypassing JSON.parse.
  const name = 'ytInitialPlayerResponse';
  const descriptor = Object.getOwnPropertyDescriptor(window, name);
  if (!descriptor || (descriptor.configurable && descriptor.writable)) {
    let current = descriptor?.value;
    strip(current);
    Object.defineProperty(window, name, {
      configurable: true, enumerable: true,
      get() { return current; },
      set(value) { strip(value); current = value; }
    });
  }

  // In-page navigation uses both decoded fetch responses and text parsed
  // by the player. Never clone response bodies or buffer the video stream.
  const parse = JSON.parse;
  JSON.parse = function parsePlayer(text, reviver) {
    const value = parse(text, reviver);
    return typeof reviver === 'function' ? value : clean(value);
  };
  const json = Response.prototype.json;
  Response.prototype.json = function jsonPlayer() {
    return json.call(this).then(clean);
  };
  const xhr = Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, 'response');
  if (xhr?.get && xhr.configurable) {
    Object.defineProperty(XMLHttpRequest.prototype, 'response', {
      ...xhr,
      get() {
        const value = xhr.get.call(this);
        return this.responseType === 'json' ? clean(value) : value;
      }
    });
  }
})
