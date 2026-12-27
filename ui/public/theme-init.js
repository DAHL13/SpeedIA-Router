(function () {
  try {
    var saved = window.localStorage.getItem('speedia-theme');
    if (saved === 'light' || saved === 'dark') {
      document.documentElement.dataset.theme = saved;
    }
  } catch (_err) {
    // Storage may be blocked in strict privacy contexts; CSS prefers-color-scheme handles fallback.
  }
})();
