// RelicDig site: theme toggle, report-view tabs, copy buttons. No dependencies.
(function () {
  'use strict';
  var root = document.documentElement;

  // Theme: the stored choice, else the OS setting (applied early in <head>).
  var themeBtn = document.getElementById('theme');
  var themeIcon = document.getElementById('theme-icon');
  var MOON = 'M9.6 1.2a6.8 6.8 0 1 0 5.2 9.4 5.6 5.6 0 0 1-5.2-9.4z';
  var SUN = 'M8 11.5a3.5 3.5 0 1 1 0-7 3.5 3.5 0 0 1 0 7zM8 0a.75.75 0 0 1 .75.75v1.5a.75.75 0 0 1-1.5 0V.75A.75.75 0 0 1 8 0zm0 13a.75.75 0 0 1 .75.75v1.5a.75.75 0 0 1-1.5 0v-1.5A.75.75 0 0 1 8 13zM2.34 2.34a.75.75 0 0 1 1.06 0l1.06 1.06a.75.75 0 0 1-1.06 1.06L2.34 3.4a.75.75 0 0 1 0-1.06zm9.2 9.2a.75.75 0 0 1 1.06 0l1.06 1.06a.75.75 0 0 1-1.06 1.06l-1.06-1.06a.75.75 0 0 1 0-1.06zM0 8a.75.75 0 0 1 .75-.75h1.5a.75.75 0 0 1 0 1.5H.75A.75.75 0 0 1 0 8zm13 0a.75.75 0 0 1 .75-.75h1.5a.75.75 0 0 1 0 1.5h-1.5A.75.75 0 0 1 13 8zM2.34 13.66a.75.75 0 0 1 0-1.06l1.06-1.06a.75.75 0 0 1 1.06 1.06L3.4 13.66a.75.75 0 0 1-1.06 0zm9.2-9.2a.75.75 0 0 1 0-1.06l1.06-1.06a.75.75 0 0 1 1.06 1.06L12.6 4.46a.75.75 0 0 1-1.06 0z';
  function paintToggle() {
    var dark = root.getAttribute('data-theme') === 'dark';
    themeIcon.firstElementChild.setAttribute('d', dark ? SUN : MOON);
    themeBtn.setAttribute('aria-label', dark ? 'Switch to light theme' : 'Switch to dark theme');
  }
  themeBtn.addEventListener('click', function () {
    var next = root.getAttribute('data-theme') === 'dark' ? 'light' : 'dark';
    root.setAttribute('data-theme', next);
    try { localStorage.setItem('relicdig-theme', next); } catch (e) { /* private mode */ }
    paintToggle();
  });
  paintToggle();

  // Report-view tabs (WAI-ARIA tabs: arrows, Home, End).
  var tabs = Array.prototype.slice.call(document.querySelectorAll('[role="tab"]'));
  function select(tab, focus) {
    tabs.forEach(function (t) {
      var on = t === tab;
      t.setAttribute('aria-selected', on ? 'true' : 'false');
      t.tabIndex = on ? 0 : -1;
      document.getElementById(t.getAttribute('aria-controls')).hidden = !on;
    });
    if (focus) tab.focus();
  }
  tabs.forEach(function (t, i) {
    t.addEventListener('click', function () { select(t, false); });
    t.addEventListener('keydown', function (e) {
      var j = null;
      if (e.key === 'ArrowRight') j = (i + 1) % tabs.length;
      else if (e.key === 'ArrowLeft') j = (i - 1 + tabs.length) % tabs.length;
      else if (e.key === 'Home') j = 0;
      else if (e.key === 'End') j = tabs.length - 1;
      if (j !== null) { e.preventDefault(); select(tabs[j], true); }
    });
  });

  // Install command: macOS, Linux or Windows, preselected from the browser.
  // macOS and Linux share the curl line. Without JavaScript both lines stay visible.
  var picks = Array.prototype.slice.call(document.querySelectorAll('[data-os-pick]'));
  var lines = Array.prototype.slice.call(document.querySelectorAll('[data-os-line]'));
  function pickOS(os) {
    picks.forEach(function (b) { b.setAttribute('aria-pressed', b.getAttribute('data-os-pick') === os ? 'true' : 'false'); });
    lines.forEach(function (l) { l.hidden = l.getAttribute('data-os-line').split(' ').indexOf(os) < 0; });
  }
  picks.forEach(function (b) {
    b.addEventListener('click', function () { pickOS(b.getAttribute('data-os-pick')); });
  });
  var ua = navigator.userAgent;
  if (picks.length) pickOS(/Windows/i.test(ua) ? 'win' : /Macintosh|Mac OS X/i.test(ua) ? 'mac' : 'linux');

  // Copy buttons.
  document.querySelectorAll('[data-copy]').forEach(function (b) {
    b.addEventListener('click', function () {
      var text = b.getAttribute('data-copy');
      var done = function () {
        var was = b.textContent;
        b.textContent = 'Copied';
        setTimeout(function () { b.textContent = was; }, 1500);
      };
      if (navigator.clipboard) navigator.clipboard.writeText(text).then(done, function () {});
    });
  });
})();
