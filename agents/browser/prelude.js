// SPDX-License-Identifier: MIT
// Copyright (c) 2026 TestRelic AI and RelicStratum contributors
// RelicStratum browser prelude. Defines __rs(file, block) and reports each
// block's first hit to the gateway right away (batched per task with a
// microtask, never on a timer), and again on pagehide, so no hit is lost when
// the test closes the page.
(function () {
  var g = typeof globalThis !== 'undefined' ? globalThis : typeof self !== 'undefined' ? self : this;
  if (!g || g.__rs) return;
  var url = '/__relicstratum/__RS_NONCE__/hits';
  var post = typeof g.fetch === 'function' ? g.fetch.bind(g) : null;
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
  function flush() {
    scheduled = false;
    if (pending.length) {
      var batch = pending;
      pending = [];
      send(batch);
    }
  }
  g.__rs = function (f, b) {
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
