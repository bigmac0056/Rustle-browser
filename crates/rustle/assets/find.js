(function(query, direction){
  if(!query){globalThis.getSelection()?.removeAllRanges();return "0/0";}
  const walker=document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT), found=[];
  const escape=s=>s.replace(/[.*+?^${}()|[\]\\]/g,'\\$&');
  const re=new RegExp(escape(query),'giu');let node,visited=0,chars=0,limited=false;
  while((node=walker.nextNode())){
    if(++visited>20000||chars>3000000||found.length>=2000){limited=true;break}
    const p=node.parentElement;if(!p||p.closest('script,style,noscript,textarea,select,[hidden],[aria-hidden="true"]')||!p.getClientRects().length)continue;
    const s=node.nodeValue;chars+=s.length;re.lastIndex=0;
    let m;while((m=re.exec(s)) && found.length<2000){const r=document.createRange();r.setStart(node,m.index);r.setEnd(node,m.index+m[0].length);if(r.getClientRects().length)found.push(r)}
  }
  const sel=globalThis.getSelection();if(!sel||!found.length){sel?.removeAllRanges();return "0/0";}
  const prev=sel.rangeCount?sel.getRangeAt(0):null;let index=0;
  if(direction!==0){const p=prev?found.findIndex(r=>r.startContainer===prev.startContainer&&r.startOffset===prev.startOffset&&r.endOffset===prev.endOffset):-1;index=p<0?(direction<0?found.length-1:0):(p+direction+found.length)%found.length}
  const r=found[index];sel.removeAllRanges();sel.addRange(r);r.startContainer.parentElement?.scrollIntoView({block:'nearest',inline:'nearest'});return (index+1)+'/'+found.length+(limited?'+':'');
})
