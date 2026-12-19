(() => {
  if (document.readyState !== 'complete' || window.opener || document.pictureInPictureElement) return false;
  // Reject component trees we cannot inspect with ordinary document selectors.
  for (const node of document.querySelectorAll('*')) {
    if (node.shadowRoot || node.localName.includes('-')) return false;
  }
  if (document.querySelector('iframe,object,embed,canvas,[contenteditable],[role=textbox],input[type=file]')) return false;
  for (const el of document.querySelectorAll('input,textarea,option,audio,video')) {
    if (el.tagName === 'OPTION') {
      if (el.selected !== el.defaultSelected) return false;
    } else if (el.tagName === 'VIDEO' || el.tagName === 'AUDIO') {
      if (!el.paused || el.srcObject || el.webkitPresentationMode === 'picture-in-picture') return false;
    } else if (el.value !== el.defaultValue || el.checked !== el.defaultChecked || (el.type === 'password' && el.value)) return false;
  }
  return true;
})()
