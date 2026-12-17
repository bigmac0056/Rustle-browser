/* This is a function expression evaluated only in a named main-frame WKContentWorld. */
(() => {
  'use strict';
  const MAX_TARGETS = 32, MAX_SCAN = 6000, MAX_DEPTH = 30;
  const MAX_SNAPSHOT_MS = 120000, MAX_HIGHLIGHT_MS = 60000;
  const BLOCKED = /(?:^|[^a-z0-9])(?:auth(?:enticate|entication|orize|orization)?|oauth2?|sso|mfa|2fa|otp|log[\s_-]*(?:in|on|out)|sign[\s_-]*(?:in|on|up|out)|register|registration|account|credentials?|pass(?:word|key|code)?|secret|captcha|challenge|security|verification|verify|pin|checkout|payment|pay|purchase|buy|order|billing|card|wallet|transfer|deposit|withdraw|bank|crypto|financial|subscribe|subscription|confirm|submit|send|delete|remove|destroy|erase|download|upload|install|extension|admin|settings|permission|consent|accept)(?:[^a-z0-9]|$)/i;
  const BLOCKED_OTHER = /(?:логин|парол|авторизац|аккаунт|вход|регистрац|код.{0,3}подтвержден|платёж|платеж|оплат|кошел|карт[ауые]|банк|перевод|заказ|покупк|удал|подтверд|отправ|скача|загруз|приватност|секрет|验证|密码|登录|支付|付款|认证|登入|支付|ログイン|パスワード|決済|認証)/iu;
  const FORM_OR_SIGNIN = "form,input[type=password],input[type=email],input[type=tel]," +
    "input[autocomplete]:not([autocomplete='off']),textarea[autocomplete]:not([autocomplete='off'])";
  const BAD_ANCESTOR = "form,dialog,[role=dialog],[role=alertdialog],[inert],[hidden]," +
    "[aria-hidden=true],[aria-disabled=true],[contenteditable]:not([contenteditable=false]),iframe,object,embed";
  const SAFE_BUTTON = /^(?:show|hide|expand|collapse|toggle)(?: |$)|^(?:details|more details|open menu|close menu)$|^(?:показать|скрыть|развернуть|свернуть|подробнее)(?: |$)/i;
  const FIELD_HINT = /(?:^|[^\p{L}])(?:search|find|filter|query|note|draft|text|поиск|фильтр|заметка|черновик|текст)(?:$|[^\p{L}])/iu;
  const FORBIDDEN_CHAR = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/u;
  const GENERATION = /^[a-z0-9_-]{1,80}$/i;
  const SET_INPUT = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  const SET_TEXT = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
  const CLICK = HTMLElement.prototype.click;
  let state = null;

  const error = (reason = 'stale') => ({ok: false, reason});
  const sameNode = (node, ancestor) => node === ancestor || ancestor.contains(node);

  function risky(str) {
    const normalized = str.replace(/([a-z])([A-Z])/g, '$1 $2').toLowerCase();
    return BLOCKED.test(normalized) || BLOCKED_OTHER.test(normalized);
  }

  function urlAllowed(url) {
    if (url.href.length > 3072 || url.username || url.password) return false;
    if (url.protocol !== 'https:' && !(url.protocol === 'http:' &&
        /^(?:localhost|127\.0\.0\.1|\[::1\])$/.test(url.hostname))) return false;
    const path = decodeURIComponent(url.pathname);
    const fragment = decodeURIComponent(url.hash);
    if (FORBIDDEN_CHAR.test(path) || risky(url.hostname) || risky(path) ||
        (fragment && (!/^#[\p{L}\p{N}_.-]{1,80}$/u.test(fragment) || risky(fragment)))) return false;
    for (const [key] of url.searchParams) {
      if (risky(key) || /^(?:session|code|token|state|key|email|number)$/i.test(key)) return false;
    }
    return true;
  }

  function sourceUrl() {
    if (window.top !== window || document.visibilityState !== 'visible' ||
        !document.body || !document.documentElement ||
        document.designMode !== 'off') return null;
    try {
      const url = new URL(location.href);
      return urlAllowed(url) ? url : null;
    } catch (_) { return null; }
  }

  function safeLabel(text) {
    if (typeof text !== 'string' || text.length > 240) return null;
    const cleaned = text.replace(/[\n\r\t ]+/g, ' ').trim();
    if (!cleaned || cleaned.length > 100 || FORBIDDEN_CHAR.test(cleaned) ||
        /[<>{}\[\]@]|(?:https?|data|file):|[0-9]{6,}/i.test(cleaned) || risky(cleaned)) return null;
    return cleaned;
  }

  function renderedLabel(node) {
    // Inspect only the candidate's bounded visible text, never hidden siblings,
    // HTML markup, form state, network data, or arbitrary accessible references.
    const direct = node.getAttribute('aria-label');
    if (node.hasAttribute('aria-labelledby')) return null;
    if (node instanceof HTMLInputElement || node instanceof HTMLTextAreaElement) {
      const placeholder = node.getAttribute('placeholder');
      if (placeholder !== null && placeholder !== '' && !safeLabel(placeholder)) return null;
      return safeLabel(direct);
    }
    const descendants = document.createTreeWalker(node, NodeFilter.SHOW_ELEMENT);
    for (let e=node, count=0; e; e=descendants.nextNode()) {
      if (++count > 32 || e.matches('img,svg,canvas,video,picture,object,embed')) return null;
      // A generated content label could present a substantially different
      // affordance from the DOM string against which the user consents.
      if (['::before','::after'].some(p => !['none','normal','""'].includes(getComputedStyle(e,p).content))) return null;
    }
    const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
    let result = '', count = 0;
    for (let t; (t = walker.nextNode());) {
      if (++count > 32 || t.length > 240 || result.length + t.length > 240) return null;
      let visible = true;
      for (let p = t.parentElement, depth = 0; p; p = p.parentElement) {
        if (++depth > MAX_DEPTH) return null;
        const css = getComputedStyle(p);
        if (p.matches('[hidden],[aria-hidden=true]') ||
            css.display === 'none' || css.visibility !== 'visible' || Number(css.opacity) < .5 ||
            css.fontSize === '0px' || css.color === 'rgba(0, 0, 0, 0)') {
          visible = false;
          break;
        }
        if (p === node) break;
      }
      if (visible) result += ' ' + t.data;
    }
    const visible = safeLabel(result);
    if (direct === null) return visible;
    const declared = safeLabel(direct);
    return visible && declared && declared.toLowerCase() === visible.toLowerCase() ? visible : null;
  }

  function ancestry(node) {
    const nodes = [];
    for (let e = node; e; e = e.parentElement) {
      if (nodes.length >= MAX_DEPTH) return null;
      nodes.push(e);
      if (e === document.documentElement) break;
    }
    return nodes[nodes.length - 1] === document.documentElement ? nodes : null;
  }

  function box(node, parents) {
    for (const e of parents) {
      const cs = getComputedStyle(e);
      if (cs.display === 'none' || cs.visibility !== 'visible' ||
          Number(cs.opacity) < .65 || cs.pointerEvents === 'none' ||
          cs.contentVisibility === 'hidden') return null;
    }
    const r = node.getBoundingClientRect();
    if (![r.x,r.y,r.width,r.height].every(Number.isFinite) || r.width < 12 || r.height < 12 ||
        r.left < 0 || r.top < 0 || r.right > innerWidth || r.bottom > innerHeight) return null;
    // Hit-testing all these points rejects overlapping interactive overlays and
    // offscreen/clipped/covered targets instead of scrolling or clicking through.
    const samples = [[.5,.5],[.2,.35],[.8,.65]];
    if (!samples.every(([x,y]) => {
      const hit = document.elementFromPoint(r.left+r.width*x, r.top+r.height*y);
      return hit && sameNode(hit, node);
    })) return null;
    return [r.x,r.y,r.width,r.height].map(v => Math.round(v * 2) / 2);
  }

  function hasRiskyMetadata(nodes) {
    const important = ['id','name','class','title','aria-label','placeholder','autocomplete','data-action'];
    for (const node of nodes) {
      for (const key of important) {
        const value = node.getAttribute(key);
        if (value !== null && (value.length > 300 || FORBIDDEN_CHAR.test(value) || risky(value))) return true;
      }
    }
    return false;
  }

  function controlled(element, type) {
    const ref = element.getAttribute('aria-controls');
    if (!ref || !/^[a-z][a-z0-9_.:-]{0,79}$/i.test(ref)) return null;
    const node = document.getElementById(ref);
    if (!node || node === element || node.getRootNode() !== document ||
        node.matches(FORM_OR_SIGNIN) || node.querySelector(FORM_OR_SIGNIN) ||
        hasRiskyMetadata([node]) || (type === 'tab' && node.getAttribute('role') !== 'tabpanel')) return null;
    return node;
  }

  function descriptor(node, src) {
    if (!(node instanceof HTMLElement) || node.getRootNode() !== document || !node.isConnected ||
        node.closest(BAD_ANCESTOR) || node.matches(':disabled') || node.hasAttribute('onclick') || node.hasAttribute('is')) return null;
    const parents = ancestry(node);
    if (!parents || hasRiskyMetadata(parents.slice(0, 7))) return null;
    const label = renderedLabel(node);
    if (!label) return null;
    let role, mode, href, control;
    if (node instanceof HTMLAnchorElement) {
      if (!node.hasAttribute('href') || node.hasAttribute('download') || node.hasAttribute('ping') ||
          node.hasAttribute('attributionsrc') || ![null,'','_self'].includes(node.getAttribute('target'))) return null;
      try {
        const url = new URL(node.href);
        if (url.origin !== src.origin || url.search || !urlAllowed(url) || url.href === src.href) return null;
        href = url.href;
      } catch (_) { return null; }
      role = 'link'; mode = 'link';
    } else if (node.localName === 'summary') {
      control = node.parentElement;
      if (!control || control.localName !== 'details' || control.firstElementChild !== node ||
          control.querySelector(FORM_OR_SIGNIN) || !SAFE_BUTTON.test(label)) return null;
      role = 'button'; mode = 'summary';
    } else if (node instanceof HTMLButtonElement) {
      if (node.getAttribute('type') !== 'button' || node.form !== null || node.hasAttribute('form') ||
          node.hasAttribute('formaction') || node.hasAttribute('formtarget') ||
          node.hasAttribute('popovertarget') || node.hasAttribute('commandfor')) return null;
      const isTab = node.getAttribute('role') === 'tab' &&
        ['true','false'].includes(node.getAttribute('aria-selected'));
      const expands = ['true','false'].includes(node.getAttribute('aria-expanded')) && SAFE_BUTTON.test(label);
      if (!isTab && !expands) return null;
      control = controlled(node, isTab ? 'tab' : 'disclosure');
      if (!control) return null;
      role = 'button'; mode = isTab ? 'tab' : 'disclosure';
    } else if (node instanceof HTMLInputElement || node instanceof HTMLTextAreaElement) {
      if (node instanceof HTMLInputElement && !['text','search'].includes(node.type)) return null;
      if (node.form !== null || node.hasAttribute('form') || node.readOnly || node.required ||
          node.hasAttribute('pattern') || node.hasAttribute('list') || node.hasAttribute('inputmode') ||
          node.hasAttribute('autocapitalize') || ![null,'off'].includes(node.getAttribute('autocomplete')) ||
          !FIELD_HINT.test(label)) return null;
      role = 'textbox'; mode = node instanceof HTMLInputElement ? 'input' : 'textarea';
    } else return null;
    const rect = box(node, parents);
    if (!rect) return null;
    const attrs = ['type','role','name','aria-controls','aria-expanded','aria-selected',
      'placeholder','aria-label','open','disabled','readonly','maxlength','href','target','form'];
    const fingerprint = JSON.stringify(attrs.map(a => node.getAttribute(a)));
    return {node, parents, label, role, mode, href, control, rect, fingerprint};
  }

  function scan(src) {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT);
    const entries = new Map();
    let visited = 0;
    for (let node; (node = walker.nextNode()) && ++visited <= MAX_SCAN;) {
      if (!['a','button','summary','input','textarea'].includes(node.localName)) continue;
      const entry = descriptor(node, src);
      if (entry) entries.set(entries.size + 1, entry);
      if (entries.size >= MAX_TARGETS) break;
    }
    return entries;
  }

  function publicTarget(id, entry) {
    const target = {id, role: entry.role, label: entry.label};
    if (entry.href !== undefined) target.href = entry.href;
    return target;
  }

  function publicSnapshot() {
    return {ok: true, href: state.href, targets: Array.from(state.entries, ([id, e]) => publicTarget(id, e))};
  }

  function sameEntry(a, b) {
    return a && b && a.node === b.node && a.control === b.control &&
      a.parents.length === b.parents.length && a.parents.every((x,i) => x === b.parents[i]) &&
      a.role === b.role && a.label === b.label && a.mode === b.mode && a.href === b.href &&
      a.fingerprint === b.fingerprint && a.rect.every((v,i) => v === b.rect[i]);
  }

  function touches(mutation, entry) {
    const target = mutation.target;
    const roots = entry.control ? [entry.node, entry.control] : [entry.node];
    if (mutation.type !== 'childList') {
      return roots.some(e => sameNode(target, e) || sameNode(e, target));
    }
    if (roots.some(e => sameNode(target, e))) return true;
    for (const change of [...mutation.addedNodes, ...mutation.removedNodes]) {
      if (roots.some(e => sameNode(change, e) || sameNode(e, change))) return true;
    }
    return false;
  }

  function noteMutations(mutations) {
    if (!state) return;
    if (mutations.length > 400 || mutations.some(m => m.addedNodes.length + m.removedNodes.length > 400)) {
      for (const id of state.entries.keys()) state.dirty.add(id);
      return;
    }
    for (const [id,e] of state.entries) {
      if (!state.dirty.has(id) && mutations.some(m => touches(m, e))) state.dirty.add(id);
    }
  }

  function unhighlight() {
    if (state && state.highlight) {
      state.highlight.overlay.remove();
      state.highlight = null;
    }
  }

  function clear() {
    if (state) {
      state.observer.disconnect();
      unhighlight();
      state = null;
    }
  }

  // World-local listeners only. DOM overlay never registers a command listener
  // and is not an authority: only the exact stored node can be checked/applied.
  addEventListener('pagehide', clear);
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState !== 'visible') clear();
  });

  function checked(src, command) {
    if (!state || state.g !== command.g || state.href !== src.href ||
        state.root !== document.documentElement || performance.now() - state.at > MAX_SNAPSHOT_MS) return false;
    noteMutations(state.observer.takeRecords());
    return true;
  }

  function paint(id, target) {
    const overlay = document.createElement('div');
    overlay.setAttribute('aria-hidden', 'true');
    overlay.setAttribute('data-rustle-agent-highlight', String(id));
    const [x,y,w,h] = target.rect;
    const declarations = {
      position:'fixed', left:x+'px', top:y+'px', width:w+'px', height:h+'px',
      'box-sizing':'border-box', outline:'3px solid #05d9ff', 'outline-offset':'1px',
      'box-shadow':'0 0 0 1px #111', 'pointer-events':'none', 'z-index':'2147483647',
      margin:'0', padding:'0', transform:'none', display:'block', opacity:'1', visibility:'visible',
    };
    for (const [key,value] of Object.entries(declarations)) overlay.style.setProperty(key,value,'important');
    const badge = document.createElement('span');
    badge.textContent = '#' + id;
    const badgeStyle = {
      position:'absolute', top:y >= 18 ? '-18px' : '0', right:'0', display:'block',
      'background-color':'#003447', color:'#fff', font:'bold 11px/15px sans-serif',
      padding:'0 3px', margin:'0', 'white-space':'nowrap', 'pointer-events':'none',
    };
    for (const [key,value] of Object.entries(badgeStyle)) badge.style.setProperty(key,value,'important');
    overlay.append(badge);
    document.documentElement.append(overlay);
    return {overlay, badge, id, at: performance.now(), style: overlay.getAttribute('style'),
      badgeStyle:badge.getAttribute('style')};
  }

  function overlayCurrent(entry, highlight) {
    if (!highlight || highlight.overlay.parentElement !== document.documentElement ||
        highlight.overlay.getAttribute('style') !== highlight.style ||
        highlight.badge.parentElement !== highlight.overlay ||
        highlight.badge.getAttribute('style') !== highlight.badgeStyle ||
        highlight.badge.textContent !== '#' + highlight.id ||
        performance.now()-highlight.at > MAX_HIGHLIGHT_MS) return false;
    const css = getComputedStyle(highlight.overlay);
    if (css.pointerEvents !== 'none' || css.visibility !== 'visible' || Number(css.opacity) < .65 ||
        css.display === 'none' || css.outlineStyle !== 'solid' || css.outlineWidth !== '3px' ||
        css.outlineColor !== 'rgb(5, 217, 255)') return false;
    const r = highlight.overlay.getBoundingClientRect();
    return [r.x,r.y,r.width,r.height].every((value,i) => Math.abs(value-entry.rect[i]) <= 1);
  }

  function acceptableFill(text, el) {
    if (typeof text !== 'string' || !text.trim() || text.length > 384 ||
        Array.from(text).length > 192 || !/^[\p{L}0-9 .,!?_'’\-]+$/u.test(text) ||
        /\.\.|(?:^| )(?:sk-|akia|ghp_|bearer)|\d{6}/i.test(text) ||
        text.split(' ').some(word => (word.match(/[0-9]/g)||[]).length >= 6)) return false;
    return el.maxLength < 0 || text.length <= el.maxLength;
  }

  return command => {
    try {
      if (command.cmd === 'clear') { clear(); return {ok:true}; }
      const src = sourceUrl();
      if (!src) { clear(); return error('out_of_scope'); }
      if (!GENERATION.test(command.g || '')) return error();
      if (command.cmd === 'snapshot') {
        clear();
        const observer = new MutationObserver(noteMutations);
        state = {g:command.g, href:src.href, root:document.documentElement, at:performance.now(),
          entries:scan(src), observer, dirty:new Set(), highlight:null};
        observer.observe(document.documentElement, {subtree:true, attributes:true, childList:true, characterData:true});
        return publicSnapshot();
      }
      if (!checked(src,command)) { clear(); return error(); }
      if (command.cmd === 'validate') {
        const live = scan(src);
        if (state.dirty.size || live.size !== state.entries.size ||
            Array.from(live).some(([id,e]) => !sameEntry(e,state.entries.get(id)))) return error();
        return publicSnapshot();
      }
      const old = state.entries.get(command.id);
      const live = old ? descriptor(old.node, src) : null;
      if (state.dirty.has(command.id) || !sameEntry(old,live)) {
        unhighlight();
        return error();
      }
      const result = {ok:true, href:src.href, target:publicTarget(command.id, live)};
      if (command.cmd === 'highlight') {
        unhighlight();
        state.highlight = paint(command.id,live);
        if (!overlayCurrent(live,state.highlight)) { unhighlight(); return error('not_highlighted'); }
        return result;
      }
      if (command.cmd === 'verify') {
        if (!state.highlight || state.highlight.id !== command.id || !overlayCurrent(live,state.highlight)) {
          unhighlight();
          return error('not_highlighted');
        }
        return result;
      }
      if (command.cmd !== 'apply') return error();
      if (!state.highlight || state.highlight.id !== command.id || !overlayCurrent(live,state.highlight)) {
        unhighlight();
        return error('not_highlighted');
      }
      // No await, event loop or page callback between comparing identity and
      // consuming the one-shot token. The native caller owns permission for this
      // exact operation. Navigate intentionally emits no page-side event.
      const element = live.node;
      const overlay = state.highlight.overlay;
      state.observer.disconnect();
      state = null;
      // Do not remove the DOM overlay before dispatch: an older page's
      // synchronous mutation handler could otherwise run between the final
      // identity check and the action. The overlay remains pointer-events:none.
      try {
        if (command.op === 'navigate' && live.role === 'link') return result;
        if (command.op === 'click' && live.role === 'button') {
          CLICK.call(element);
          return result;
        }
        if (command.op === 'fill' && live.role === 'textbox') {
          if (!acceptableFill(command.text,element)) return error('input_rejected');
          (live.mode === 'input' ? SET_INPUT : SET_TEXT).call(element,command.text);
          element.dispatchEvent(new Event('input',{bubbles:true}));
          return result;
        }
        return error('invalid_operation');
      } finally {
        overlay.remove();
      }
    } catch (_) {
      clear();
      return error();
    }
  };
})()
