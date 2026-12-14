// RelicDig site: the install command per operating system, and copy buttons. No dependencies.
(function () {
  'use strict';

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
