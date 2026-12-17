(() => {
  // Renderer-local bookmarks, not text or a command bridge. WebKit can
  // collapse its selection when the separate sidebar child receives focus.
  const forbidden = 'form,input,textarea,select,button,datalist,fieldset,[hidden],[inert],[aria-hidden="true"],[contenteditable],[role="textbox"],[role="combobox"],[role="searchbox"],[role="spinbutton"]';
  let last;
  function clear() { last = undefined; }
  function eligible(node) {
    let e = node.nodeType === Node.ELEMENT_NODE ? node : node.parentElement;
    if (!e || !document.body?.contains(e) || e.closest(forbidden)) return false;
    for (let depth=0; e && depth<64; ++depth, e=e.parentElement) {
      const s=getComputedStyle(e);
      if (s.display==='none'||s.visibility==='hidden'||s.visibility==='collapse'||s.opacity==='0'||s.contentVisibility==='hidden') return false;
      if (e===document.body) return true;
    }
    return false;
  }
  function remember() {
    const s=window.getSelection();
    // A collapse caused by native blur is not a content-side user deselection.
    if (!s || s.isCollapsed) return;
    const ranges=[];
    for (let i=0; i<Math.min(s.rangeCount,8); ++i) {
      const r=s.getRangeAt(i);
      if (!r.collapsed && eligible(r.startContainer) && eligible(r.endContainer)) ranges.push(r.cloneRange());
    }
    last=ranges.length?{ranges,at:performance.now(),href:location.href}:undefined;
  }
  document.addEventListener('selectionchange', remember, {passive:true});
  window.addEventListener('blur', remember, {passive:true});
  document.addEventListener('pointerdown', clear, {capture:true,passive:true});
  document.addEventListener('keydown', e => {
    if (!e.metaKey&&!e.ctrlKey&&!e.altKey && !['Shift','Control','Alt','Meta'].includes(e.key)) clear();
  }, {capture:true,passive:true});
  window.addEventListener('pagehide',clear,{passive:true});
  window.addEventListener('hashchange',clear,{passive:true});
  window.addEventListener('popstate',clear,{passive:true});
  Object.defineProperty(window,'__rustleSelectedRanges', {value: () => {
    if (!last||performance.now()-last.at>90000||location.href!==last.href) return [];
    return last.ranges.filter(r=>!r.collapsed && r.startContainer.isConnected
      && r.endContainer.isConnected && eligible(r.startContainer)&&eligible(r.endContainer))
      .map(r=>r.cloneRange());
  }});
})()
