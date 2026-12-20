(() => {
  if (location.origin !== 'https://www.youtube.com' ||
      !['/', '/watch'].includes(location.pathname) ||
      window.__rustleUneditedVideoPage !== true || document.readyState !== 'complete' ||
      window.opener || document.pictureInPictureElement || document.fullscreenElement ||
      document.hasFocus()) return false;
  // Inspect open component trees locally. Never return fields to the browser.
  const roots = [document];
  for (const root of roots) {
    if (root.querySelector('object,embed,input[type=file],input[type=password],:popover-open')) return false;
    for (const el of root.querySelectorAll('iframe')) {
      if (el.getBoundingClientRect().width > 1 && el.getBoundingClientRect().height > 1) return false;
    }
    for (const el of root.querySelectorAll('video,audio')) {
      if (!el.paused || el.srcObject || el.webkitPresentationMode === 'picture-in-picture') return false;
    }
    for (const el of root.querySelectorAll('input,textarea,option,[contenteditable],[role=textbox]')) {
      if (el.tagName === 'OPTION') {
        if (el.selected !== el.defaultSelected) return false;
      } else if (el.matches('input,textarea')) {
        if (el.type !== 'hidden' && (el.value !== el.defaultValue || el.checked !== el.defaultChecked)) return false;
      } else if (el.textContent.trim()) return false;
    }
    for (const el of root.querySelectorAll('*')) if (el.shadowRoot) roots.push(el.shadowRoot);
  }
  return true;
})()
