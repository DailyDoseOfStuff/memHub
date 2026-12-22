/* Boot order matters: the 3d-force-graph UMD bundle uses window.THREE when it
   is present and only falls back to its inlined three subset otherwise. We load
   the full three module first so GPU SDF Points + tier-sorted LineSegments
   batching is available across all graph sizes. */
(function () {
  'use strict';

  function loadScript(src) {
    return new Promise(function (resolve, reject) {
      const el = document.createElement('script');
      el.src = src;
      el.async = false;
      el.onload = function () { resolve(); };
      el.onerror = function () { reject(new Error('failed to load ' + src)); };
      document.body.appendChild(el);
    });
  }

  async function boot() {
    try {
      const THREE = await import('/vendor/three.module.js');
      globalThis.THREE = THREE;
    } catch (err) {
      // Fall back to the bundle's inlined three subset: no batched renderer,
      // but the dashboard still works.
      console.error('[memhub] full three failed to load, batching disabled', err);
    }
    try {
      await loadScript('/vendor/3d-force-graph.min.js');
      await loadScript('/graph3d.js');
      await loadScript('/graph2d.js');
      await loadScript('/feed.js');
      await loadScript('/app.js');
    } catch (err) {
      console.error('[memhub] failed to boot graph UI', err);
    }
  }

  boot();
})();
