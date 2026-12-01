// edom's side of a web page. The host injects this into every main frame at document
// start, in a content world of its own: the page's scripts cannot see or call it.
//
// It reports the page to the editor as strings posted to the `edom` message handler,
// each one s-expression (docs/design/decisions/webview.md, WV-0006):
//
//   (snap DOC TRUNCATED ITEM...)        the whole mirror
//   (patch DOC (ID ITEM...) ...)        the subtrees that replace the elements ID
//   (meta DOC "url" "title")            the URL or the title changed without a load
//   (focus DOC EDITABLE USER SECRET)    whether a text field has the page's focus, and
//                                       whether it is a secret's (secure input, R46)
//   (field DOC ID "kind" "label" "value")  the focused field, to edit in a buffer (WV-0042)
//   (written DOC ID OK)                 whether a buffer's text was written into field ID
//   (hints DOC ("label" ID "kind" "text") ...)
//   (error DOC "what went wrong in this script")
//   (stats DOC SNAPSHOTS PATCHES ITEMS CHARS MICROSECONDS MAX-MICROSECONDS)
//
// ITEM is `(o ID "name" "attr" "value" ...)` to open an element, `c` to close one, or a
// string for text. The list is flat, so a deep page does not nest the message.
//
// Bounds (the editor relies on them; they are stated in WV-0007):
//   - at most MAX_NODES items and MAX_TEXT characters of text in a message,
//   - at most one message every FLUSH_MIN ms, and after BUSY_FLUSHES of those in a row
//     backing off to one every FLUSH_MAX ms while the page keeps changing,
//   - a patch larger than PATCH_NODES items is sent as a snapshot.
(() => {
  'use strict';
  if (window.__edom) return;
  // A document's own properties read through its prototype: an element the page names
  // `activeElement` or `title` (a form, an image) overrides `activeElement()` in
  // every world, which would hide a focused password field from R46's secure input or
  // stop the mirror (spec/web/browser-security.md#R74). Taken at document start, before
  // the page has an element.
  const own = (name) => {
    const get = Object.getOwnPropertyDescriptor(Document.prototype, name).get;
    return () => get.call(document);
  };
  const activeElement = own('activeElement');
  const docTitle = own('title');
  const docRoot = own('documentElement');

  const MAX_NODES = 20000;
  const MAX_TEXT = 512 * 1024;
  const MAX_TEXT_NODE = 8192;
  // MIRROR_MAX_MESSAGE (8 MiB of UTF-8) less room for the last element written past the
  // check and for the message's head.
  const MAX_SIZE = 8 * 1024 * 1024 - 256 * 1024;
  // How deep the mirror's elements may nest (MIRROR_MAX_DEPTH): a kept element deeper than
  // that is a wrapper, its children standing in its place (spec/web/browser#R183).
  const MAX_DEPTH = 512;
  const PATCH_NODES = 4000;
  const FLUSH_MIN = 250;
  const FLUSH_MAX = 2000;
  const BUSY_FLUSHES = 4;
  const MAX_HINTS = 400;
  const VISIBILITY_CHECKS = 500;
  // The tallest element box drawn as the cursor where a selection has no text.
  const MAX_CARET_BOX = 48;

  // A PDF shown by WebKit's own viewer: the document is an `embed` of the plugin.
  const isPdf = () => document.contentType === 'application/pdf';

  const handler = window.webkit && window.webkit.messageHandlers &&
    window.webkit.messageHandlers.edom;
  const post = (text) => { if (handler) handler.postMessage(text); };

  // Names this document among the documents the view has shown. The number in front is
  // the time it was made (or brought back from the view's cache of pages), so that the
  // editor can tell a later document from an earlier one.
  const name = () => String(Date.now()) + '-' + String(Math.floor(Math.random() * 1e9));
  let DOC = name();

  // ----- s-expressions -----------------------------------------------------------------

  const quote = (text) => {
    let out = '"';
    for (let i = 0; i < text.length; i++) {
      const c = text.charCodeAt(i);
      if (c === 0x22) out += '\\"';
      else if (c === 0x5c) out += '\\\\';
      else if (c === 0x0a) out += '\\n';
      else if (c === 0x09) out += '\\t';
      else if (c === 0x0d) out += '\\r';
      else if (c < 0x20 || c === 0x7f) out += '\\u' + c.toString(16).padStart(4, '0');
      else if (c >= 0xd800 && c <= 0xdbff) {
        // A surrogate pair is kept; half of one is replaced.
        const d = text.charCodeAt(i + 1);
        if (d >= 0xdc00 && d <= 0xdfff) { out += text[i] + text[i + 1]; i++; }
        else out += '�';
      } else if (c >= 0xdc00 && c <= 0xdfff) out += '�';
      else out += text[i];
    }
    return out + '"';
  };

  // ----- ids ---------------------------------------------------------------------------

  let nextId = 1;
  const ids = new WeakMap();      // element -> id
  const byId = new Map();         // id -> WeakRef(element)
  const idOf = (el) => {
    let id = ids.get(el);
    if (!id) {
      id = nextId++;
      ids.set(el, id);
      byId.set(id, new WeakRef(el));
    }
    return id;
  };
  const elementOf = (id) => {
    const ref = byId.get(id);
    const el = ref && ref.deref();
    return el && el.isConnected ? el : null;
  };

  // ----- what is mirrored --------------------------------------------------------------

  const SKIP = new Set(['script', 'style', 'noscript', 'template', 'head', 'meta', 'link',
    'svg', 'canvas', 'video', 'audio', 'object', 'embed', 'source', 'track', 'map', 'area',
    'datalist', 'param', 'title', 'base']);
  const KEEP = new Set(['a', 'button', 'input', 'select', 'textarea', 'label', 'option',
    'summary', 'details', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'p', 'li', 'ul', 'ol', 'dl',
    'dt', 'dd', 'pre', 'blockquote', 'table', 'thead', 'tbody', 'tfoot', 'tr', 'td', 'th',
    'caption', 'figure', 'figcaption', 'img', 'main', 'nav', 'header', 'footer', 'aside',
    'section', 'article', 'form', 'fieldset', 'legend', 'address', 'hr', 'br', 'iframe',
    'body', 'dialog', 'menu', 'search']);
  // Kept only when what they hold, after flattening, starts a line of text of its own.
  const BLOCKISH = new Set(['div', 'center', 'hgroup']);
  // Kept elements that sit in a line of text; white space next to any other is dropped.
  const INLINE = new Set(['a', 'button', 'input', 'select', 'textarea', 'label', 'img']);
  const ATTRS = ['id', 'role', 'aria-label', 'name', 'type', 'placeholder', 'alt', 'title',
    'for', 'colspan', 'rowspan'];
  const WATCHED = ['href', 'hidden', 'aria-hidden', 'aria-label', 'role', 'value', 'alt',
    'disabled', 'open', 'checked', 'placeholder', 'class', 'style', 'type', 'autocomplete'];
  const TEXT_INPUTS = new Set(['', 'text', 'search', 'url', 'email', 'tel', 'number',
    'password', 'date', 'datetime-local', 'month', 'time', 'week']);

  // ----- what stays in the page (P-11) -------------------------------------------------

  // What the profile said before this script ran (WV-0033): in the private profile no
  // value of any form field is mirrored.
  const OPTIONS = globalThis.__edomOptions || {};
  const FORM_VALUES = OPTIONS.formValues !== false;
  // Fields that were ever `type=password`: a "show password" toggle that makes one
  // `type=text` does not make what is in it the mirror's.
  const wasPassword = new WeakSet();
  // What `autocomplete` says of a field whose value is a secret: card details, one-time
  // codes, passwords.
  const SECRET_AUTOCOMPLETE = (token) => token.startsWith('cc-') ||
    token === 'one-time-code' || token === 'new-password' || token === 'current-password';
  // Whether the page draws field `el` masked, as a password field is drawn
  // (`-webkit-text-security`): pages that make their own password fields use it
  // (spec/web/browser-security.md#R6).
  const masked = (el) => {
    const style = el.isConnected ? getComputedStyle(el) : null;
    const security = style ? (style.webkitTextSecurity ||
      style.getPropertyValue('-webkit-text-security')) : '';
    return !!security && security !== 'none';
  };
  // Whether form field `el` holds a secret: a password or a field that was one (or was
  // drawn masked), or a field whose `autocomplete` names a secret. Its value never leaves
  // the page.
  const secretField = (el) => {
    if ((el.getAttribute('type') || '').toLowerCase() === 'password') wasPassword.add(el);
    if (wasPassword.has(el)) return true;
    if (masked(el)) { wasPassword.add(el); return true; }
    const tokens = (el.getAttribute('autocomplete') || '').toLowerCase().split(/\s+/);
    return tokens.some(SECRET_AUTOCOMPLETE);
  };
  // Whether the value of form field `el` may be mirrored: never in the private profile,
  // never for a secret's field.
  const valueShown = (el) => {
    const secret = secretField(el);
    return FORM_VALUES && !secret;
  };
  // The longest text a field may hold to be edited in a buffer of the editor's.
  const MAX_FIELD = 1000000;

  const overlay = { root: null, caret: null };
  const emitted = new WeakSet();  // elements that were sent as elements of the mirror
  const shown = new WeakMap();    // element -> whether it was visible when last looked at

  const visible = (el) => {
    if (el.hidden || el.getAttribute('aria-hidden') === 'true') return false;
    if (el.checkVisibility && !el.checkVisibility()) return false;
    return true;
  };

  const isEditable = (el) => {
    if (!el || el === document.body) return false;
    const name = el.localName;
    if (name === 'textarea' || name === 'select') return true;
    if (name === 'input') return TEXT_INPUTS.has((el.getAttribute('type') || '').toLowerCase());
    return el.isContentEditable;
  };

  // The field that last had a user focus (`reportFocus`), for `p` after ESC blurred it:
  // not one the page focused itself, whose `focusin` WebKit marks trusted all the same
  // (spec/web/browser.md#R175).
  let lastEditable = null;
  // When edom last took the focus out of the page's field itself (`blur`, its ESC or a
  // command): the `focusout` that follows is the owner's (R76).
  let blurAsked = -1e9;

  // A serialisation in progress: the items and what is left of the budget.
  class Out {
    constructor() {
      this.items = [];
      this.nodes = 0;
      this.text = 0;
      this.truncated = false;
      this.inlineClosed = false;
      // How many elements the walk is inside, of those it sends.
      this.depth = 0;
      // An upper bound of the message's UTF-8 bytes so far: three a UTF-16 unit, quotes and
      // escapes included (spec/web/browser.md#R181).
      this.size = 0;
    }
    full() {
      // One element may add two items (itself and its alt or option text), so the walk
      // stops one short: a message never holds more than MAX_NODES, as the editor checks.
      if (this.nodes + 1 >= MAX_NODES || this.text >= MAX_TEXT || this.size >= MAX_SIZE) {
        this.truncated = true;
      }
      return this.truncated;
    }
  }

  const open = (el, name) => {
    let item = '(o ' + idOf(el) + ' ' + quote(name);
    for (const attr of ATTRS) {
      const value = el.getAttribute(attr);
      if (value !== null && value !== '') item += ' ' + quote(attr) + ' ' + quote(value.slice(0, 512));
    }
    if (name === 'a' || name === 'iframe') {
      const href = name === 'a' ? el.href : el.src;
      if (href) item += ' "href" ' + quote(String(href).slice(0, 2048));
    }
    if (name === 'input' || name === 'textarea' || name === 'select') {
      // What is typed into a password field, and other secrets, stay in the page.
      if (valueShown(el) && typeof el.value === 'string' && el.value !== '') {
        item += ' "value" ' + quote(el.value.slice(0, 512));
      }
      if (el.checked) item += ' "checked" "checked"';
      if (el.disabled) item += ' "disabled" "disabled"';
    }
    if (name === 'button' && el.disabled) item += ' "disabled" "disabled"';
    if (name === 'details' && el.open) item += ' "open" "open"';
    return item + ')';
  };

  // Append the mirror of `node` to `out`. `pre` says white space is kept. Returns nothing;
  // the caller looks at `out`.
  const walk = (node, out, pre) => {
    if (out.full()) return;
    if (node.nodeType === Node.TEXT_NODE) {
      let text = node.nodeValue;
      if (!pre) text = text.replace(/\s+/g, ' ');
      if (text === '') return;
      const last = out.items.length - 1;
      if (text === ' ') {
        // White space between blocks, or at the start of one, is not text.
        const before = last < 0 ? null : out.items[last];
        if (before === null || (before === 'c' && !out.inlineClosed)) return;
      }
      if (text.length > MAX_TEXT_NODE) { text = text.slice(0, MAX_TEXT_NODE); out.truncated = true; }
      if (last >= 0 && out.items[last] !== null && typeof out.items[last] === 'object') {
        // Texts side by side are one text.
        const merged = out.items[last];
        if (!pre && merged.text.endsWith(' ') && text.startsWith(' ')) text = text.slice(1);
        merged.text += text;
      } else {
        out.items.push({ text });
        out.nodes++;
      }
      out.text += text.length;
      out.size += text.length * 3 + 4;
      return;
    }
    if (node.nodeType !== Node.ELEMENT_NODE) return;
    const el = node;
    const name = el.localName;
    if (SKIP.has(name) || el === overlay.root) return;
    if (name === 'input' && (el.getAttribute('type') || '').toLowerCase() === 'hidden') return;
    const seen = visible(el);
    shown.set(el, seen);
    if (!seen) return;

    const role = el.getAttribute('role');
    const keep = KEEP.has(name) || (role !== null && role !== 'presentation' && role !== 'none');
    const blockish = !keep && BLOCKISH.has(name);
    if ((!keep && !blockish) || out.depth >= MAX_DEPTH) {
      // An inline wrapper: what it holds stands in its place.
      children(el, out, pre);
      return;
    }
    if (!INLINE.has(name)) dropSpace(out);
    const start = out.items.length;
    const nodes = out.nodes;
    out.items.push(null);
    out.nodes++;
    out.depth++;
    if (name === 'img') {
      const alt = el.getAttribute('alt');
      if (alt) { out.items.push({ text: alt.slice(0, 512) }); out.nodes++; out.text += alt.length; out.size += alt.length * 3 + 4; }
    } else if (name !== 'iframe' && name !== 'br' && name !== 'hr' && name !== 'input' &&
        name !== 'textarea') {
      if (name === 'select') {
        const option = valueShown(el) && el.selectedOptions && el.selectedOptions[0];
        if (option) { out.items.push({ text: option.text.slice(0, 512) }); out.nodes++; }
      } else {
        children(el, out, pre || name === 'pre');
      }
    }
    out.depth--;
    if (blockish) {
      // A `div` is kept if text or inline content is directly inside it once the
      // wrappers are gone; a `div` of blocks only adds nothing and is left out.
      let depth = 0;
      let direct = false;
      for (let i = start + 1; i < out.items.length && !direct; i++) {
        const item = out.items[i];
        if (item === 'c') depth--;
        else if (item !== null && typeof item === 'object') direct = depth === 0;
        else depth++;
      }
      if (!direct) {
        out.items.splice(start, 1);
        out.nodes--;
        return;
      }
    }
    if (out.nodes === nodes + 1 && !keep) {
      out.items.length = start;
      out.nodes = nodes;
      return;
    }
    dropSpace(out);
    out.items[start] = open(el, name);
    out.size += out.items[start].length * 3 + 4;
    out.items.push('c');
    out.inlineClosed = INLINE.has(name);
    emitted.add(el);
  };

  // Take back a text of one space at the end of what has been written.
  const dropSpace = (out) => {
    const last = out.items.length - 1;
    if (last < 0) return;
    const item = out.items[last];
    if (item !== null && typeof item === 'object' && item.text === ' ') {
      out.items.pop();
      out.nodes--;
    }
  };

  const children = (el, out, pre) => {
    for (let child = el.firstChild; child; child = child.nextSibling) {
      if (out.full()) return;
      walk(child, out, pre);
    }
    // Open shadow trees are part of what is on screen.
    if (el.shadowRoot) {
      for (let child = el.shadowRoot.firstChild; child; child = child.nextSibling) {
        if (out.full()) return;
        walk(child, out, pre);
      }
    }
  };

  const render = (out) => {
    let text = '';
    for (const item of out.items) {
      if (item === null) continue;
      text += ' ';
      if (typeof item === 'object') text += quote(item.text);
      else text += item;
    }
    return text;
  };

  const serialize = (el) => {
    const out = new Out();
    walk(el, out, false);
    return out;
  };

  // ----- sending -----------------------------------------------------------------------

  let sentSnapshot = false;
  let dirty = new Set();          // elements of the mirror whose subtrees are out of date
  let maybeShown = new Set();     // elements whose visibility may have changed
  let everything = false;
  let timer = null;
  let interval = FLUSH_MIN;
  let busy = 0;
  let lastFlush = 0;
  let lastUrl = '';
  let lastTitle = '';
  const stats = { snapshots: 0, patches: 0, items: 0, chars: 0, ms: 0, maxMs: 0 };

  // At most one message of a kind (`focus`, `meta`) per FLUSH_MIN, the latest state,
  // whatever events cause them: a page that focuses two fields in a loop, or changes its
  // title and hash in one, does not set the pace of edom's work
  // (spec/web/browser-security.md#R78). The first goes at once.
  // `key` names what a send says: one held back that says what the last one sent said is
  // dropped (after ESC it would give the page the keyboard back).
  const paced = () => {
    let last = -1e9;
    let timer = null;
    let waiting = null;
    let sentKey = null;
    let waitingKey = null;
    let forced = false;
    // `force`: sent even if it says what the last one said (what an owner's click focused).
    return (send, key, force) => {
      const now = performance.now();
      if (timer !== null) { waiting = send; waitingKey = key; forced = forced || !!force; return; }
      if (now - last >= FLUSH_MIN) { last = now; sentKey = key; send(); return; }
      waiting = send;
      waitingKey = key;
      forced = !!force;
      timer = setTimeout(() => {
        timer = null;
        last = performance.now();
        const go = waiting;
        waiting = null;
        const force = forced;
        forced = false;
        if (go && (force || waitingKey === undefined || waitingKey !== sentKey)) {
          sentKey = waitingKey;
          go();
        }
      }, FLUSH_MIN - (now - last));
    };
  };
  const metaPace = paced();
  const focusPace = paced();
  const meta = () => metaPace(metaNow);
  const metaNow = () => {
    const url = location.href;
    const title = docTitle();
    if (url !== lastUrl || title !== lastTitle) {
      lastUrl = url;
      lastTitle = title;
      post('(meta ' + quote(DOC) + ' ' + quote(url) + ' ' + quote(title.slice(0, 512)) + ')');
    }
  };

  const snapshot = () => {
    if (!document.body) return;
    const out = serialize(document.body);
    const text = '(snap ' + quote(DOC) + ' ' + (out.truncated ? 1 : 0) + render(out) + ')';
    sentSnapshot = true;
    stats.snapshots++;
    stats.items += out.nodes;
    stats.chars += text.length;
    post(text);
  };

  // The nearest element at or above `node` that the mirror has as an element.
  const mirrored = (node) => {
    let el = node.nodeType === Node.ELEMENT_NODE ? node : node.parentNode;
    while (el && el !== document) {
      if (el.nodeType === Node.DOCUMENT_FRAGMENT_NODE) { el = el.host; continue; }
      if (el === overlay.root) return null;
      if (emitted.has(el)) return el;
      el = el.parentNode;
    }
    return undefined;
  };

  // A mistake in here must not go unseen: the editor is told.
  const guarded = (what) => () => {
    try {
      what();
    } catch (error) {
      post('(error ' + quote(DOC) + ' ' + quote(String(error && error.stack || error).slice(0, 2000)) + ')');
    }
  };

  const flush = guarded(() => {
    timer = null;
    const started = performance.now();
    lastFlush = started;
    meta();
    if (!document.body) return;

    // Elements whose class or style changed are only out of date if that showed or hid
    // them. Looking can force a style pass, so only so many are looked at.
    let looked = 0;
    for (const el of maybeShown) {
      if (++looked > VISIBILITY_CHECKS) { everything = true; break; }
      if (!el.isConnected) continue;
      const before = shown.get(el);
      if (before === undefined) continue;
      if (visible(el) !== before) {
        const up = el.parentNode && mirrored(el.parentNode);
        if (up) dirty.add(up); else if (up === undefined) everything = true;
      }
    }
    maybeShown = new Set();

    if (!sentSnapshot || everything || dirty.has(document.body)) {
      everything = false;
      dirty = new Set();
      snapshot();
    } else if (dirty.size > 0) {
      // Only the outermost of the changed elements are sent.
      const roots = [];
      for (const el of dirty) {
        if (!el.isConnected) continue;
        let inside = false;
        for (let up = el.parentNode; up && !inside; up = up.parentNode || up.host) {
          inside = dirty.has(up);
        }
        if (!inside) roots.push(el);
      }
      dirty = new Set();
      let parts = '';
      let nodes = 0;
      let whole = false;
      for (const el of roots) {
        const out = serialize(el);
        nodes += out.nodes;
        // An element that is no longer shown has no subtree to send; its parent has.
        const own = '(o ' + ids.get(el) + ' ';
        if (out.items.length === 0 || typeof out.items[0] !== 'string' ||
            !out.items[0].startsWith(own) || out.truncated || nodes > PATCH_NODES) {
          whole = true;
          break;
        }
        parts += ' (' + ids.get(el) + render(out) + ')';
      }
      if (whole) {
        snapshot();
      } else if (parts !== '') {
        const text = '(patch ' + quote(DOC) + parts + ')';
        stats.patches++;
        stats.items += nodes;
        stats.chars += text.length;
        post(text);
      }
    }
    const took = performance.now() - started;
    stats.ms += took;
    stats.maxMs = Math.max(stats.maxMs, took);
  });

  const schedule = () => {
    if (timer !== null) return;
    // A page that changes again right after a flush, several times running, is a page
    // that keeps changing: from then on wait longer each time, up to FLUSH_MAX. A page
    // that was quiet goes back to FLUSH_MIN. A few changes in a row (a click, and what
    // the page does about it) are answered at FLUSH_MIN.
    const quiet = performance.now() - lastFlush;
    if (quiet >= interval * 2) {
      busy = 0;
      interval = FLUSH_MIN;
    } else if (++busy > BUSY_FLUSHES) {
      interval = Math.min(interval * 2, FLUSH_MAX);
    }
    timer = setTimeout(flush, interval);
  };

  const observer = new MutationObserver((records) => {
    for (const record of records) {
      const target = record.target;
      // The title and the rest of the head are not part of the mirror.
      if (!document.body || !document.body.contains(target)) {
        // A new body is a new page; the hint labels coming and going are nothing.
        if (target === docRoot() && record.type === 'childList') {
          for (const node of record.addedNodes) {
            if (node.localName === 'body' || node.localName === 'frameset') everything = true;
          }
        }
        continue;
      }
      if (record.type === 'attributes') {
        const name = record.attributeName;
        if (name === 'class' || name === 'style' || name === 'hidden' || name === 'aria-hidden') {
          if (overlay.root && overlay.root.contains(target)) continue;
          maybeShown.add(target);
          continue;
        }
      }
      const el = mirrored(target);
      if (el === null) continue;
      if (el === undefined) everything = true; else dirty.add(el);
    }
    if (everything || dirty.size > 0 || maybeShown.size > 0) schedule();
  });

  const start = () => {
    observer.observe(document, {
      subtree: true, childList: true, characterData: true, attributes: true,
      attributeFilter: WATCHED,
    });
    flush();
  };

  // Form fields change without the DOM changing.
  document.addEventListener('change', (event) => {
    const el = mirrored(event.target);
    if (el) { dirty.add(el); schedule(); }
  }, true);

  // ----- focus -------------------------------------------------------------------------

  // Long ago: the clock starts at zero with the document, and a field the page focuses
  // while it loads must not look like one the user just clicked.
  let lastGesture = -1e9;
  let gestureTarget = null;
  let asked = -1e9;
  let askedEl = null;
  // Only the owner's own clicks count: a page can dispatch a `mousedown` of its own, which
  // is not trusted (A-10).
  const gesture = (event) => {
    if (!event.isTrusted) return;
    lastGesture = performance.now();
    // What a click focuses is said even if it says what was last said (R78's pacing).
    focusPosted = null;
    const path = event.composedPath ? event.composedPath() : [];
    gestureTarget = path[0] instanceof Element ? path[0] : event.target;
  };
  document.addEventListener('mousedown', gesture, true);
  document.addEventListener('touchstart', gesture, true);
  // Whether the owner chose `el`: it is what the click of the last second landed on, holds
  // it, or is the control of a label that holds it, or it is what the editor asked to
  // focus; and it can be seen, at least 2 by 2 CSS px. A field the page moves the focus to
  // just after a click elsewhere (a hidden one, to take the keyboard) is not
  // (spec/web/browser.md#R175).
  // Whether `el` is drawn so that the owner sees where his click went: its opacity, times
  // its ancestors', at least 0.1; not clipped or filtered to nothing; and not with its
  // text, background, border and caret all transparent (spec/web/browser-security.md
  // #R77). No CSS test is complete: the core says when a click gives a field the keys.
  const clear = (color) => {
    if (!color || color === 'transparent') return true;
    const m = /rgba?\(([^)]*)\)/.exec(color);
    if (!m) return false;
    const parts = m[1].split(/[\s,\/]+/).filter((p) => p !== '');
    if (parts.length < 4) return false;
    const a = parts[3].endsWith('%') ? parseFloat(parts[3]) / 100 : parseFloat(parts[3]);
    return a < 0.1;
  };
  const drawn = (el) => {
    let opacity = 1;
    for (let at = el; at && at.nodeType === 1; at = at.parentElement || (at.getRootNode && at.getRootNode().host)) {
      const style = getComputedStyle(at);
      opacity *= parseFloat(style.opacity);
      if (!(opacity >= 0.1)) return false;
      const filter = style.filter || '';
      const fm = /opacity\(\s*([\d.]+)(%?)\s*\)/.exec(filter);
      if (fm) {
        opacity *= fm[2] ? parseFloat(fm[1]) / 100 : parseFloat(fm[1]);
        if (!(opacity >= 0.1)) return false;
      }
      const clip = style.clipPath || '';
      if (/inset\(\s*50%|circle\(\s*0|polygon\(\s*0px\s+0px\s*\)|^inset\(\s*100%/.test(clip)) return false;
      if (style.clip && /rect\(\s*0(px)?[\s,]+0(px)?[\s,]+0(px)?[\s,]+0(px)?\s*\)/.test(style.clip)) return false;
    }
    const own = getComputedStyle(el);
    const caret = own.caretColor === 'auto' ? own.color : own.caretColor;
    const borderless = !(parseFloat(own.borderTopWidth) > 0 || parseFloat(own.borderBottomWidth) > 0) ||
      clear(own.borderTopColor);
    if (clear(own.color) && clear(caret) && clear(own.backgroundColor) && borderless &&
      own.backgroundImage === 'none') return false;
    return true;
  };
  const userChose = (el, now) => {
    if (!el || el === document.body) return false;
    const clicked = gestureTarget && now - lastGesture < 1000 && (el === gestureTarget ||
      el.contains(gestureTarget) || (gestureTarget.closest &&
        (() => { const label = gestureTarget.closest('label'); return !!label && label.control === el; })()));
    const requested = now - asked < 1000 && el === askedEl;
    if (!clicked && !requested) return false;
    // Seen: not transparent or hidden, and in view, so that a field the page lays over
    // everything at opacity 0, or keeps off-screen as a label's control, does not take
    // every click for itself (spec/web/browser-security.md#R69).
    if (el.checkVisibility &&
      !el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return false;
    if (!drawn(el)) return false;
    const rect = el.getBoundingClientRect();
    return rect.width >= 2 && rect.height >= 2 && rect.right > 0 && rect.bottom > 0 &&
      rect.left < window.innerWidth && rect.top < window.innerHeight;
  };
  let focusSent = null;
  let focusPosted = null;
  // `left`: no field has the focus now because the owner took it away (R76).
  const reportFocus = (left) => {
    const el = activeElement();
    const editable = isEditable(el) ? 1 : 0;
    // A field the user clicked or the editor focused, not one the page focused itself;
    // and no field because the owner left it, not because the page blurred it.
    const now = performance.now();
    const user = (editable ? userChose(el, now) : !!left) ? 1 : 0;
    if (editable && user) lastEditable = el;
    // A secret's field gets secure event input while it has the keyboard
    // (spec/web/browser-security.md#R46); its value is not sent, only that it is one.
    // Any editable element: a `contenteditable` the page draws masked is a secret's field
    // too (R6, R74).
    const secret = editable && el.getAttribute && secretField(el) ? 1 : 0;
    const key = editable + ':' + user + ':' + secret;
    if (key === focusSent && !editable) return;
    focusSent = key;
    const text = '(focus ' + quote(DOC) + ' ' + editable + ' ' + user + ' ' + secret + ')';
    focusPace(() => post(text), text, focusPosted === null);
    focusPosted = text;
  };
  // WebKit's focus events only: one the page dispatches says nothing new (R69).
  document.addEventListener('focusin', (event) => { if (event.isTrusted) reportFocus(false); }, true);
  // A page's own `field.blur()` makes a trusted `focusout`, as its `focus()` makes a trusted
  // `focusin`: the owner left the field only by a click outside it, by edom's own `blur`
  // (ESC, a command), or by the page's view losing the window's focus (another buffer,
  // another window). A field the page blurred is forgotten: `p` never pastes into it
  // (spec/web/browser-security.md#R76).
  // When the page's view last lost the window's focus (WebKit's own `blur` of the window,
  // which a page cannot make: `window.blur()` does nothing).
  let viewLeft = -1e9;
  window.addEventListener('blur', (event) => {
    if (event.isTrusted && event.target === window) viewLeft = performance.now();
  });
  document.addEventListener('focusout', (event) => {
    if (!event.isTrusted) return;
    const target = event.target;
    setTimeout(() => {
      const now = performance.now();
      const clickedElsewhere = gestureTarget && now - lastGesture < 1000 &&
        !(target && target.contains && target.contains(gestureTarget));
      const left = clickedElsewhere || now - blurAsked < 1000 || now - viewLeft < 1000;
      if (!left && target === lastEditable) lastEditable = null;
      reportFocus(left);
    }, 0);
  }, true);

  // ----- hints -------------------------------------------------------------------------

  const HINT_KEYS = 'asdfghjkl';
  const CLICKABLE = 'a[href], button, input:not([type=hidden]), select, textarea, summary, ' +
    '[role=button], [role=link], [role=tab], [role=menuitem], [role=checkbox], ' +
    '[role=option], [role=radio], [role=switch], [onclick], [contenteditable=""], ' +
    '[contenteditable=true], [tabindex]:not([tabindex="-1"])';
  let hintMarks = [];
  // Where each labelled element was when it was labelled (CSS px of the viewport), by id:
  // a chosen label activates its element only if it is still there (R8).
  let hintBoxes = new Map();
  // Watches the labels' host for the page moving, hiding or removing it.
  let hintWatch = null;

  const clearHints = () => {
    if (hintWatch) { hintWatch.disconnect(); hintWatch = null; }
    if (overlay.root) overlay.root.remove();
    overlay.root = null;
    hintMarks = [];
  };

  // Set every declaration of `css` on `el` as important: an inline important declaration
  // is above every rule of the page's style sheets, important ones included.
  const important = (el, css) => {
    for (const part of css.split(';')) {
      const at = part.indexOf(':');
      if (at < 0) continue;
      el.style.setProperty(part.slice(0, at).trim(), part.slice(at + 1).trim(), 'important');
    }
  };
  const HOST_CSS = 'all: initial; display: block; position: fixed; left: 0; top: 0; ' +
    'width: 0; height: 0; margin: 0; padding: 0; border: 0; overflow: visible; ' +
    'z-index: 2147483647; pointer-events: none; opacity: 1; visibility: visible; ' +
    'transform: none; filter: none; clip-path: none; contain: none; right: auto; bottom: auto';
  const MARK_CSS = 'all: initial !important; position: fixed !important; ' +
    'font: bold 11px/1.2 Menlo, monospace !important; color: #201a00 !important; ' +
    'background: #ffd75e !important; border: 1px solid #a67c00 !important; ' +
    'border-radius: 3px !important; padding: 0 3px !important; ' +
    'text-transform: uppercase !important; box-shadow: 0 1px 2px rgba(0,0,0,.4) !important; ' +
    'pointer-events: none !important; visibility: visible !important; opacity: 1 !important;';
  // A layer for labels: a host whose inline styles are all important, holding a closed
  // shadow root that the page's scripts cannot reach and its style sheets cannot select
  // into (R8). Returns the host and the root to put the labels in.
  const labelLayer = () => {
    const host = document.createElement('div');
    host.setAttribute('aria-hidden', 'true');
    important(host, HOST_CSS);
    return [host, host.attachShadow({ mode: 'closed' })];
  };
  // Show the label layer `host` over the page, in the top layer where the browser has
  // one, and put it back as it was if the page restyles or removes it.
  const showLayer = (host) => {
    overlay.root = host;
    docRoot().appendChild(host);
    if (host.showPopover) {
      try { host.popover = 'manual'; host.showPopover(); } catch (e) { /* stays fixed */ }
    }
    const style = host.getAttribute('style');
    if (hintWatch) hintWatch.disconnect();
    hintWatch = new MutationObserver(() => {
      if (overlay.root !== host) return;
      if (host.getAttribute('style') !== style) host.setAttribute('style', style);
      if (!host.isConnected) {
        docRoot().appendChild(host);
        if (host.showPopover) { try { host.showPopover(); } catch (e) { /* as it is */ } }
      }
    });
    hintWatch.observe(host, { attributes: true, attributeFilter: ['style', 'hidden', 'popover', 'class'] });
    hintWatch.observe(docRoot(), { childList: true });
  };

  // Whether `el` is still where it was labelled: its box within 2 CSS px, and the element
  // at its centre is it or inside it (R8).
  const stillThere = (el, was) => {
    if (!el.isConnected) return false;
    const now = el.getBoundingClientRect();
    const near = (a, b) => Math.abs(a - b) <= 2;
    if (!near(now.left, was.left) || !near(now.top, was.top) ||
      !near(now.width, was.width) || !near(now.height, was.height)) return false;
    const x = Math.min(Math.max(now.left + now.width / 2, 0), window.innerWidth - 1);
    const y = Math.min(Math.max(now.top + now.height / 2, 0), window.innerHeight - 1);
    const hit = document.elementFromPoint(x, y);
    return !!hit && (hit === el || el.contains(hit));
  };

  const labels = (count) => {
    // All of one length, so that no label starts another.
    let length = 1;
    while (Math.pow(HINT_KEYS.length, length) < count) length++;
    const out = [];
    for (let i = 0; i < count; i++) {
      let label = '';
      let n = i;
      for (let k = 0; k < length; k++) {
        label = HINT_KEYS[n % HINT_KEYS.length] + label;
        n = Math.floor(n / HINT_KEYS.length);
      }
      out.push(label);
    }
    return out;
  };

  // `linksOnly`: only links with an address, to open in a buffer of their own (`F`).
  const hints = (linksOnly) => {
    clearHints();
    const width = window.innerWidth;
    const height = window.innerHeight;
    const found = [];
    for (const el of document.querySelectorAll(linksOnly ? 'a[href]' : CLICKABLE)) {
      if (found.length >= MAX_HINTS) break;
      const rect = el.getBoundingClientRect();
      if (rect.width < 2 || rect.height < 2) continue;
      if (rect.bottom <= 0 || rect.right <= 0 || rect.top >= height || rect.left >= width) continue;
      if (el.checkVisibility && !el.checkVisibility({ visibilityProperty: true, opacityProperty: true })) continue;
      if (el.disabled) continue;
      found.push([el, rect]);
    }
    const names = labels(found.length);
    // The labels are drawn in a closed shadow root, which the page's scripts cannot reach
    // and its style sheets cannot select into, on a host whose inline styles are all
    // important; in the top layer where the browser has one (R8).
    const [root, shadow] = labelLayer();
    hintBoxes = new Map();
    let message = '(hints ' + quote(DOC);
    found.forEach(([el, rect], i) => {
      const mark = document.createElement('span');
      mark.textContent = names[i];
      mark.style.cssText = MARK_CSS + ' left: ' +
        Math.max(0, Math.min(rect.left, width - 24)) + 'px !important; top: ' +
        Math.max(0, Math.min(rect.top, height - 14)) + 'px !important;';
      shadow.appendChild(mark);
      hintMarks.push([names[i], mark]);
      hintBoxes.set(idOf(el), { left: rect.left, top: rect.top, width: rect.width, height: rect.height });
      const name = el.localName;
      const kind = name === 'a' ? 'link' : isEditable(el) ? 'field' : 'button';
      // What a field holds is never a label: a hint says what the field is (A-09).
      const field = name === 'input' || name === 'textarea' || name === 'select';
      const text = (name === 'a' ? el.href : (el.getAttribute('aria-label') ||
        (field ? '' : el.innerText) || el.getAttribute('placeholder') ||
        el.getAttribute('name') || el.getAttribute('title') || name)) || '';
      message += ' (' + quote(names[i]) + ' ' + idOf(el) + ' ' + quote(kind) + ' ' +
        quote(String(text).replace(/\s+/g, ' ').trim().slice(0, kind === 'link' ? 4096 : 200)) + ')';
    });
    showLayer(root);
    post(message + ')');
  };

  // Show which labels are still possible after `typed`.
  const hintTyped = (typed) => {
    for (const [label, mark] of hintMarks) {
      mark.style.display = label.startsWith(typed) ? '' : 'none';
      mark.style.opacity = '1';
    }
  };

  // ----- acting on the page ------------------------------------------------------------

  const scroller = (dy) => {
    const main = document.scrollingElement || docRoot();
    const room = main.scrollHeight - main.clientHeight;
    if (room > 1 || dy === 0) return main;
    // The document does not scroll: the largest scrolling box does.
    let best = null;
    let area = 0;
    let looked = 0;
    for (const el of document.querySelectorAll('main, [role=main], div, section, article, ul')) {
      if (++looked > 3000) break;
      if (el.scrollHeight <= el.clientHeight + 1 || el.clientHeight < 50) continue;
      const overflow = getComputedStyle(el).overflowY;
      if (overflow !== 'auto' && overflow !== 'scroll') continue;
      const size = el.clientWidth * el.clientHeight;
      if (size > area) { area = size; best = el; }
    }
    return best || main;
  };

  // ----- gliding ---------------------------------------------------------------------------
  //
  // A scroll asked for by a key is added to what is still owed and paid out over the
  // frames that follow. Each frame pays a fixed share of the remainder, so one key press
  // eases out and a held key settles into a steady speed.

  const GLIDE_MS = 70;
  const glide = { el: null, owed: 0, carry: 0, last: 0, frame: 0, guard: 0 };

  const glideEnd = () => {
    if (glide.frame) cancelAnimationFrame(glide.frame);
    if (glide.guard) clearTimeout(glide.guard);
    glide.el = null;
    glide.owed = 0;
    glide.carry = 0;
    glide.frame = 0;
    glide.guard = 0;
  };

  // No frame came (the view is not being drawn): pay everything at once.
  const glideFlush = () => {
    const el = glide.el;
    const rest = glide.owed + glide.carry;
    glideEnd();
    if (el && el.isConnected && rest) el.scrollBy({ top: rest, behavior: 'instant' });
  };

  const glideStep = (now) => {
    glide.frame = 0;
    const el = glide.el;
    if (!el || !el.isConnected) { glideEnd(); return; }
    const dt = Math.max(1, Math.min(64, now - glide.last));
    glide.last = now;
    let move = glide.owed * (1 - Math.exp(-dt / GLIDE_MS));
    // The tail does not crawl: at least 90 pixels a second.
    const least = Math.min(Math.abs(glide.owed), dt * 0.09);
    if (Math.abs(move) < least) move = Math.sign(glide.owed) * least;
    glide.owed -= move;
    glide.carry += move;
    const whole = Math.trunc(glide.carry);
    if (whole !== 0) {
      const before = el.scrollTop;
      el.scrollBy({ top: whole, behavior: 'instant' });
      glide.carry -= whole;
      // The end of the page.
      if (el.scrollTop === before) { glideEnd(); return; }
    }
    if (Math.abs(glide.owed) < 0.5) { glideEnd(); return; }
    glide.frame = requestAnimationFrame(glideStep);
    clearTimeout(glide.guard);
    glide.guard = setTimeout(glideFlush, 250);
  };

  const still = window.matchMedia ? window.matchMedia('(prefers-reduced-motion: reduce)') : null;

  // Scroll by `dy` pixels, gliding unless the view is hidden or the system asks for less
  // motion.
  const scrollGlide = (dy) => {
    if (!dy) return;
    const el = scroller(dy);
    if (!glideOn || document.hidden || (still && still.matches)) {
      glideEnd();
      el.scrollBy({ top: dy, behavior: 'instant' });
      return;
    }
    // Another box, or the other direction: what was owed is dropped, so that a turn is
    // felt at once.
    if (glide.el !== el || (glide.owed !== 0 && Math.sign(glide.owed) !== Math.sign(dy))) {
      glide.owed = 0;
      glide.carry = 0;
    }
    glide.el = el;
    glide.owed += dy;
    if (!glide.frame) {
      glide.last = performance.now() - 16;
      glide.frame = requestAnimationFrame(glideStep);
      clearTimeout(glide.guard);
      glide.guard = setTimeout(glideFlush, 250);
    }
  };
  let glideOn = true;

  // ----- selecting text with the keyboard --------------------------------------------------
  //
  // Visual state on a page is the page's own selection, moved with `Selection.modify`. It
  // starts from the selection there is (a match of find, a place that was clicked) when
  // that is in view, and else from the first text in view.

  let lineAnchor = null;

  const rectOfFocus = (selection) => {
    if (!selection.focusNode) return null;
    const range = document.createRange();
    try {
      range.setStart(selection.focusNode, selection.focusOffset);
    } catch (e) {
      return null;
    }
    range.collapse(true);
    const rects = range.getClientRects();
    if (rects.length) return rects[0];
    const el = selection.focusNode.nodeType === 1 ? selection.focusNode :
      selection.focusNode.parentElement;
    if (!el) return null;
    // An element with no text at the selection: its box, unless that is more than a line
    // or two (a plugin, an image, a whole body), which would be drawn as a great block.
    const box = el.getBoundingClientRect();
    return box.height <= MAX_CARET_BOX ? box : null;
  };

  const inView = (rect) => !!rect && rect.bottom > 0 && rect.top < window.innerHeight;

  const reveal = () => {
    const rect = rectOfFocus(window.getSelection());
    if (!rect) return;
    const margin = Math.min(60, window.innerHeight / 4);
    if (rect.top < margin) scrollGlide(rect.top - margin);
    else if (rect.bottom > window.innerHeight - margin) {
      scrollGlide(rect.bottom - window.innerHeight + margin);
    }
  };

  // ----- the cursor -----------------------------------------------------------------------
  //
  // A page shows no caret outside its text fields. The cursor is an element of ours, drawn
  // where the selection's moving end is: a block when nothing is selected, a bar at the
  // moving end while text is. It is outside the body, so the mirror does not see it.

  const hideCaret = () => {
    if (overlay.caret) overlay.caret.remove();
    overlay.caret = null;
  };

  const showCaret = () => {
    // WebKit's PDF viewer draws the document in a plugin: there is no text of the page
    // to put a cursor on (WV-0044).
    if (isPdf()) { hideCaret(); return; }
    const selection = window.getSelection();
    const rect = selection && selection.rangeCount && !isEditable(activeElement()) ?
      rectOfFocus(selection) : null;
    if (!rect || (!rect.height && !rect.width)) { hideCaret(); return; }
    if (!overlay.caret) {
      const caret = document.createElement('div');
      caret.setAttribute('aria-hidden', 'true');
      docRoot().appendChild(caret);
      overlay.caret = caret;
    }
    const height = rect.height || 16;
    const width = selection.isCollapsed ? Math.max(6, Math.round(height * 0.5)) : 2;
    // Orange, see-through as a block so that the character under it can be read, with a
    // dark edge so that it shows on light pages and on dark ones.
    overlay.caret.style.cssText = 'all: initial; position: absolute; left: ' +
      (rect.left + window.scrollX) + 'px; top: ' + (rect.top + window.scrollY) + 'px; width: ' +
      width + 'px; height: ' + height + 'px; box-sizing: border-box; background: ' +
      (selection.isCollapsed ? 'rgba(255, 149, 0, 0.45); border: 1px solid rgba(120, 60, 0, 0.9);' :
        'rgb(255, 149, 0);') +
      ' z-index: 2147483646; pointer-events: none;';
  };

  document.addEventListener('selectionchange', () => {
    // The cursor follows the selection once there is one, and a click on text makes one.
    if (overlay.caret || performance.now() - lastGesture < 1000) showCaret();
  });
  window.addEventListener('resize', () => { if (overlay.caret) showCaret(); });

  // ----- marks ----------------------------------------------------------------------------
  //
  // Labels at the start of every line of text in view. Typing a label puts the cursor
  // there: a way to say where on the page, without the pointer.

  let markRanges = [];

  const blockOf = (node) => {
    let el = node.parentElement;
    while (el && el !== document.body) {
      const display = getComputedStyle(el).display;
      if (display && !display.startsWith('inline') && display !== 'contents') return el;
      el = el.parentElement;
    }
    return document.body;
  };

  const marks = () => {
    clearHints();
    markRanges = [];
    if (!document.caretRangeFromPoint) { post('(hints ' + quote(DOC) + ')'); return; }
    const width = window.innerWidth;
    const height = window.innerHeight;
    const lines = new Map();   // block and line -> the leftmost piece of text on it
    const blockIds = new Map();
    const stepX = Math.max(16, width / 48);
    for (let y = 4; y < height; y += 6) {
      for (let x = 4; x < width; x += stepX) {
        const probe = document.caretRangeFromPoint(x, y);
        if (!probe) continue;
        const node = probe.startContainer;
        if (node.nodeType !== 3 || !/\S/.test(node.data)) continue;
        const parent = node.parentElement;
        if (!parent || (overlay.root && overlay.root.contains(parent))) continue;
        if (isEditable(parent) || parent.closest('input, textarea, select')) continue;
        // The pieces of this text node, one a line: the one the probe is on.
        const whole = document.createRange();
        whole.selectNodeContents(node);
        let piece = null;
        for (const rect of whole.getClientRects()) {
          if (y >= rect.top && y <= rect.bottom && x >= rect.left - 1 && x <= rect.right + 1) {
            piece = rect;
            break;
          }
        }
        if (!piece || piece.width < 2 || piece.height < 4) continue;
        const block = blockOf(node);
        if (!blockIds.has(block)) blockIds.set(block, blockIds.size);
        const key = blockIds.get(block) + ':' + Math.round((piece.top + piece.bottom) / 12);
        const before = lines.get(key);
        if (!before || piece.left < before.left) {
          lines.set(key, { left: piece.left, top: piece.top, height: piece.height, node });
        }
      }
    }
    const found = [];
    for (const line of lines.values()) {
      if (line.top < 0 || line.top + line.height > height) continue;
      const start = document.caretRangeFromPoint(line.left + 1, line.top + line.height / 2);
      if (!start || start.startContainer.nodeType !== 3) continue;
      start.collapse(true);
      found.push([line, start]);
    }
    found.sort((a, b) => a[0].top - b[0].top || a[0].left - b[0].left);
    found.length = Math.min(found.length, MAX_HINTS);
    const names = labels(found.length);
    const [root, shadow] = labelLayer();
    let message = '(hints ' + quote(DOC);
    found.forEach(([line, start], i) => {
      const mark = document.createElement('span');
      mark.textContent = names[i];
      // To the left of the line when there is room, so that its first word can be read.
      const labelWidth = 8 * names[i].length + 8;
      const left = line.left >= labelWidth + 2 ? line.left - labelWidth - 2 : line.left;
      mark.style.cssText = MARK_CSS + ' left: ' + Math.max(0, left) +
        'px !important; top: ' + Math.max(0, line.top + (line.height - 14) / 2) +
        'px !important; color: #00213a !important; background: #9fd8ff !important;' +
        ' border: 1px solid #2f7fb5 !important;';
      shadow.appendChild(mark);
      hintMarks.push([names[i], mark]);
      markRanges.push(start);
      const text = start.startContainer.data.slice(start.startOffset, start.startOffset + 60);
      message += ' (' + quote(names[i]) + ' ' + i + ' "mark" ' +
        quote(text.replace(/\s+/g, ' ').trim()) + ')';
    });
    showLayer(root);
    post(message + ')');
  };

  // In linewise selection the fixed end is a whole line: the selection runs from one end
  // of it to the far end of the line the moving end is in.
  const wholeLines = (selection) => {
    if (!lineAnchor || !selection.focusNode) return;
    const focus = document.createRange();
    focus.setStart(selection.focusNode, selection.focusOffset);
    focus.collapse(true);
    const before = focus.compareBoundaryPoints(Range.START_TO_START, lineAnchor) < 0;
    if (before) {
      selection.setBaseAndExtent(lineAnchor.endContainer, lineAnchor.endOffset,
        selection.focusNode, selection.focusOffset);
      selection.modify('extend', 'backward', 'lineboundary');
    } else {
      selection.setBaseAndExtent(lineAnchor.startContainer, lineAnchor.startOffset,
        selection.focusNode, selection.focusOffset);
      selection.modify('extend', 'forward', 'lineboundary');
    }
  };

  const selectLine = (selection) => {
    selection.collapse(selection.focusNode, selection.focusOffset);
    selection.modify('move', 'backward', 'lineboundary');
    selection.modify('extend', 'forward', 'lineboundary');
    lineAnchor = selection.rangeCount ? selection.getRangeAt(0).cloneRange() : null;
  };

  // Start selecting where the cursor is. Without a cursor in view the editor is told
  // (`sel` with 0), and asks for marks to put one somewhere.
  const visual = (linewise) => {
    const selection = window.getSelection();
    const has = selection && selection.rangeCount > 0 && inView(rectOfFocus(selection)) &&
      !isEditable(activeElement());
    if (!has) {
      post('(sel ' + quote(DOC) + ' 0 ' + quote(linewise ? 'line' : '') + ')');
      return;
    }
    if (linewise) {
      selectLine(selection);
    } else {
      lineAnchor = null;
      if (selection.isCollapsed) selection.modify('extend', 'forward', 'character');
    }
    showCaret();
  };

  // Put the cursor at mark `index`; `mode` 1 goes on to select from there, 2 by lines.
  const markChosen = (doc, index, mode) => {
    if (doc !== DOC) return;
    const range = markRanges[index];
    clearHints();
    markRanges = [];
    const selection = window.getSelection();
    if (!range || !selection || !range.startContainer.isConnected) return;
    selection.removeAllRanges();
    selection.addRange(range);
    lineAnchor = null;
    if (mode) visual(mode === 2); else showCaret();
  };

  // ----- paragraphs -----------------------------------------------------------------------
  //
  // `{` and `}` go by the page's block-level text elements in document order; one inside
  // another with the same first text (a `p` in an `li`) stands for both. Hidden and empty
  // ones are passed over. A place is a text node and an offset.

  const PARAGRAPHS = 'p, li, h1, h2, h3, h4, h5, h6, pre, blockquote, td, th, dd, dt, ' +
    'figcaption, caption, summary, address';

  // The first and the last non-blank character of `el`'s visible text.
  const textEnds = (el) => {
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    let first = null;
    let last = null;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const text = node.data;
      if (!/\S/.test(text)) continue;
      const parent = node.parentElement;
      if (!parent || !parent.getClientRects().length) continue;
      if (!first) first = [node, text.search(/\S/)];
      const end = text.search(/\s*$/);
      last = [node, end > 0 ? end : text.length];
    }
    return first && { first, last };
  };

  const paragraphs = () => {
    const list = [];
    for (const el of document.querySelectorAll(PARAGRAPHS)) {
      if (!el.getClientRects().length) continue;
      if (getComputedStyle(el).visibility === 'hidden') continue;
      const ends = textEnds(el);
      if (!ends) continue;
      // The inner of two with the same first text: the outer came first.
      const previous = list[list.length - 1];
      if (previous && previous.first[0] === ends.first[0] &&
          previous.first[1] === ends.first[1]) {
        list[list.length - 1] = ends;
      } else {
        list.push(ends);
      }
    }
    return list;
  };

  // Whether place `a` is before place `b`.
  const placeBefore = (a, b) => {
    const range = document.createRange();
    try {
      range.setStart(b[0], b[1]);
      return range.comparePoint(a[0], a[1]) < 0;
    } catch (e) {
      return false;
    }
  };

  const placeRect = (place) => {
    const range = document.createRange();
    try {
      range.setStart(place[0], place[1]);
      range.setEnd(place[0], Math.min(place[1] + 1, place[0].length));
    } catch (e) {
      return null;
    }
    return range.getBoundingClientRect();
  };

  // Move the cursor to the start of the next paragraph (`forward`) or of this one or the
  // one before, `count` times; with `extend`, move the selection's moving end, forward to
  // the end of the paragraph. Without a cursor in view, from the top of the view.
  const paragraph = (forward, count, extend) => {
    const selection = window.getSelection();
    if (!selection) return;
    const list = paragraphs();
    if (!list.length) return;
    let at = null;
    if (selection.rangeCount && selection.focusNode && !isEditable(activeElement()) &&
        (extend || inView(rectOfFocus(selection)))) {
      at = [selection.focusNode, selection.focusOffset];
    }
    let target = null;
    let steps = Math.max(1, Math.min(count, 10000));
    if (!at) {
      const top = list.findIndex((p) => {
        const rect = placeRect(p.first);
        return rect && rect.top >= 0;
      });
      const index = forward ? (top < 0 ? list.length - 1 : top) :
        (top < 0 ? list.length - 1 : top - 1);
      if (index < 0) return;
      target = list[index].first;
      at = target;
      steps -= 1;
    }
    for (let i = 0; i < steps; i++) {
      let next = null;
      if (forward && extend) {
        const p = list.find((q) => placeBefore(at, q.last));
        next = p && p.last;
      } else if (forward) {
        const p = list.find((q) => placeBefore(at, q.first));
        next = p && p.first;
      } else {
        let p = null;
        for (const q of list) {
          if (placeBefore(q.first, at)) p = q; else break;
        }
        next = p && p.first;
      }
      if (!next) break;
      target = next;
      at = next;
    }
    if (!target) return;
    if (extend && selection.rangeCount) {
      selection.extend(target[0], target[1]);
      if (lineAnchor) wholeLines(selection);
    } else {
      selection.collapse(target[0], target[1]);
    }
    showCaret();
    reveal();
  };

  const select = (direction, unit, count) => {
    const selection = window.getSelection();
    if (!selection || !selection.rangeCount) return;
    for (let i = 0; i < Math.max(1, Math.min(count, 10000)); i++) {
      selection.modify('extend', direction, unit);
    }
    if (lineAnchor) wholeLines(selection);
    showCaret();
    reveal();
  };

  window.__edom = {
    stats,
    resync() { everything = true; flush(); },
    report() {
      post('(stats ' + quote(DOC) + ' ' + stats.snapshots + ' ' + stats.patches + ' ' +
        stats.items + ' ' + stats.chars + ' ' + Math.round(stats.ms * 1000) + ' ' +
        Math.round(stats.maxMs * 1000) + ')');
    },
    hints,
    hintTyped,
    clearHints,
    // A link the owner opens in a buffer of its own (Command-click, `F`): this document
    // opens it as a window, as Safari opens a Command-click's tab, so WebKit sends it as
    // this page's navigation, not as a load of edom's that is no site's (R100). Run by
    // the owner's act only (R7); this world's `window.open` is not the page's.
    openLink(doc, url) {
      if (doc !== DOC || !/^https?:\/\//.test(String(url))) return;
      window.open(String(url), '_blank', 'noopener');
    },
    // A label was chosen: activate its element if it is still where it was labelled;
    // otherwise tell the editor, which draws the labels again (R8).
    activateHint(doc, id) {
      if (doc !== DOC) return;
      const el = elementOf(id);
      const was = hintBoxes.get(id);
      if (!el || !was || !stillThere(el, was)) {
        clearHints();
        post('(moved ' + quote(DOC) + ')');
        return;
      }
      window.__edom.activate(doc, id);
    },
    // `rows` screen lines make one screenful.
    scrollLines(lines, rows) {
      scrollGlide(lines / Math.max(1, rows) * window.innerHeight);
    },
    // `screens` screenfuls: 0.5 is half a page down, -1 a page up.
    scrollScreens(screens) {
      scrollGlide(screens * window.innerHeight);
    },
    scrollTo(end) {
      const el = scroller(end ? 1 : -1);
      scrollGlide(end ? el.scrollHeight - el.clientHeight - el.scrollTop : -el.scrollTop);
    },
    // Whether key scrolling glides. A test turns it off to read positions at once.
    setGlide(on) { glideOn = !!on; if (!glideOn) glideFlush(); },
    visual,
    marks,
    markChosen,
    select,
    paragraph,
    // Exchange the fixed and the moving end of the selection.
    selectSwap() {
      const selection = window.getSelection();
      if (!selection || !selection.rangeCount || lineAnchor) return;
      selection.setBaseAndExtent(selection.focusNode, selection.focusOffset,
        selection.anchorNode, selection.anchorOffset);
      showCaret();
      reveal();
    },
    // Report the selected text, and leave a caret where the selection began.
    selectYank() {
      const selection = window.getSelection();
      const text = selection ? selection.toString().slice(0, 1000000) : '';
      post('(sel ' + quote(DOC) + ' 1 ' + quote(text) + ')');
      lineAnchor = null;
        if (selection && selection.rangeCount) selection.collapseToStart();
      showCaret();
    },
    // Leave a caret where the moving end was, so that the next selection starts there.
    selectEnd() {
      const selection = window.getSelection();
      lineAnchor = null;
        if (selection && selection.focusNode) selection.collapse(selection.focusNode, selection.focusOffset);
      showCaret();
    },
    activate(doc, id) {
      if (doc !== DOC) return;
      const el = elementOf(id);
      if (!el) return;
      asked = performance.now(); askedEl = el;
      if (isEditable(el)) { el.focus(); reportFocus(); return; }
      el.focus({ preventScroll: true });
      const init = { bubbles: true, cancelable: true, view: window };
      el.dispatchEvent(new MouseEvent('mousedown', init));
      el.dispatchEvent(new MouseEvent('mouseup', init));
      // A click made by script may not open a window, and the editor would load a new
      // window's page in this view anyway: for the click, the link opens here.
      const link = el.closest ? el.closest('a[href], area[href]') : null;
      const target = link ? link.getAttribute('target') : null;
      const elsewhere = target !== null && !/^_(self|top|parent)$/i.test(target);
      if (elsewhere) link.setAttribute('target', '_self');
      try {
        el.click();
      } finally {
        if (elsewhere) link.setAttribute('target', target);
      }
    },
    focus(doc, id) {
      if (doc !== DOC) return;
      const el = elementOf(id);
      if (!el) return;
      asked = performance.now(); askedEl = el;
      if (!el.matches(CLICKABLE) && !el.hasAttribute('tabindex')) el.setAttribute('tabindex', '-1');
      el.focus();
      el.scrollIntoView({ block: 'nearest', behavior: 'instant' });
      reportFocus();
    },
    focusFirstField() {
      for (const el of document.querySelectorAll('input, textarea, [contenteditable=""], [contenteditable=true]')) {
        if (!isEditable(el) || el.disabled || el.readOnly) continue;
        const rect = el.getBoundingClientRect();
        if (rect.width < 2 || rect.height < 2) continue;
        if (el.checkVisibility && !el.checkVisibility()) continue;
        asked = performance.now(); askedEl = el;
        el.focus();
        reportFocus();
        return;
      }
      post('(focus ' + quote(DOC) + ' 0 1 0)');
    },
    remove(doc, id) {
      if (doc !== DOC) return;
      const el = elementOf(id);
      if (el && el !== document.body) el.remove();
    },
    setValue(doc, id, value) {
      if (doc !== DOC) return;
      const el = elementOf(id);
      if (!el || !('value' in el)) return;
      // Through the prototype's setter, so that frameworks that wrap `value` notice.
      const proto = el.localName === 'textarea' ? HTMLTextAreaElement.prototype :
        el.localName === 'select' ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
      const setter = Object.getOwnPropertyDescriptor(proto, 'value');
      if (setter && setter.set) setter.set.call(el, value); else el.value = value;
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));
    },
    // Say which field has the focus and what it holds, for the editor to edit in a buffer
    // of its own (WV-0042). Never a secret's value (P-11): such a field is answered
    // `secret`, without it.
    editField() {
      const el = activeElement();
      const answer = (id, kind, label, value) => post('(field ' + quote(DOC) + ' ' + id + ' ' +
        quote(kind) + ' ' + quote(label) + ' ' + quote(value) + ')');
      if (!isEditable(el) || el.localName === 'select') { answer(0, 'none', '', ''); return; }
      const id = idOf(el);
      if (secretField(el)) { answer(id, 'secret', '', ''); return; }
      if (el.disabled || el.readOnly) { answer(id, 'readonly', '', ''); return; }
      const plain = el.localName === 'input' || el.localName === 'textarea';
      const value = plain ? el.value : el.innerText;
      if (value.length > MAX_FIELD) { answer(id, 'large', '', ''); return; }
      const label = el.getAttribute('aria-label') || el.getAttribute('name') || el.id ||
        el.getAttribute('placeholder') || '';
      answer(id, plain ? el.localName : 'contenteditable', label.slice(0, 60), value);
    },
    // Put `text` into field `id`, as typing it would, and say whether it was there to put
    // it in.
    writeField(doc, id, text) {
      const el = elementOf(id);
      const done = (ok) => post('(written ' + quote(DOC) + ' ' + id + ' ' + ok + ')');
      // An id of another document names another element here (spec/web/browser.md#R174).
      if (doc !== DOC || !el || !isEditable(el) || el.localName === 'select' || secretField(el) ||
          el.disabled || el.readOnly) {
        done(0);
        return;
      }
      if (el.localName === 'input' || el.localName === 'textarea') {
        window.__edom.setValue(DOC, id, text);
      } else {
        el.innerText = text;
        el.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertReplacementText' }));
      }
      done(1);
    },
    // Paste `text` (edom's clipboard) at the caret. `typing`: the owner is typing in the
    // page (insert state), and it goes into the field that has the focus, as Command-V
    // does in Safari. Otherwise (`p` in normal state) only into the field the owner chose
    // himself and has not left, never one the page focused or blurred by itself, which
    // would hand it the clipboard, a password manager's item included (R76).
    paste(text, typing) {
      let el = activeElement();
      if (!typing || !isEditable(el)) {
        el = lastEditable;
        if (!el || !el.isConnected || !isEditable(el)) return;
        if (activeElement() !== el) el.focus();
      }
      window.__edom.type(text);
    },
    // Type `text` into the field that has the focus, as the keyboard would.
    type(text) {
      const el = activeElement();
      if (!isEditable(el)) return;
      if (!document.execCommand('insertText', false, text) && 'value' in el) {
        window.__edom.setValue(DOC, idOf(el), el.value + text);
      }
    },
    // The Return key in the field that has the focus: submit its form.
    enter() {
      const el = activeElement();
      if (!el) return;
      const init = { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true, cancelable: true };
      if (!el.dispatchEvent(new KeyboardEvent('keydown', init))) return;
      el.dispatchEvent(new KeyboardEvent('keyup', init));
      if (el.localName === 'input' && el.form) {
        if (el.form.requestSubmit) el.form.requestSubmit(); else el.form.submit();
      }
    },
    blur() {
      blurAsked = performance.now();
      const el = activeElement();
      if (el && el !== document.body) el.blur();
      const selection = window.getSelection();
      if (selection) selection.removeAllRanges();
      hideCaret();
      reportFocus(true);
    },
  };

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', start, { once: true });
  } else {
    start();
  }
  window.addEventListener('load', () => { schedule(); }, { once: true });
  // Going back or forward can bring a document back as it was left, scripts and all.
  // To the editor it is a new document.
  window.addEventListener('pageshow', (event) => {
    // WebKit's own, not one the page dispatches to make the script send snapshot after
    // snapshot (spec/web/browser-security.md#R69).
    if (!event.isTrusted || !event.persisted) return;
    DOC = name();
    lastUrl = '';
    focusSent = null;
    everything = true;
    flush();
  });
  // What the editor tells the script by itself, not for a key of the owner's, comes as
  // the answer to a wait posted to `edomWait`: a promise's value, which gives the page no
  // user activation, as a script the editor runs would (spec/web/browser-security.md#R7).
  // Each answer is a list of messages, each a name and its arguments; only these names
  // are understood.
  const waiter = window.webkit && window.webkit.messageHandlers &&
    window.webkit.messageHandlers.edomWait;
  const TOLD = {
    resync() { window.__edom.resync(); },
    clearHints() { clearHints(); },
    hints() { window.__edom.hints(); },
    // HTTPS first: this document goes to the https: (or, after it failed, the http:)
    // address of a navigation it started, as its own navigation (R19).
    replace(doc, url) {
      if (doc === DOC && /^https?:\/\//.test(String(url))) location.replace(String(url));
    },
  };
  const wait = () => {
    if (!waiter) return;
    let posted;
    try { posted = waiter.postMessage('wait'); } catch (e) { return; }
    Promise.resolve(posted).then((answer) => {
      let list = [];
      try { list = JSON.parse(String(answer)); } catch (e) { list = []; }
      if (!Array.isArray(list)) list = [];
      for (const message of list.slice(0, 64)) {
        if (!Array.isArray(message)) continue;
        const what = String(message[0]);
        if (!Object.prototype.hasOwnProperty.call(TOLD, what)) continue;
        try { TOLD[what](...message.slice(1, 4)); } catch (e) { /* the next one */ }
      }
      wait();
    }, () => { setTimeout(wait, 1000); });
  };
  wait();
  // WebKit's own, not ones the page dispatches (R78).
  window.addEventListener('hashchange', (event) => { if (event.isTrusted) meta(); });
  window.addEventListener('popstate', (event) => { if (event.isTrusted) setTimeout(meta, 0); });
  // A page that changes its URL without loading (`history.pushState`) tells nobody. Its
  // content changes with it, which is seen above; this covers the rest.
  setInterval(meta, 1000);
})();
