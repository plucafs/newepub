(() => {
  'use strict';

  const CHAPTER_SOURCE = 'newepub-chapter';
  const HOST_SOURCE = 'newepub-host';
  const config = window.READER_CONFIG;

  const byId = (id) => document.getElementById(id);
  const frame = byId('chapter-frame');
  const loading = byId('loading');
  const bookTitle = byId('book-title');
  const chapterLabel = byId('chapter-label');
  const prevChapter = byId('prev-chapter');
  const nextChapter = byId('next-chapter');
  const findBar = byId('find-bar');
  const findInput = byId('find-input');
  const findCount = byId('find-count');
  const findPrev = byId('find-prev');
  const findNext = byId('find-next');
  const findCase = byId('find-case');
  const findWord = byId('find-word');
  const findClose = byId('find-close');

  if (!config || !Array.isArray(config.chapters) || config.chapters.length === 0) {
    loading.textContent = 'This book has no readable chapters.';
    return;
  }

  const total = config.chapters.length;

  const state = {
    index: Math.max(0, Math.min(total - 1, Number(config.initialIndex) || 0)),
    findOpen: false,
    query: '',
    caseSensitive: false,
    wholeWord: false,
    count: 0,
    current: 0,
    findTimer: 0,
  };

  function pathOf(url) {
    try {
      return decodeURIComponent(new URL(url, window.location.href).pathname);
    } catch (_) {
      return '';
    }
  }

  const sourcePaths = config.chapters.map((chapter) => pathOf(chapter.sourceUrl));
  const servedPaths = config.chapters.map((chapter) => pathOf(chapter.url));

  function setBookTitle() {
    const title = String(config.bookTitle || 'Untitled');
    bookTitle.textContent = title;
    bookTitle.title = title;
    document.title = title + ' — Newepub';
  }

  function updateChapterChrome() {
    chapterLabel.textContent = (state.index + 1) + ' / ' + total;
    prevChapter.disabled = state.index <= 0;
    nextChapter.disabled = state.index >= total - 1;
  }

  function loadChapter(index, hash) {
    if (index < 0 || index >= total) return;
    state.index = index;
    updateChapterChrome();
    const chapter = config.chapters[index];
    frame.src = chapter.url + (hash || '');
  }

  function chapterForHref(href) {
    let url;
    try {
      url = new URL(href, window.location.href);
    } catch (_) {
      return null;
    }
    const wanted = pathOf(url.href);
    let index = sourcePaths.indexOf(wanted);
    if (index < 0) index = servedPaths.indexOf(wanted);
    if (index < 0) return null;
    return { index, hash: url.hash || '' };
  }

  // ---------------------------------------------------------------------
  // Chapter frame bridge
  // ---------------------------------------------------------------------

  function sendToChapter(message) {
    const target = frame.contentWindow;
    if (!target) return;
    target.postMessage(Object.assign({ source: HOST_SOURCE }, message), '*');
  }

  function normalizedQuery() {
    return state.query.replace(/[\t\n\r\f ]+/g, ' ').trim();
  }

  function updateFindCount() {
    if (!state.findOpen || !normalizedQuery()) {
      findCount.textContent = '';
      findCount.removeAttribute('title');
      return;
    }
    findCount.textContent = state.count > 0
      ? state.current + ' of ' + state.count
      : '0 of 0';
    findCount.title = state.count > 0 ? '' : 'No matches in this chapter';
  }

  function setFindResult(current, count) {
    state.current = count > 0 ? Math.max(1, Math.min(count, Number(current) || 1)) : 0;
    state.count = Math.max(0, Number(count) || 0);
    updateFindCount();
  }

  function findRequest() {
    return {
      type: 'find',
      query: state.query,
      caseSensitive: state.caseSensitive,
      wholeWord: state.wholeWord,
    };
  }

  function clearFindTimer() {
    if (state.findTimer) {
      window.clearTimeout(state.findTimer);
      state.findTimer = 0;
    }
  }

  function requestFindNow() {
    clearFindTimer();
    if (!normalizedQuery()) {
      state.count = 0;
      state.current = 0;
      updateFindCount();
      sendToChapter({ type: 'find-clear' });
      return false;
    }
    sendToChapter(findRequest());
    return true;
  }

  function requestFindSoon() {
    clearFindTimer();
    if (!normalizedQuery()) {
      state.count = 0;
      state.current = 0;
      updateFindCount();
      sendToChapter({ type: 'find-clear' });
      return;
    }
    state.findTimer = window.setTimeout(() => {
      state.findTimer = 0;
      sendToChapter(findRequest());
    }, 40);
  }

  function stepMatch(direction) {
    if (!normalizedQuery()) return;
    if (state.findTimer) {
      // The user pressed Enter before the debounce fired: show the first hit
      // instead of silently skipping it.
      requestFindNow();
      return;
    }
    // Pressing next/previous with no hits retries the current query.
    if (state.count === 0) {
      requestFindNow();
      return;
    }
    sendToChapter({ type: 'find-step', direction });
  }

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
    if (normalizedQuery()) requestFindNow();
    else updateFindCount();
  }

  function focusChapter() {
    try {
      frame.focus();
    } catch (_) {
      // Focusing a cross-origin frame is best-effort; the bridge also asks the
      // child document to focus itself.
    }
    sendToChapter({ type: 'focus' });
  }

  function closeFind() {
    state.findOpen = false;
    findBar.hidden = true;
    clearFindTimer();
    state.count = 0;
    state.current = 0;
    updateFindCount();
    sendToChapter({ type: 'find-clear' });
    focusChapter();
  }

  frame.addEventListener('load', () => {
    loading.hidden = true;
  });

  window.addEventListener('message', (event) => {
    if (event.source !== frame.contentWindow) return;
    const message = event.data;
    if (!message || message.source !== CHAPTER_SOURCE) return;

    switch (message.type) {
      case 'ready': {
        loading.hidden = true;
        const focusStaysInFindBar = state.findOpen && findBar.contains(document.activeElement);
        if (state.findOpen && normalizedQuery()) {
          requestFindNow();
        }
        if (!focusStaysInFindBar) focusChapter();
        break;
      }
      case 'link': {
        const target = chapterForHref(message.href);
        if (target) loadChapter(target.index, target.hash);
        break;
      }
      case 'find-result':
        setFindResult(message.current, message.count);
        break;
      case 'open-find':
        openFind(true);
        break;
      default:
        break;
    }
  });

  // ---------------------------------------------------------------------
  // Find bar events
  // ---------------------------------------------------------------------

  findInput.addEventListener('input', () => {
    state.query = findInput.value;
    requestFindSoon();
  });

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

  findCase.addEventListener('click', () => {
    state.caseSensitive = !state.caseSensitive;
    syncFindToggles();
    if (normalizedQuery()) requestFindNow();
    findInput.focus();
  });

  findWord.addEventListener('click', () => {
    state.wholeWord = !state.wholeWord;
    syncFindToggles();
    if (normalizedQuery()) requestFindNow();
    findInput.focus();
  });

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
        if (normalizedQuery()) requestFindNow();
      }
      return;
    }
    if (event.key === 'Escape' && state.findOpen && !findBar.contains(event.target)) {
      event.preventDefault();
      closeFind();
    }
  }, true);

  // ---------------------------------------------------------------------
  // Chapter navigation and startup
  // ---------------------------------------------------------------------

  prevChapter.addEventListener('click', () => loadChapter(state.index - 1, ''));
  nextChapter.addEventListener('click', () => loadChapter(state.index + 1, ''));

  setBookTitle();
  syncFindToggles();
  loadChapter(state.index, '');
})();
