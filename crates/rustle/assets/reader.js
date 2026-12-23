(() => {
  const id = 'rustle-reading-view';
  const old = document.querySelector('dialog#'+id+'[data-rustle-reader]');
  if (old) { old.close(); return; }
  const main = document.querySelector('main,[role=main]') || document.body;
  const root = main?.querySelector('#mw-content-text .mw-parser-output,[itemprop="articleBody"]') || main?.querySelector('article') || main;
  if (!root) return;
  const dialog = document.createElement('dialog');
  dialog.id = id;
  dialog.dataset.rustleReader = '';
  dialog.setAttribute('aria-label','Режим чтения');
  const shadow = document.createElement('div');
  dialog.append(shadow);
  const view = shadow.attachShadow({mode:'closed'});
  const style = document.createElement('style');
  style.textContent = ':host{all:initial;display:block;background:#faf7ee;color:#2e2921;font:20px/1.75 Georgia,serif;min-height:100vh;overflow-wrap:anywhere}article{max-width:66ch;margin:auto;padding:28px}h1,h2,h3{line-height:1.22}img{max-width:100%;height:auto}pre{white-space:pre-wrap}button{position:sticky;top:12px;float:right;border:1px solid #aaa;border-radius:24px;background:#fff;color:#222;padding:10px 18px;cursor:pointer}@media(prefers-color-scheme:dark){:host{background:#222321;color:#eeeae3}}';
  const body = document.createElement('article');
  const close = document.createElement('button');
  close.textContent = 'Закрыть ×';
  close.onclick = () => dialog.close();
  body.append(close);
  const title = document.createElement('h1');
  title.textContent = root.querySelector('h1')?.innerText || main.querySelector('h1')?.innerText || document.title;
  body.append(title);
  // Rebuild only inert article markup. Never copy handlers, styles or arbitrary URLs.
  let remaining = 300000, images = 0, budget = 14000;
  const skip = 'nav,aside,footer,form,script,style,template,[hidden],[aria-hidden=true],[role=navigation],.navbox,.mw-editsection';
  const blocks = 'p,h2,h3,h4,h5,h6,ul,ol,pre,blockquote,figure,figcaption,img,table,dl';
  const info = '.infobox,[role=complementary],table.sidebar';
  const extra = document.createElement('details');
  const summary = document.createElement('summary');
  summary.textContent = 'Справочные сведения';
  extra.append(summary);
  function copy(source, parent, depth=0) {
    if (remaining<=0 || --budget<0 || depth>36) return;
    if (source.nodeType===3) {
      const text=source.data.slice(0,remaining);
      remaining-=text.length;
      parent.append(text);
      return;
    }
    if (source.nodeType!==1 || source.matches(skip)) return;
    const tag=source.tagName.toLowerCase();
    if (tag==='img') {
      if (images>=40 || !source.complete || source.naturalWidth<180 || !/^https?:/.test(source.currentSrc)) return;
      const img=document.createElement('img');
      img.referrerPolicy='no-referrer';
      img.src=source.currentSrc;
      img.alt=source.alt;
      parent.append(img);
      images++;
      return;
    }
    const safe=source.matches(blocks+',a,strong,b,i,em,sup,sub,br,code,li,dt,dd,caption,thead,tbody,tfoot,tr,td,th');
    const node=safe?document.createElement(tag):parent;
    if (tag==='a' && /^https?:\/\//i.test(source.href)) {
      node.href=source.href;
      node.rel='noreferrer';
    }
    if (tag==='td'||tag==='th') {
      node.colSpan=Math.min(50,source.colSpan);
      node.rowSpan=Math.min(100,source.rowSpan);
    }
    if (safe) parent.append(node);
    for (const child of source.childNodes) {
      if (remaining<=0 || budget<=0) break;
      copy(child,node,depth+1);
    }
  }
  const boxes=[];
  for (const item of root.querySelectorAll(blocks+','+info)) {
    if (remaining<=0 || budget<=0) break;
    const ancestor=item.parentElement?.closest(blocks+','+info);
    if ((ancestor && root.contains(ancestor) && ancestor!==root) ||
        item.closest(skip) || !item.getClientRects().length) continue;
    if (item.tagName==='P' && !item.textContent.trim() && !item.querySelector('img')) continue;
    if (item.matches(info)) boxes.push(item);
    else copy(item,body);
  }
  if (body.childElementCount===2) body.append(root.innerText.slice(0,remaining) || 'Текст статьи не найден.');
  else {
    // References in a long article can exhaust the main traversal budget.
    remaining=30000; budget=2000;
    for (const box of boxes) copy(box,extra);
    if (extra.childElementCount>1) body.append(extra);
  }
  style.textContent+='table{display:block;overflow:auto;border-collapse:collapse;font-size:.85em}td,th{padding:6px;border:1px solid #8887;text-align:start}summary{cursor:pointer}a{color:inherit}';
  view.append(style,body);
  dialog.style.cssText='position:fixed;inset:0;width:100%;max-width:none;height:100%;max-height:none;margin:0;padding:0;border:0;overflow:auto';
  dialog.onclose=()=>dialog.remove();
  document.body.append(dialog);
  dialog.showModal();
})();
