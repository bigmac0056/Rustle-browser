(() => {
  const id = 'rustle-reading-view';
  const old = document.querySelector('dialog#'+id+'[data-rustle-reader]');
  if (old) { old.close(); return; }
  const root = document.querySelector('article') || document.querySelector('main,[role=main]') || document.body;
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
  title.textContent = root.querySelector('h1')?.innerText || document.title;
  body.append(title);
  let remaining = 300000, images = 0;
  for (const item of root.querySelectorAll('p,h2,h3,li,pre,figcaption,img')) {
    if (remaining <= 0 || body.childElementCount > 2000) break;
    if (item.closest('nav,aside,footer,form,[hidden],[aria-hidden=true]') || !item.getClientRects().length) continue;
    if (item.tagName === 'IMG') {
      if (images>=40 || !item.complete || item.naturalWidth < 180 || !/^https?:/.test(item.currentSrc)) continue;
      const image = document.createElement('img');
      image.referrerPolicy='no-referrer';
      image.src=item.currentSrc;
      image.alt=item.alt;
      body.append(image);
      images++;
      continue;
    }
    if (item.parentElement.closest('li,pre')) continue;
    const text = item.innerText.trim().slice(0,remaining);
    if (!text) continue;
    const node=document.createElement(item.tagName.toLowerCase());
    node.textContent=text;
    body.append(node);
    remaining-=text.length;
  }
  if (body.childElementCount===2) body.append(root.innerText.slice(0,remaining) || 'Текст статьи не найден.');
  view.append(style,body);
  dialog.style.cssText='position:fixed;inset:0;width:100%;max-width:none;height:100%;max-height:none;margin:0;padding:0;border:0;overflow:auto';
  dialog.onclose=()=>dialog.remove();
  document.body.append(dialog);
  dialog.showModal();
})();
