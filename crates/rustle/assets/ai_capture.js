// Rust substitutes only an integer and a boolean. This script queries the
// active document; it cannot invoke the Rust command bridge or make requests.
((limit, selection) => {
  const root = document.body;
  const ranges = [];
  if (selection) {
    const s = window.getSelection();
    if (s && !s.isCollapsed) {
      for (let i=0; i<Math.min(8,s.rangeCount); ++i) ranges.push(s.getRangeAt(i));
    } else {
      const last=typeof window.__rustleSelectedRanges==='function' ? window.__rustleSelectedRanges() : [];
      for (const r of (Array.isArray(last)?last.slice(0,8):[])) if (r instanceof Range && !r.collapsed) ranges.push(r);
    }
    if (!ranges.length) return {text:'',truncated:false,document:String(performance.timeOrigin)};
  }
  if (!root || limit<1) return {text:'',truncated:false,document:String(performance.timeOrigin)};
  const excluded = 'form,input,textarea,select,button,option,label,datalist,fieldset,script,style,template,noscript,iframe,object,embed,canvas,svg,[hidden],[inert],[aria-hidden="true"],[contenteditable],[role="textbox"],[role="combobox"],[role="searchbox"],[role="spinbutton"]';
  const pending=[root], parts=[];
  let nodes=0, total=0, input=0, truncated=false;
  const budget=Math.min(500000,Math.max(16384,limit*4));
  while (pending.length) {
    if (++nodes>6000 || input>=budget) {truncated=true;break;}
    const n=pending.pop();
    if (n!==root && n.nextSibling) pending.push(n.nextSibling);
    if (n.nodeType===1) {
      if (n.matches(excluded)) continue;
      const st=getComputedStyle(n);
      if (st.display==='none'||st.visibility==='hidden'||st.visibility==='collapse'||st.opacity==='0'||st.contentVisibility==='hidden') continue;
      if (n.firstChild) pending.push(n.firstChild);
      continue;
    }
    if (n.nodeType!==3 || !n.length) continue;
    let cuts=[];
    if (selection) {
      for (const r of ranges) {
        if (!r.intersectsNode(n)) continue;
        cuts.push([r.startContainer===n?r.startOffset:0, r.endContainer===n?r.endOffset:n.length]);
      }
    } else {
      const range=document.createRange(); range.selectNodeContents(n);
      // Page mode includes rendered text intersecting the current viewport,
      // excluding wholly off-screen text nodes.
      const rect=range.getBoundingClientRect();
      if (rect.width>0&&rect.height>0&&rect.right>0&&rect.bottom>0&&rect.left<innerWidth&&rect.top<innerHeight) cuts.push([0,n.length]);
    }
    for (const [start,finish] of cuts) {
      if (finish<=start) continue;
      const allowance=Math.min(finish-start,budget-input,(limit-total+1)*2);
      if (allowance<=0) {truncated=true;break;}
      input+=allowance;
      const value=n.substringData(start,allowance).replace(/[\u0000-\u001f\u007f]+/g,' ').replace(/\s+/gu,' ').trim();
      const chars=Array.from(value);
      if (!chars.length) continue;
      const room=limit-total-(parts.length?1:0);
      if (room<=0) {truncated=true;break;}
      parts.push(chars.slice(0,room).join(''));
      total+=Math.min(chars.length,room)+(parts.length>1?1:0);
      if (chars.length>room||allowance<finish-start){truncated=true;break;}
    }
    if (total>=limit||truncated) {truncated=truncated||pending.length>0;break;}
  }
  return {text:parts.join(' '),truncated,document:String(performance.timeOrigin)};
})
