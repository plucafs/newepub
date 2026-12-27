/*
 * Injected at the end of the single merged book page.
 *
 * Everything here is reader chrome: a fixed toolbar and find bar rendered in a
 * closed-off shadow root, plus find-in-book highlighting and link routing over
 * the book's text. Book scripts are removed before this script is injected.
 */
(() => {
  'use strict';

  const config = window.READER_CONFIG || {};
  const TOOLBAR_HEIGHT = 46;
  const CHAPTER_SELECTOR = 'section[data-newepub-chapter]';
  const WHITESPACE = /[\t\n\r\f ]/;
  const WORD_CHAR = /[\p{L}\p{N}_]/u;
  const SKIP_TAGS = new Set([
    'SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'TEXTAREA', 'TITLE',
    'HEAD', 'META', 'LINK', 'BASE',
  ]);

  const READER_CSS = `
:host { all: initial !important; }
*, *::before, *::after { box-sizing: border-box; }
[hidden] { display: none !important; }

.np-ui {
  --toolbar-height: 46px;
  --paper: #f3f0e9;
  --surface: #fbfaf7;
  --ink: #24211c;
  --muted: #7a746a;
  --line: rgba(36, 33, 28, 0.12);
  --accent: #964b2b;
  position: fixed;
  inset: 0;
  z-index: 2147483646;
  pointer-events: none;
  color: var(--ink);
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
}

.chrome {
  position: absolute;
  top: 0;
  left: 0;
  right: 0;
  height: var(--toolbar-height);
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr);
  align-items: center;
  gap: 12px;
  padding: 0 12px 0 16px;
  background: rgba(251, 250, 247, 0.97);
  border-bottom: 1px solid var(--line);
  pointer-events: auto;
  user-select: none;
}

.book-title {
  min-width: 0;
  overflow: hidden;
  color: #3b352e;
  font-size: 13px;
  font-weight: 600;
  letter-spacing: 0.01em;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.nav { display: flex; align-items: center; gap: 2px; }

.chapter-label {
  min-width: 66px;
  color: var(--muted);
  font-size: 12px;
  font-variant-numeric: tabular-nums;
  text-align: center;
  white-space: nowrap;
}

.hint {
  justify-self: end;
  display: flex;
  align-items: center;
  gap: 5px;
  color: #8f887d;
  font-size: 11.5px;
  white-space: nowrap;
}

.hint kbd {
  padding: 1px 5px;
  border: 1px solid var(--line);
  border-bottom-width: 2px;
  border-radius: 4px;
  background: #fff;
  color: #6f685e;
  font: inherit;
  font-size: 10.5px;
}

.icon-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 32px;
  padding: 0;
  border: 0;
  border-radius: 8px;
  background: transparent;
  color: var(--ink);
  cursor: pointer;
}

.icon-btn:hover:not(:disabled) { background: rgba(36, 33, 28, 0.07); }
.icon-btn:active:not(:disabled) { background: rgba(36, 33, 28, 0.12); }
.icon-btn:disabled { opacity: 0.28; cursor: default; }
.icon-btn:focus-visible, .find-toggle:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }

.find-bar {
  position: absolute;
  top: calc(var(--toolbar-height) + 12px);
  right: 18px;
  display: flex;
  align-items: center;
  gap: 3px;
  padding: 6px 7px 6px 11px;
  border: 1px solid rgba(36, 33, 28, 0.16);
  border-radius: 12px;
  background: #fffdf8;
  box-shadow: 0 10px 30px rgba(35, 28, 18, 0.16), 0 1px 2px rgba(35, 28, 18, 0.08);
  color: var(--ink);
  font-size: 13px;
  pointer-events: auto;
}

.find-input {
  width: 216px;
  min-width: 0;
  height: 28px;
  padding: 0 2px;
  border: 0;
  outline: none;
  background: transparent;
  color: var(--ink);
  font: inherit;
}

.find-input::placeholder { color: #9b9489; }
.find-input:focus-visible { outline: none; }
.find-bar:focus-within {
  border-color: rgba(150, 75, 43, 0.45);
  box-shadow: 0 10px 30px rgba(35, 28, 18, 0.18), 0 0 0 2px rgba(150, 75, 43, 0.12);
}

.find-count {
  min-width: 54px;
  padding: 0 4px;
  color: var(--muted);
  font-size: 12px;
  font-variant-numeric: tabular-nums;
  text-align: center;
  white-space: nowrap;
}

.find-bar .icon-btn { width: 28px; height: 28px; border-radius: 7px; }

.find-sep {
  flex: 0 0 1px;
  width: 1px;
  height: 18px;
  margin: 0 2px;
  background: var(--line);
}

.find-toggle {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 29px;
  height: 26px;
  padding: 0 6px;
  border: 1px solid transparent;
  border-radius: 7px;
  background: transparent;
  color: #645d53;
  cursor: pointer;
  font: 600 12px/1 ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, sans-serif;
  letter-spacing: 0.01em;
}

.find-toggle:hover { background: rgba(36, 33, 28, 0.06); }
.find-toggle.is-active { border-color: #e4c5b3; background: #f4e3d8; color: #8d4323; }
.whole-word-mark { text-decoration: underline; text-decoration-thickness: 1.5px; text-underline-offset: 2px; }

@media (max-width: 720px) {
  .hint { display: none; }
  .chrome { grid-template-columns: minmax(0, 1fr) auto; }
  .nav { justify-self: end; }
  .find-input { width: 160px; }
}
`;

  const UI_HTML = `
<div class="np-ui" data-newepub-ui="true">
  <header class="chrome">
    <div id="book-title" class="book-title"></div>
    <nav class="nav" aria-label="Chapters">
      <button id="prev-chapter" class="icon-btn" type="button" title="Previous chapter" aria-label="Previous chapter">
        <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
          <path d="M10 3.25 5.25 8 10 12.75" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>
        </svg>
      </button>
      <span id="chapter-label" class="chapter-label" aria-live="polite"></span>
      <button id="next-chapter" class="icon-btn" type="button" title="Next chapter" aria-label="Next chapter">
        <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
          <path d="M6 3.25 10.75 8 6 12.75" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>
        </svg>
      </button>
    </nav>
    <div class="hint" aria-hidden="true"><kbd>Ctrl</kbd> <kbd>F</kbd> <span>Find in book</span></div>
  </header>

  <div id="find-bar" class="find-bar" role="search" aria-label="Find in book" hidden>
    <input id="find-input" class="find-input" type="text" placeholder="Find in book" autocomplete="off" autocapitalize="off" spellcheck="false" aria-label="Find in book">
    <span id="find-count" class="find-count" aria-live="polite"></span>

    <button id="find-prev" class="icon-btn" type="button" title="Previous match (Shift+Enter)" aria-label="Previous match">
      <svg viewBox="0 0 16 16" width="15" height="15" aria-hidden="true">
        <path d="M3.25 10 8 5.25 12.75 10" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>
      </svg>
    </button>
    <button id="find-next" class="icon-btn" type="button" title="Next match (Enter)" aria-label="Next match">
      <svg viewBox="0 0 16 16" width="15" height="15" aria-hidden="true">
        <path d="M3.25 6 8 10.75 12.75 6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>
      </svg>
    </button>

    <span class="find-sep" aria-hidden="true"></span>

    <button id="find-case" class="find-toggle" type="button" title="Match case" aria-label="Match case" aria-pressed="false">Aa</button>
    <button id="find-word" class="find-toggle" type="button" title="Whole words" aria-label="Whole words" aria-pressed="false"><span class="whole-word-mark">Ab</span></button>

    <span class="find-sep" aria-hidden="true"></span>

    <button id="find-close" class="icon-btn" type="button" title="Close find bar (Esc)" aria-label="Close find bar">
      <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
        <path d="M3.75 3.75 12.25 12.25 M12.25 3.75 3.75 12.25" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>
      </svg>
    </button>
  </div>
</div>`;

  // -----------------------------------------------------------------------
  // Shared state and helpers
  // -----------------------------------------------------------------------

  const state = {
    chapter: 0,
    findOpen: false,
    query: '',
    caseSensitive: false,
    wholeWord: false,
    dirty: false,
    findTimer: 0,
    marks: [],
    active: -1,
  };

  let chapters = [];
  let sourcePaths = [];
  let shadow = null;
  let bookTitle = null;
  let chapterLabel = null;
  let prevChapter = null;
  let nextChapter = null;
  let findBar = null;
  let findInput = null;
  let findCount = null;
  let findPrev = null;
  let findNext = null;
  let findCase = null;
  let findWord = null;
  let findClose = null;

  function pathOf(url) {
    try {
      return decodeURIComponent(new URL(url, document.baseURI).pathname);
    } catch (_) {
      return '';
    }
  }

  function scrollY() {
    return window.scrollY || document.documentElement.scrollTop || 0;
  }

  function scrollToY(value) {
    window.scrollTo(0, Math.max(0, value));
  }

  function normalizedInput() {
    return String(findInput.value || '').replace(/[\t\n\r\f ]+/g, ' ').trim();
  }

  // -----------------------------------------------------------------------
  // DOM text index and matching
  // -----------------------------------------------------------------------

  function visibleTextParent(node) {
    const parent = node.parentElement;
    if (!parent || SKIP_TAGS.has(parent.tagName)) return null;
    const style = window.getComputedStyle(parent);
    if (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse') {
      return null;
    }
    if (style.display !== 'contents' && parent.getClientRects().length === 0) return null;
    return parent;
  }

  // Matches are confined to one block-level container. This keeps wrapping
  // safe (a highlight never has to wrap a whole paragraph or table cell) and
  // matches how browser find generally treats block boundaries.
  function blockOf(node) {
    let element = node.parentElement;
    while (element && element !== document.body) {
      const display = window.getComputedStyle(element).display;
      if (display !== 'contents' && !display.startsWith('inline') && display !== 'ruby' && display !== 'ruby-text') {
        return element;
      }
      element = element.parentElement;
    }
    return document.body;
  }

  function buildTextIndex() {
    const text = [];
    const nodes = [];
    const offsets = [];
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let node;
    let previousBlock = null;

    while ((node = walker.nextNode())) {
      const value = node.nodeValue;
      if (!value || !visibleTextParent(node)) continue;

      const block = blockOf(node);
      if (previousBlock !== null && block !== previousBlock) {
        // A sentinel no query can contain: it separates block boundaries.
        text.push('\u0000');
        nodes.push(null);
        offsets.push(0);
      }
      previousBlock = block;

      for (let i = 0; i < value.length; i += 1) {
        const ch = value[i];
        if (WHITESPACE.test(ch)) {
          // CSS collapses runs of whitespace to one space. Record the first
          // whitespace character so range endpoints still point at real text.
          if (text.length && text[text.length - 1] !== ' ' && text[text.length - 1] !== '\u0000') {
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
    let pattern;
    try {
      pattern = new RegExp(escapeRegExp(query), caseSensitive ? 'gu' : 'giu');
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

  // -----------------------------------------------------------------------
  // Highlighting
  //
  // Servo 0.9's Range.getClientRects() returns whole-node boxes instead of the
  // selected text fragment, so overlay rectangles would cover paragraphs.
  // Instead, matches are wrapped in layout-neutral custom inline elements with
  // inline styles (book CSS cannot restyle them accidentally via `span` rules).
  // -----------------------------------------------------------------------

  function setImportant(element, properties) {
    for (const [name, value] of Object.entries(properties)) {
      element.style.setProperty(name, value, 'important');
    }
  }

  function styleMark(mark, active) {
    setImportant(mark, {
      display: 'inline',
      color: 'inherit',
      background: active ? 'rgba(255, 126, 0, 0.62)' : 'rgba(255, 208, 0, 0.42)',
      margin: '0',
      padding: '0',
      border: '0',
      'border-radius': '2px',
      outline: active ? '1px solid rgba(190, 82, 0, 0.62)' : 'none',
      'box-shadow': 'none',
      'text-shadow': 'none',
    });
    mark.setAttribute('data-newepub-highlight', active ? 'current' : 'match');
  }

  function wrapRange(range) {
    const mark = document.createElement('newepub-find');
    styleMark(mark, false);
    mark.appendChild(range.extractContents());
    range.insertNode(mark);
    return mark;
  }

  function clearHighlights() {
    const marks = Array.from(document.querySelectorAll('[data-newepub-highlight]'));
    const parents = new Set();
    for (const mark of marks) {
      const parent = mark.parentNode;
      if (!parent) continue;
      parents.add(parent);
      while (mark.firstChild) parent.insertBefore(mark.firstChild, mark);
      parent.removeChild(mark);
    }
    for (const parent of parents) parent.normalize();
    state.marks = [];
    state.active = -1;
  }

  function updateFindCount() {
    if (!state.findOpen || !state.query) {
      findCount.textContent = '';
      findCount.removeAttribute('title');
      return;
    }
    const count = state.marks.length;
    findCount.textContent = count > 0 ? (state.active + 1) + ' of ' + count : '0 of 0';
    if (count > 0) findCount.removeAttribute('title');
    else findCount.title = 'No matches in this book';
  }

  function chooseInitialActive() {
    // Start at the first hit in or below the visible reading area, wrapping to
    // the first hit when every match is above it.
    for (let i = 0; i < state.marks.length; i += 1) {
      const rect = state.marks[i].getBoundingClientRect();
      if (rect.bottom >= TOOLBAR_HEIGHT + 8) return i;
    }
    return 0;
  }

  function scrollMarkIntoView() {
    const mark = state.marks[state.active];
    if (!mark) return;
    const rect = mark.getBoundingClientRect();
    if (!rect || (rect.width === 0 && rect.height === 0)) {
      mark.scrollIntoView({ block: 'center' });
      return;
    }
    const target = rect.height > window.innerHeight * 0.5
      ? scrollY() + rect.top - TOOLBAR_HEIGHT - 24
      : scrollY() + rect.top - Math.max(TOOLBAR_HEIGHT + 24, (window.innerHeight - rect.height) / 2);
    scrollToY(target);
  }

  function setActive(index, scroll) {
    if (!state.marks.length) {
      state.active = -1;
      updateFindCount();
      return;
    }
    const count = state.marks.length;
    const next = ((index % count) + count) % count;
    if (state.active >= 0 && state.active < count) styleMark(state.marks[state.active], false);
    state.active = next;
    styleMark(state.marks[state.active], true);
    if (scroll) scrollMarkIntoView();
    updateFindCount();
  }

  function performSearch(query, caseSensitive, wholeWord, preserveActive) {
    const previous = state.active;
    if (state.findTimer) {
      window.clearTimeout(state.findTimer);
      state.findTimer = 0;
    }
    clearHighlights();
    state.query = query;
    state.caseSensitive = caseSensitive;
    state.wholeWord = wholeWord;
    state.dirty = false;

    if (!query) {
      updateFindCount();
      return;
    }

    const index = buildTextIndex();
    const ranges = collectMatches(index, query, caseSensitive, wholeWord);
    if (!ranges.length) {
      updateFindCount();
      return;
    }

    // Wrap from the end so earlier ranges stay valid while later ones are split
    // into highlight elements.
    const marks = new Array(ranges.length);
    for (let i = ranges.length - 1; i >= 0; i -= 1) {
      marks[i] = wrapRange(ranges[i]);
    }
    state.marks = marks;
    state.active = -1;

    const preserve = preserveActive && previous >= 0;
    const target = preserve ? Math.min(previous, marks.length - 1) : chooseInitialActive();
    setActive(target, !preserve);
  }

  function runSearchNow() {
    performSearch(normalizedInput(), state.caseSensitive, state.wholeWord, false);
  }

  function scheduleSearch() {
    if (state.findTimer) {
      window.clearTimeout(state.findTimer);
      state.findTimer = 0;
    }
    if (!normalizedInput()) {
      state.query = '';
      state.dirty = false;
      clearHighlights();
      updateFindCount();
      return;
    }
    state.dirty = true;
    state.findTimer = window.setTimeout(() => {
      state.findTimer = 0;
      runSearchNow();
    }, 40);
  }

  function stepMatch(direction) {
    const query = normalizedInput();
    if (!query) return;

    // If the user pressed Enter before the debounce fired, or changed the
    // query without waiting for the live search, resolve the search first and
    // then advance from its initial match.
    if (state.findTimer || state.dirty || state.query !== query) {
      runSearchNow();
    }
    if (state.marks.length) {
      setActive(state.active + direction, true);
    }
  }

  function refreshSearchAfterReflow() {
    if (!state.query || state.dirty) return;
    performSearch(state.query, state.caseSensitive, state.wholeWord, true);
  }

  // -----------------------------------------------------------------------
  // Find bar
  // -----------------------------------------------------------------------

  function syncFindToggles() {
    findCase.classList.toggle('is-active', state.caseSensitive);
    findCase.setAttribute('aria-pressed', String(state.caseSensitive));
    findWord.classList.toggle('is-active', state.wholeWord);
    findWord.setAttribute('aria-pressed', String(state.wholeWord));
  }

  function openFind(selectAll) {
    state.findOpen = true;
    findBar.hidden = false;
    findInput.focus();
    if (selectAll) findInput.select();
    if (normalizedInput()) {
      runSearchNow();
    } else {
      updateFindCount();
    }
  }

  function closeFind() {
    state.findOpen = false;
    findBar.hidden = true;
    if (state.findTimer) {
      window.clearTimeout(state.findTimer);
      state.findTimer = 0;
    }
    state.query = '';
    state.dirty = false;
    clearHighlights();
    updateFindCount();
    findInput.blur();
  }

  function toggleOption(option) {
    state[option] = !state[option];
    syncFindToggles();
    if (normalizedInput()) runSearchNow();
    findInput.focus();
  }

  function wireFind() {
    findInput.addEventListener('input', scheduleSearch);
    findInput.addEventListener('keydown', (event) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        closeFind();
      } else if (event.key === 'Enter') {
        event.preventDefault();
        event.stopPropagation();
        stepMatch(event.shiftKey ? -1 : 1);
      }
    });

    findNext.addEventListener('click', () => stepMatch(1));
    findPrev.addEventListener('click', () => stepMatch(-1));
    findClose.addEventListener('click', closeFind);
    findCase.addEventListener('click', () => toggleOption('caseSensitive'));
    findWord.addEventListener('click', () => toggleOption('wholeWord'));

    window.addEventListener('keydown', (event) => {
      const primary = event.ctrlKey || event.metaKey;
      if (primary && !event.altKey && (event.key === 'f' || event.key === 'F')) {
        event.preventDefault();
        event.stopPropagation();
        if (!state.findOpen) {
          openFind(true);
        } else {
          findInput.focus();
          findInput.select();
          const query = normalizedInput();
          if (query && (query !== state.query || state.dirty)) runSearchNow();
        }
        return;
      }
      if (event.key === 'Escape' && state.findOpen) {
        event.preventDefault();
        event.stopPropagation();
        closeFind();
      }
    }, true);
  }

  // -----------------------------------------------------------------------
  // Chapters, links, and toolbar
  // -----------------------------------------------------------------------

  function updateChapterChrome() {
    const count = chapters.length;
    chapterLabel.textContent = count ? (state.chapter + 1) + ' / ' + count : '';
    prevChapter.disabled = state.chapter <= 0;
    nextChapter.disabled = state.chapter >= count - 1;
  }

  function setActiveChapterFromScroll() {
    if (!chapters.length) return;
    const edge = TOOLBAR_HEIGHT + 24;
    let active = 0;
    for (let i = 0; i < chapters.length; i += 1) {
      if (chapters[i].getBoundingClientRect().top <= edge) active = i;
      else break;
    }
    if (active !== state.chapter) {
      state.chapter = active;
      updateChapterChrome();
    }
  }

  function scrollToChapter(index) {
    if (index < 0 || index >= chapters.length) return;
    const target = chapters[index];
    const top = index === 0
      ? 0
      : target.getBoundingClientRect().top + scrollY() - TOOLBAR_HEIGHT;
    scrollToY(top);
    state.chapter = index;
    updateChapterChrome();
  }

  function scrollToReadingPosition(element) {
    const top = element.getBoundingClientRect().top + scrollY() - TOOLBAR_HEIGHT - 12;
    scrollToY(top);
  }

  function wireChapterChrome() {
    prevChapter.addEventListener('click', () => {
      prevChapter.blur();
      scrollToChapter(state.chapter - 1);
    });
    nextChapter.addEventListener('click', () => {
      nextChapter.blur();
      scrollToChapter(state.chapter + 1);
    });

    let queued = false;
    window.addEventListener('scroll', () => {
      if (queued) return;
      queued = true;
      window.requestAnimationFrame(() => {
        queued = false;
        setActiveChapterFromScroll();
      });
    }, { passive: true });
  }

  function wireLinks() {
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

      // Everything outside the book is intentionally not followed; this is a
      // reader, not a browser.
      event.preventDefault();
      if (url.protocol !== 'file:') return;

      const index = sourcePaths.indexOf(pathOf(url.href));
      if (index < 0) return;

      let destination = null;
      if (url.hash && chapters[index]) {
        try {
          const id = decodeURIComponent(url.hash.slice(1));
          const candidate = document.getElementById(id);
          if (candidate && chapters[index].contains(candidate)) destination = candidate;
        } catch (_) {
          destination = null;
        }
      }

      if (destination) {
        scrollToReadingPosition(destination);
      } else {
        scrollToChapter(index);
      }
    });
  }

  // -----------------------------------------------------------------------
  // Reader setup
  // -----------------------------------------------------------------------

  function buildInterface() {
    const host = document.createElement('div');
    host.id = '__newepub_ui_host';
    host.setAttribute('data-newepub-ui-host', 'true');
    host.style.setProperty('all', 'initial', 'important');

    let root;
    try {
      root = host.attachShadow({ mode: 'open' });
    } catch (_) {
      // Shadow DOM is available in current Servo; keep a graceful fallback so
      // the controls still work if the host ever lacks it.
      root = host;
    }
    root.innerHTML = '<style>' + READER_CSS + '</style>' + UI_HTML;
    document.documentElement.appendChild(host);
    shadow = root;

    const byId = (id) => root.getElementById(id);
    bookTitle = byId('book-title');
    chapterLabel = byId('chapter-label');
    prevChapter = byId('prev-chapter');
    nextChapter = byId('next-chapter');
    findBar = byId('find-bar');
    findInput = byId('find-input');
    findCount = byId('find-count');
    findPrev = byId('find-prev');
    findNext = byId('find-next');
    findCase = byId('find-case');
    findWord = byId('find-word');
    findClose = byId('find-close');
  }

  function installSelfTestApi() {
    window.__newepubSelfTest = {
      run() {
        const report = { ok: false, version: 1 };
        const key = (init) => new KeyboardEvent('keydown', Object.assign({
          bubbles: true,
          cancelable: true,
          composed: true,
        }, init));
        const chapterOfNode = (node) => {
          if (!node) return -1;
          const element = node.nodeType === Node.ELEMENT_NODE
            ? node
            : node.parentElement;
          if (!element) return -1;
          return chapters.findIndex((chapter) => chapter.contains(element));
        };
        try {
          report.chapters = chapters.length;
          report.hasUi = Boolean(findInput && findBar && chapterLabel && prevChapter);
          report.bookTitle = bookTitle ? bookTitle.textContent : '';

          // Ctrl+F must open the find bar and focus its field.
          window.dispatchEvent(key({ key: 'f', code: 'KeyF', ctrlKey: true }));
          report.findOpenViaCtrlF = state.findOpen && !findBar.hidden;

          // Typing schedules a debounced search; Enter pressed immediately must
          // still resolve the search and advance to the next hit.
          findInput.value = 'lantern';
          findInput.dispatchEvent(new Event('input', { bubbles: true }));
          report.pendingAfterInput = Boolean(state.findTimer) && state.dirty;
          findInput.dispatchEvent(key({ key: 'Enter', code: 'Enter' }));
          report.count = state.marks.length;
          report.activeAfterFirstEnter = state.active + 1;
          report.countText = findCount.textContent;
          report.highlightMarkers = document.querySelectorAll('[data-newepub-highlight]').length;
          report.currentMarkers = document.querySelectorAll('[data-newepub-highlight="current"]').length;
          report.scrolledToMatch = scrollY() > 0;
          report.matchTextsOk = state.marks.every((mark) => mark.textContent.toLowerCase() === 'lantern');
          report.markerCountMatches = report.highlightMarkers === state.marks.length;

          const firstActive = state.active;
          findInput.dispatchEvent(key({ key: 'Enter', code: 'Enter' }));
          report.advancedOnEnter = state.active !== firstActive;
          report.activeAfterSecondEnter = state.active + 1;

          const beforeBack = state.active;
          findInput.dispatchEvent(key({ key: 'Enter', code: 'Enter', shiftKey: true }));
          report.wentBackOnShiftEnter = state.marks.length > 0
            && state.active === (beforeBack - 1 + state.marks.length) % state.marks.length;

          // Whole-book search: this heading exists only in the third chapter.
          findInput.value = 'Morning, and the Small Hours';
          findInput.dispatchEvent(new Event('input', { bubbles: true }));
          findInput.dispatchEvent(key({ key: 'Enter', code: 'Enter' }));
          report.thirdChapterMatches = state.marks.length;
          report.thirdChapterIndex = chapterOfNode(state.marks[0]);
          report.scrolledToThirdChapter = scrollY() > 100;

          // A query with no hits reports 0 of 0.
          findInput.value = 'zzzz-not-in-this-book';
          findInput.dispatchEvent(new Event('input', { bubbles: true }));
          findInput.dispatchEvent(key({ key: 'Enter', code: 'Enter' }));
          report.zeroMatches = state.marks.length;
          report.zeroText = findCount.textContent;

          // Escape closes the bar and removes every highlight.
          findInput.dispatchEvent(key({ key: 'Escape', code: 'Escape' }));
          report.closedOnEscape = !state.findOpen && findBar.hidden;
          report.clearedOnClose = document.querySelectorAll('[data-newepub-highlight]').length === 0;

          report.ok = report.chapters === 3
            && report.hasUi
            && report.findOpenViaCtrlF
            && report.pendingAfterInput
            && report.count > 2
            && report.activeAfterFirstEnter === 2
            && report.advancedOnEnter
            && report.activeAfterSecondEnter === 3
            && report.wentBackOnShiftEnter
            && report.matchTextsOk
            && report.markerCountMatches
            && report.currentMarkers === 1
            && report.highlightMarkers > 1
            && report.thirdChapterMatches === 1
            && report.thirdChapterIndex === 2
            && report.scrolledToThirdChapter
            && report.zeroMatches === 0
            && report.zeroText === '0 of 0'
            && report.closedOnEscape
            && report.clearedOnClose;
        } catch (error) {
          report.error = String((error && error.stack) || error);
        }
        return JSON.stringify(report);
      },
    };
  }

  function initReader() {
    if (window.__newepubReaderInstalled) return;
    window.__newepubReaderInstalled = true;

    chapters = Array.from(document.querySelectorAll(CHAPTER_SELECTOR));
    sourcePaths = (Array.isArray(config.chapters) ? config.chapters : [])
      .map((chapter) => pathOf(chapter && chapter.sourceUrl));

    buildInterface();

    const title = String(config.bookTitle || 'Untitled');
    bookTitle.textContent = title;
    bookTitle.title = title;
    document.title = title + ' — Newepub';

    syncFindToggles();
    updateChapterChrome();
    wireFind();
    wireChapterChrome();
    wireLinks();
    if (config.testMode) installSelfTestApi();

    window.addEventListener('resize', () => {
      if (state.findTimer) return;
      window.setTimeout(refreshSearchAfterReflow, 120);
    });
    window.addEventListener('load', refreshSearchAfterReflow);

    setActiveChapterFromScroll();
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', initReader, { once: true });
  } else {
    initReader();
  }
})();
