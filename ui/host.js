/* Titlebar bridge: the window is frameless, so the design's titlebar drives the
   real window through the host. This is the only behaviour that exists in
   Phase 0 -- recording, settings and the API block are still the static
   prototype from the design file. */
(function () {
  var host = window.chrome && window.chrome.webview;
  if (!host) return;                     // opened in a plain browser: nothing to wire

  function post(m) { host.postMessage(m); }

  var bar = document.querySelector('.titlebar');
  var controls = Array.prototype.slice.call(
    document.querySelectorAll('.win-controls span')
  );

  // Order in the design: minimize, maximize, close.
  controls.forEach(function (el, i) {
    el.addEventListener('click', function (e) {
      e.stopPropagation();
      if (i === 0) post('min');
      else if (i === 1) post('max');
      else post('close');
    });
  });

  if (!bar) return;

  bar.addEventListener('mousedown', function (e) {
    if (e.button !== 0) return;
    if (e.target.closest('.win-controls')) return;
    post('drag');
  });

  bar.addEventListener('dblclick', function (e) {
    if (e.target.closest('.win-controls')) return;
    post('max');
  });
})();
