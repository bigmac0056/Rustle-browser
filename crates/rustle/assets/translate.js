// Evaluated by the host in the main document. No network or command bridge.
// Keep node identities in this document only. Never interpret a reply as HTML.
(op, url, token, output) => {
  if (location.href !== url || !document.body) return null;
  const key = Symbol.for('rustle.translation.v1');
  const skip = 'script,style,noscript,template,code,pre,kbd,samp,svg,math,canvas,iframe,object,input,textarea,select,option,[contenteditable],[role="textbox"],[hidden],[inert],[aria-hidden="true"],[translate="no"],.notranslate';
  const allowed = el => el && !el.closest(skip) && !el.isContentEditable;
  function language(text, selection = false) {
    const tag = document.documentElement.lang.trim().toLowerCase();
    const declared = tag.split(/[-_]/)[0];
    if (selection && declared !== 'zh' && /[一-鿿]/.test(text) && !/[ぁ-ヿ가-힣]/.test(text)) return 'zh-Hans';
    if (declared === 'zh') return /[-_](hant|tw|hk|mo)(?:[-_]|$)/.test(tag) ? 'zh-Hant' : 'zh-Hans';
    if (/^[a-z]{2,3}$/.test(declared) && declared !== 'und') return declared;
    if (/[қңғәұү]/i.test(text)) return 'kk';
    if (/[іїєґ]/i.test(text)) return 'uk';
    if (/[а-яё]/i.test(text)) return 'ru';
    if (/[ぁ-ヿ]/.test(text)) return 'ja';
    if (/[가-힣]/.test(text)) return 'ko';
    if (/[一-鿿]/.test(text)) return 'zh';
    if (/[؀-ۿ]/.test(text)) return 'ar';
    const words = text.toLowerCase().match(/\p{L}+/gu) || [];
    const hints = {en:'the a to of and in for this is with you your from are on',de:'der die das und ist mit für ein eine von zu',fr:'le la les de des et pour une est un dans',es:'el los las de para que una en del por',tr:'ve bir bu için ile da ne olarak',it:'il gli della che per con nel di',pt:'os uma em para com por do da não'};
    let best = 1, code = '';
    for (const [lang, list] of Object.entries(hints)) {
      const set = new Set(list.split(' '));
      const score = words.filter(w => set.has(w)).length;
      if (score > best) { best = score; code = lang; }
    }
    return code;
  }
  const previous = window[key];
  if (op === 'restore') return previous?.restore() ?? 0;
  if (op === 'apply') return previous?.apply(token, output) ?? 0;
  if (op === 'selection') {
    const s = window.getSelection();
    if (!s?.rangeCount || s.isCollapsed || !allowed(document.activeElement)) return null;
    const range = s.getRangeAt(0);
    const root = range.commonAncestorContainer;
    if (!allowed(root.nodeType === 1 ? root : root.parentElement)) return null;
    const text = s.toString().trim();
    return text && text.length <= 8000 ? {lang:language(text,true), texts:[text]} : null;
  }
  if (previous?.translated) return {translated:true,lang:previous.lang,texts:[]};
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  const rows = [];
  let total = 0, visited = 0;
  for (let n; (n = walker.nextNode());) {
    if (++visited > 60000) return {limit:true};
    const text = n.data.trim(), el = n.parentElement;
    if (!/\p{L}/u.test(text) || !allowed(el) || !el.getClientRects().length ||
        getComputedStyle(el).visibility !== 'visible') continue;
    total += text.length;
    if (total > 60000 || rows.length >= 2500 || text.length > 8000) return {limit:true};
    rows.push({node:n, original:n.data, text});
  }
  const texts = rows.map(r => r.text);
  const lang = language(texts.join(' ').slice(0,4000));
  // A dismissed preview must not pin a detached subtree indefinitely.
  window[key] = {
    token, lang, translated:false,
    apply(id, values) {
      if (id !== token || this.translated || values?.length !== rows.length) return 0;
      let count = 0;
      rows.forEach((r,i) => {
        if (!r.node.isConnected || r.node.data !== r.original || !allowed(r.node.parentElement)) return;
        r.result = r.original.replace(r.text, () => values[i]);
        r.node.data = r.result;
        count++;
      });
      this.translated = count > 0;
      return count;
    },
    restore() {
      let count = 0;
      for (const r of rows) {
        if (r.result !== undefined && r.node.isConnected && r.node.data === r.result && allowed(r.node.parentElement)) {
          r.node.data = r.original;
          count++;
        }
      }
      delete window[key];
      return count;
    }
  };
  if (typeof setTimeout === 'function') setTimeout(() => {
    if (window[key]?.token === token && !window[key].translated) delete window[key];
  }, 310000);
  return {lang,texts};
}
