// In every scene, before its own script. The only thing a scene uses of it: say('Every letter is there.', 'landed').
{
  const { documentElement: root } = document, tell = (what) => parent.postMessage(what, '*');
  const small = location.hash === '#small', theme = /theme=(light|dark)/.exec(location.search)?.[1];
  if (theme) root.style.colorScheme = theme;
  root.classList.toggle('small', small);

  /** What just happened, in one sentence, and the face of whoever made it. */
  globalThis.say = (words, face) => { document.querySelector('output').textContent = words; tell({ face }); };

  // A scene that breaks is taken off the page, and its maker hears why.
  addEventListener('error', (e) => tell({ broken: e.message }));
  addEventListener('unhandledrejection', (e) => tell({ broken: String(e.reason) }));

  /** Everything is always there to be seen: what is too tall gets smaller. */
  const fit = () => {
    const { body } = document, room = () => { const s = getComputedStyle(body); return body.clientHeight - parseFloat(s.paddingTop) - parseFloat(s.paddingBottom); };
    const need = () => { const all = [...body.children].filter((el) => el.offsetHeight); return all.reduce((sum, el) => sum + el.offsetHeight, (all.length - 1) * parseFloat(getComputedStyle(body).rowGap)); };
    let size = small ? innerWidth / 36 : Math.min(16, innerWidth / 28);
    do root.style.fontSize = `${size}px`; while (need() > room() + 1 && (size -= .5) > 5);
  };
  /** The first time, and when the window changes, it is simply there: only what happens in the scene moves. */
  const settle = () => { root.classList.add('still'); fit(); root.offsetHeight; root.classList.remove('still'); };
  addEventListener('resize', settle);
  addEventListener('load', () => {
    const [main, button] = [document.querySelector('main'), document.querySelector('body > button')];
    if (!main) return tell({ broken: 'There is no <main>.' });
    settle(); new ResizeObserver(() => requestAnimationFrame(fit)).observe(main); // a frame later, or the browser reports an error
    tell({ ready: true });
    // On Today nobody presses: it is pressed once, once more when nothing has changed for a moment, and then it rests.
    const quiet = () => new Promise((done) => {
      let timer; const again = () => { clearTimeout(timer); timer = setTimeout(end, 1300); }, end = () => { seen.disconnect(); clearTimeout(most); done(); };
      const seen = new MutationObserver(again), most = setTimeout(end, 6000);
      seen.observe(main, { subtree: true, childList: true, characterData: true, attributes: true }); again();
    });
    addEventListener('message', async (e) => {
      if (e.data !== 'play') return;
      button?.click(); await quiet(); button?.click(); await quiet();
      tell({ rest: true });
    });
  });
}
