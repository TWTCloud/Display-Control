// SPDX-License-Identifier: AGPL-3.0-only
// Mark the first frame with the code, QR and footer visible in the viewport.
window.addEventListener('load', async () => {
  const qr = document.getElementById('pair-qr');
  const code = document.getElementById('pair-code');
  const footer = document.querySelector('footer');
  await Promise.all([qr.decode(), document.fonts.ready]);

  function inViewport(element) {
    const { top, right, bottom, left, width, height } = element.getBoundingClientRect();
    return width > 0 && height > 0 && top >= 0 && left >= 0 &&
      right <= innerWidth && bottom <= innerHeight;
  }

  function observe() {
    const page = document.documentElement;
    const ready = code.textContent === '314159' && qr.naturalWidth > 0 &&
      innerWidth === screen.width && innerHeight === screen.height && devicePixelRatio === 1 &&
      page.scrollWidth <= innerWidth && page.scrollHeight <= innerHeight &&
      Number(getComputedStyle(document.querySelector('.pair-card')).opacity) >= 0.9 &&
      Number(getComputedStyle(footer).opacity) >= 0.9 &&
      [code, qr, footer].every(inViewport);
    if (!ready) {
      requestAnimationFrame(observe);
      return;
    }
    const marker = document.createElement('span');
    marker.style.cssText = 'position:fixed;inset:0 auto auto 0;width:4px;height:4px;' +
      'background:#ff00ff;z-index:9999;pointer-events:none';
    document.body.append(marker);
    // X11 reads these bounds after the entrance animations have finished.
    window.setTimeout(() => {
      const boxes = ['clock', 'date', 'remaining'].map(id => {
        const rect = document.getElementById(id).getBoundingClientRect();
        return [Math.floor(rect.left), Math.floor(rect.top), Math.ceil(rect.right),
          Math.ceil(rect.bottom)].join(',');
      });
      document.title = `Display Control Pilot [${boxes.join(';')}]`;
    }, 1500);
  }
  requestAnimationFrame(observe);
});
