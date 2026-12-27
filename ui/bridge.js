/*
 * Injected into every chapter document by the Rust host.
 *
 * This is the only script that runs inside book content. It gives the reader
 * shell a narrow message bridge for find-in-chapter and for turning cross-
 * document links into parent-driven navigation. Highlights are drawn in an
 * overlay and never modify (or reflow) the book's DOM.
 */
(() => {
  'use strict';

  if (window.__newepubBridgeInstalled) return;
  window.__newepubBridgeInstalled = true;

  const CHAPTER_SOURCE = 'newepub-chapter';
  const HOST_SOURCE = 'newepub-host';
  const WHITESPACE = /[\t\n\r\f ]/;
  const WORD_CHAR = /[\p{L}\p{N}_]/u;
  const SKIP_TAGS = new Set([
    'SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'TEXTAREA', 'TITLE',
    'HEAD', 'META', 'LINK', 'BASE',
  ]);
  const LAYER_ID = '__newepub_find_layer';
  const STYLE_ID = '__newepub_find_style';

  const state = {
    query: '',
    caseSensitive: false,
    wholeWord: false,
    index: null,
    matches: [],
    active: -1,
  };

  function post(message) {
    try {
      window.parent.postMessage(Object.assign({ source: CHAPTER_SOURCE }, message), '*');
    } catch (_) {
      // The frame may be tearing down; there is nothing useful to do here.
    }
  }

  // ---------------------------------------------------------------------
  // DOM text index
  // ---------------------------------------------------------------------

  function visibleTextParent(node) {
    const parent = node.parentElement;
    if (!parent || SKIP_TAGS.has(parent.tagName)) return null;
    const style = window.getComputedStyle(parent);
    if (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse') {
      return null;
    }
    // A display:none ancestor leaves the text node's parent without boxes too.
    if (style.display !== 'contents' && parent.getClientRects().length === 0) return null;
    return parent;
  }

  function buildTextIndex() {
    const text = [];
    const nodes = [];
    const offsets = [];
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let node;

    while ((node = walker.nextNode())) {
      const value = node.nodeValue;
      if (!value || !visibleTextParent(node)) continue;

      for (let i = 0; i < value.length; i += 1) {
        const ch = value[i];
        if (WHITESPACE.test(ch)) {
          // CSS collapses runs of whitespace to one space. Record the first
          // whitespace character of the run so ranges still point at real text.
          if (text.length && text[text.length - 1] !== ' ') {
            text.push(' ');
            nodes.push(node);
            offsets.push(i);
          }
        } else {
          text.push(ch);
          nodes.push(node);
          offsets.push(i);
        }
      }
    }

    return { text: text.join(''), nodes, offsets };
  }

  function normalizeQuery(raw) {
    return String(raw == null ? '' : raw).replace(/[\t\n\r\f ]+/g, ' ').trim();
  }

  function escapeRegExp(value) {
    return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  }

  function rangeForSpan(index, start, end) {
    const first = index.nodes[start];
    const last = index.nodes[end - 1];
    if (!first || !last) return null;
    const range = document.createRange();
    try {
      range.setStart(first, index.offsets[start]);
      range.setEnd(last, index.offsets[end - 1] + 1);
    } catch (_) {
      return null;
    }
    return range;
  }

  function isWordBoundary(text, start, end) {
    if (start > 0 && WORD_CHAR.test(text[start - 1])) return false;
    if (end < text.length && WORD_CHAR.test(text[end])) return false;
    return true;
  }

  function collectMatches(index, query, caseSensitive, wholeWord) {
    if (!query) return [];
    const flags = caseSensitive ? 'gu' : 'giu';
    let pattern;
    try {
      pattern = new RegExp(escapeRegExp(query), flags);
    } catch (_) {
      pattern = new RegExp(escapeRegExp(query), caseSensitive ? 'g' : 'gi');
    }

    const matches = [];
    let match;
    while ((match = pattern.exec(index.text)) !== null) {
      if (match[0].length === 0) {
        pattern.lastIndex += 1;
        continue;
      }
      const start = match.index;
      const end = start + match[0].length;
      if (wholeWord && !isWordBoundary(index.text, start, end)) continue;
      const range = rangeForSpan(index, start, end);
      if (range) matches.push(range);
    }
    return matches;
  }

  // ---------------------------------------------------------------------
  // Overlay highlights
  // ---------------------------------------------------------------------

  function ensureHighlightStyle() {
    if (document.getElementById(STYLE_ID)) return;
    const style = document.createElement('style');
    style.id = STYLE_ID;
    style.textContent = `
      #${LAYER_ID} {
        position: absolute !important;
        left: 0 !important;
        top: 0 !important;
        width: 0 !important;
        height: 0 !important;
        margin: 0 !important;
        padding: 0 !important;
        border: 0 !important;
        overflow: visible !important;
        pointer-events: none !important;
        z-index: 2147483647 !important;
      }
      #${LAYER_ID} .__newepub_find_rect {
        position: absolute !important;
        box-sizing: border-box !important;
        margin: 0 !important;
        padding: 0 !important;
        border: 0 !important;
        border-radius: 2px !important;
        background: rgba(255, 208, 0, 0.36) !important;
        box-shadow: none !important;
        pointer-events: none !important;
        mix-blend-mode: multiply !important;
      }
      #${LAYER_ID} .__newepub_find_rect.__newepub_find_current {
        background: rgba(255, 126, 0, 0.56) !important;
        outline: 1px solid rgba(190, 82, 0, 0.55) !important;
      }
    `;
    (document.head || document.documentElement).appendChild(style);
  }

  function ensureHighlightLayer() {
    ensureHighlightStyle();
    let layer = document.getElementById(LAYER_ID);
    if (!layer) {
      layer = document.createElement('div');
      layer.id = LAYER_ID;
      layer.setAttribute('aria-hidden', 'true');
      document.documentElement.appendChild(layer);
    }
    return layer;
  }

  function drawHighlights() {
    const layer = ensureHighlightLayer();
    layer.textContent = '';
    if (!state.matches.length) return;

    const scrollX = window.scrollX || document.documentElement.scrollLeft || 0;
    const scrollY = window.scrollY || document.documentElement.scrollTop || 0;
    const fragment = document.createDocumentFragment();

    for (let i = 0; i < state.matches.length; i += 1) {
      let rects;
      try {
        rects = state.matches[i].getClientRects();
      } catch (_) {
        continue;
      }
      for (let j = 0; j < rects.length; j += 1) {
        const rect = rects[j];
        if (rect.width < 0.5 || rect.height < 0.5) continue;
        const marker = document.createElement('div');
        marker.className = '__newepub_find_rect' + (i === state.active ? ' __newepub_find_current' : '');
        marker.style.left = (rect.left + scrollX) + 'px';
        marker.style.top = (rect.top + scrollY) + 'px';
        marker.style.width = rect.width + 'px';
        marker.style.height = rect.height + 'px';
        fragment.appendChild(marker);
      }
    }
    layer.appendChild(fragment);
  }

  function scrollActiveIntoView() {
    const range = state.matches[state.active];
    if (!range) return;
    let rect;
    try {
      rect = range.getBoundingClientRect();
    } catch (_) {
      rect = null;
    }
    if (rect && (rect.width > 0 || rect.height > 0)) {
      const target = (window.scrollY || 0) + rect.top - Math.max(24, (window.innerHeight - rect.height) / 2);
      window.scrollTo(0, Math.max(0, target));
      return;
    }
    const anchor = range.startContainer.nodeType === Node.ELEMENT_NODE
      ? range.startContainer
      : range.startContainer.parentElement;
    if (anchor && anchor.scrollIntoView) anchor.scrollIntoView({ block: 'center' });
  }

  function reportResult() {
    post({
      type: 'find-result',
      count: state.matches.length,
      current: state.active >= 0 ? state.active + 1 : 0,
    });
  }

  function clearHighlights() {
    state.matches = [];
    state.active = -1;
    const layer = document.getElementById(LAYER_ID);
    if (layer) layer.textContent = '';
  }

  function setActive(index, scroll) {
    if (!state.matches.length) {
      state.active = -1;
      clearHighlights();
      reportResult();
      return;
    }
    const length = state.matches.length;
    state.active = ((index % length) + length) % length;
    if (scroll) scrollActiveIntoView();
    drawHighlights();
    reportResult();
  }

  function chooseInitialActive() {
    // Match Firefox's habit of starting at the first hit in or below the
    // current viewport, wrapping to the first hit when all are above it.
    for (let i = 0; i < state.matches.length; i += 1) {
      try {
        if (state.matches[i].getBoundingClientRect().bottom >= 0) return i;
      } catch (_) {
        // Ignore a range whose node disappeared; pick the next one.
      }
    }
    return 0;
  }

  function performFind(query, caseSensitive, wholeWord) {
    state.query = query;
    state.caseSensitive = caseSensitive;
    state.wholeWord = wholeWord;
    clearHighlights();
    if (!query) {
      reportResult();
      return;
    }
    state.index = buildTextIndex();
    state.matches = collectMatches(state.index, query, caseSensitive, wholeWord);
    state.active = state.matches.length ? chooseInitialActive() : -1;
    if (state.active >= 0) {
      scrollActiveIntoView();
      drawHighlights();
    }
    reportResult();
  }

  // ---------------------------------------------------------------------
  // Messages from the reader shell
  // ---------------------------------------------------------------------

  window.addEventListener('message', (event) => {
    if (event.source !== window.parent) return;
    const data = event.data;
    if (!data || data.source !== HOST_SOURCE) return;

    switch (data.type) {
      case 'find':
        performFind(
          normalizeQuery(data.query),
          Boolean(data.caseSensitive),
          Boolean(data.wholeWord),
        );
        break;
      case 'find-step': {
        if (!state.query || !state.matches.length) break;
        const direction = Number(data.direction) < 0 ? -1 : 1;
        setActive(state.active + direction, true);
        break;
      }
      case 'find-clear':
        state.query = '';
        clearHighlights();
        reportResult();
        break;
      case 'focus':
        window.focus();
        break;
      default:
        break;
    }
  });

  // Images and web fonts can shift layout after the bridge starts. If a find
  // was already requested, recompute once the document has fully loaded.
  window.addEventListener('load', () => {
    if (state.query) {
      performFind(state.query, state.caseSensitive, state.wholeWord);
    }
  });

  // Keep highlight rectangles aligned after the chapter is reflowed.
  let resizeTimer = 0;
  window.addEventListener('resize', () => {
    if (!state.query) return;
    window.clearTimeout(resizeTimer);
    resizeTimer = window.setTimeout(() => {
      if (!state.query) return;
      const previous = state.active;
      state.index = buildTextIndex();
      state.matches = collectMatches(state.index, state.query, state.caseSensitive, state.wholeWord);
      if (!state.matches.length) {
        state.active = -1;
        clearHighlights();
        reportResult();
        return;
      }
      state.active = Math.max(0, Math.min(previous, state.matches.length - 1));
      drawHighlights();
      reportResult();
    }, 120);
  });

  // ---------------------------------------------------------------------
  // Link handling: cross-document navigation is owned by the reader shell
  // ---------------------------------------------------------------------

  document.addEventListener('click', (event) => {
    if (event.defaultPrevented || event.button > 0) return;
    const target = event.target;
    if (!(target instanceof Element)) return;
    const anchor = target.closest('a[href]');
    if (!anchor) return;

    const raw = anchor.getAttribute('href') || '';
    if (!raw || raw.charAt(0) === '#') return;
    if (/^\s*(javascript|data|vbscript):/i.test(raw)) {
      event.preventDefault();
      return;
    }

    let url;
    try {
      url = new URL(anchor.href, document.baseURI);
    } catch (_) {
      event.preventDefault();
      return;
    }

    if (url.protocol === 'file:' && url.pathname === window.location.pathname) {
      // Same document (including a fragment): the browser handles it.
      return;
    }

    event.preventDefault();
    if (url.protocol === 'file:') {
      post({ type: 'link', href: url.href });
    }
    // Remote and non-file links are intentionally ignored.
  }, true);

  // Ctrl+F pressed while the chapter frame has keyboard focus.
  window.addEventListener('keydown', (event) => {
    if ((event.ctrlKey || event.metaKey) && !event.altKey && (event.key === 'f' || event.key === 'F')) {
      event.preventDefault();
      post({ type: 'open-find' });
    }
  }, true);

  post({ type: 'ready' });
})();
