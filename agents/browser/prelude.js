// SPDX-License-Identifier: MIT
// Copyright (c) 2026 TestRelic AI and RelicDig contributors
// RelicDig browser prelude. Defines __rd(file, block) and reports each
// block's first hit to the gateway right away: batched per task with a
// microtask (never on a timer) and sent with a synchronous request, so the
// gateway has it before the page can react, and a test that ends right after
// a click cannot close the browser before the hit was sent. Everything is
// sent again on pagehide.
(function () {
  var g = typeof globalThis !== 'undefined' ? globalThis : typeof self !== 'undefined' ? self : this;
  if (!g || g.__rd) return;
  var url = '/__relicdig/__RD_NONCE__/hits';
  var post = typeof g.fetch === 'function' ? g.fetch.bind(g) : null;
  // Taken now, so an app or test that replaces XMLHttpRequest later
  // (fake servers, mocks) does not see or swallow these requests.
  var XHR = typeof g.XMLHttpRequest === 'function' ? g.XMLHttpRequest : null;
  var beacon = typeof navigator !== 'undefined' && navigator.sendBeacon ? navigator.sendBeacon.bind(navigator) : null;
  var micro = typeof g.queueMicrotask === 'function' ? g.queueMicrotask.bind(g) : function (fn) { Promise.resolve().then(fn); };
  var seen = new Set();
  var all = [];
  var pending = [];
  var scheduled = false;
  function send(list) {
    var body = JSON.stringify(list);
    try {
      if (post) {
        post(url, { method: 'POST', body: body, keepalive: true, headers: { 'content-type': 'application/json' } }).catch(function () {});
      } else if (beacon) {
        beacon(url, body);
      }
    } catch (e) { /* never break the app */ }
  }
  // Synchronous POST; false when the browser refuses it (some contexts do).
  function sendNow(list) {
    if (!XHR) return false;
    try {
      var x = new XHR();
      x.open('POST', url, false);
      x.setRequestHeader('content-type', 'application/json');
      x.send(JSON.stringify(list));
      return x.status >= 200 && x.status < 300;
    } catch (e) {
      return false;
    }
  }
  function flush() {
    scheduled = false;
    if (pending.length) {
      var batch = pending;
      pending = [];
      if (!sendNow(batch)) send(batch);
    }
  }
  g.__rd = function (f, b) {
    var k = f + ':' + b;
    if (seen.has(k)) return;
    seen.add(k);
    all.push([f, b]);
    pending.push([f, b]);
    if (!scheduled) {
      scheduled = true;
      micro(flush);
    }
  };
  if (typeof g.addEventListener === 'function') {
    g.addEventListener('pagehide', function () {
      flush();
      if (all.length) send(all);
    });
  }
})();
