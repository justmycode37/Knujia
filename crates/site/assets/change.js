// Puts scenes on the page once they say that they work, and lets every proof play once, one after the other.
// Without this, or with a scene that breaks, the page has what stands in its HTML: the headline, the sentence, and who made it.
{
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const FACES = ['landed', 'waiting', 'writing', 'reading', 'stuck', 'asleep'];

  /** Resolves when the scene is on the page. A scene can say anything, so only these few words count, and only from its own frame. */
  const show = (stage) => new Promise((ready) => {
    const card = !!stage.closest('.card'), maker = stage.closest('li, .proof'), face = $('.maker .mark', maker) ?? $('.mark:first-child', maker);
    const frame = Object.assign(document.createElement('iframe'), { src: `${stage.dataset.scene}${card ? '#small' : ''}`, title: stage.dataset.title });
    frame.setAttribute('sandbox', 'allow-scripts');
    if (card) { frame.tabIndex = -1; frame.setAttribute('aria-hidden', 'true'); }
    const gone = () => { stage.classList.remove('loading', 'ready'); stage.classList.add('broken'); frame.remove(); ready(); };
    addEventListener('message', ({ source, data }) => {
      if (source !== frame.contentWindow) return;
      if (data?.broken) gone();
      if (data?.ready) { stage.classList.replace('loading', 'ready'); ready(); }
      if (data?.rest) frame.dispatchEvent(new Event('rest'));
      if (face && FACES.includes(data?.face)) face.dataset.state = data.face;
    });
    stage.classList.add('loading');
    stage.append(frame);
    setTimeout(() => { if (!stage.matches('.ready')) gone(); }, 4000);
  });

  const play = async (stage) => {
    const [frame, video, was] = [$('iframe', stage), $('video', stage), $('.was', stage)];
    if (frame && stage.closest('.card')) { frame.contentWindow.postMessage('play', '*'); return Promise.race([new Promise((r) => frame.addEventListener('rest', r, { once: true })), wait(13000)]); }
    if (video) { video.currentTime = 0; return video.play().then(() => new Promise((r) => (video.onended = r))).catch(() => {}); }
    if (was) { stage.classList.add('before'); await wait(1600); return stage.classList.remove('before'); }
    stage.classList.add('play'); await wait(1600);
  };

  let turn = wait(500);
  live((part) => {
    const stages = $$('.stage', part).filter((stage) => !stage.known);
    // Pressing a clip plays it again.
    $$('.proof video', part).forEach((v) => { v.tabIndex = 0; v.setAttribute('role', 'button'); v.onclick = () => play(v.closest('.stage')); v.onkeydown = (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); v.onclick(); } }; });
    stages.forEach((stage) => { stage.known = true; if (stage.dataset.scene) stage.ready = show(stage); });
    if (still) return $$('.stage video', part).forEach((v) => (v.currentTime = 1e6));
    const seen = new IntersectionObserver((list) => list.filter((e) => e.isIntersecting).forEach(({ target }) => { seen.unobserve(target); turn = turn.then(() => Promise.race([target.ready, wait(2000)])).then(() => play(target)); }), { threshold: .6 });
    stages.forEach((stage) => seen.observe(stage));
  });
}
