// Only evaluated by Rust in the dedicated main-frame WKContentWorld.
// Rendered text nodes only, with no in-page bridge or reads from controls.
((token, capture) => {
  const body=document.body;
  if (!body || document.hidden || document.readyState!=='complete' || document.designMode==='on') return null;
  const key='__rustleCompareDocV1';
  if (!Object.hasOwn(globalThis,key)) {
    Object.defineProperty(globalThis,key,{value:new WeakMap()});
  }
  const docs=globalThis[key];
  const last=docs.get(document);
  if (!capture) return last===token ? {marker:last,href:location.href} : null;
  if (last!==undefined && BigInt(last)>=BigInt(token)) return null;
  docs.set(document,token);
  const blocked='form,input,textarea,select,button,option,optgroup,label,datalist,fieldset,output,script,style,template,noscript,iframe,frame,object,embed,canvas,svg,video,audio,[hidden],[inert],[aria-hidden="true" i],[contenteditable],[role="textbox" i],[role="combobox" i],[role="searchbox" i],[role="spinbutton" i],[role="slider" i],[role="checkbox" i],[role="radio" i],[role="switch" i],[role="listbox" i],[role="option" i],[role="button" i],[role="menu" i],[role="menuitem" i],[role="menuitemcheckbox" i],[role="menuitemradio" i],[role="tablist" i],[role="tab" i],[role="tree" i],[role="treeitem" i],[role="grid" i],[role="treegrid" i],[role="gridcell" i],[role="scrollbar" i],[role="link" i],[role="progressbar" i],[role="meter" i],[role="separator" i]';
  const clean=s=>s.replace(/[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g,' ').replace(/\s+/gu,' ').trim();
  function shown(e) {
    if (e.matches(blocked) || e.isContentEditable) return false;
    const st=getComputedStyle(e);
    return st.display!=='none' && st.visibility==='visible' && Number(st.opacity)!==0 &&
      st.contentVisibility!=='hidden' && st.clip==='auto' && st.clipPath==='none';
  }
  // Stay in the main landmark when one exists, otherwise use the first article
  // or body. Refuse a hidden/unsafe landmark (including ancestors above body).
  const root=body.querySelector('main,[role="main" i]') || body.querySelector('article') || body;
  for (let e=root,depth=0; e; e=e.parentElement)
    if (++depth>96 || !shown(e)) return null;
  const href=location.href, parts=[];
  let truncated=false, nodes=0, seen=0, total=0;
  const stack=[root];
  while (stack.length) {
    if (++nodes>5000 || seen>=24000) { truncated=true; break; }
    const n=stack.pop();
    if (n!==root && n.nextSibling) stack.push(n.nextSibling);
    if (n.nodeType===1) {
      if (!shown(n)) continue;
      if (n.firstChild) stack.push(n.firstChild);
      continue;
    }
    if (n.nodeType!==3 || !n.length) continue;
    const range=document.createRange();
    range.selectNodeContents(n);
    const rect=range.getBoundingClientRect();
    if (rect.width<=0 || rect.height<=0 || rect.right<=0 || rect.bottom<=0 ||
        rect.left>=innerWidth || rect.top>=innerHeight) continue;
    const read=Math.min(n.length,24000-seen,8002);
    seen+=read;
    const chars=Array.from(clean(n.substringData(0,read)));
    const room=4000-total-(parts.length ? 1:0);
    if (room<=0) { truncated=true; break; }
    if (chars.length) {
      if (parts.length) total++;
      parts.push(chars.slice(0,room).join(''));
      total+=Math.min(chars.length,room);
    }
    if (chars.length>room || read<n.length) { truncated=true; break; }
  }
  return {marker:token,href,name:clean(document.title.slice(0,960)),text:parts.join(' '),truncated};
})
