// Going through time: the moments stand one behind the other, and pulling the hand lets the later ones fly past.
// A moment only runs once somebody stops there.
{
  const room = $('.room'), time = $('.time'), tools = $('.tools'), when = $('.when'), [beside, take, point] = $$('button', tools);
  const frames = $$('.frame', room), people = $$('.who', time ?? tools), last = frames.length - 1, now = +room.dataset.now;
  let at = +room.dataset.at, to = at, open = 0, wide = 0, run = 0, rest = 0, pulling = false, before = 0;
  const near = () => Math.round(at);
  frames[now]?.classList.add('now');

  // --- What runs. The hub keeps a few of them awake, so no more than those stay here. ---
  const awake = [at];
  /** Until the product is there, whoever made it stands there. The browser knows what has come already. */
  const starts = (page) => { if (performance.getEntriesByName(page.src).length) return; page.classList.add('starts'); page.onload = () => page.classList.remove('starts'); };
  $$('iframe', room).forEach(starts);
  async function wake(i) {
    const frame = frames[i], known = awake.indexOf(i);
    if (known >= 0) awake.splice(known, 1);
    awake.push(i);
    while (awake.length > 3) $$('iframe, .told', frames[awake.splice(awake.findIndex((j) => j !== now), 1)[0]]).forEach((el) => el.remove());
    if ($('iframe', frame) || frame.waking) return;
    frame.waking = true;
    $('.told', frame)?.remove();
    const answer = await fetch(frame.dataset.door).then((r) => (r.ok ? r.text() : ''), () => '');
    frame.waking = false;
    if (!awake.includes(i)) return;
    if (!answer) return frame.append(make('<p class="told">This doesn’t start right now.</p>'));
    const page = Object.assign(document.createElement('iframe'), { title: frame.dataset.name });
    page.setAttribute('sandbox', room.dataset.may); page.src = answer; starts(page); frame.append(page);
  }

  function draw() {
    const front = near(), whole = Math.floor(at), part = at - whole;
    // Between two moments nothing moves for a while, then the later one leaves quickly
    const pos = whole + (part < .5 ? 4 * part ** 3 : 1 - (2 - 2 * part) ** 3 / 2);
    frames.forEach((f, i) => {
      const d = Math.max(-1, pos - i), back = Math.max(0, d);
      f.classList.toggle('front', i === front); f.inert = i !== front && !(i === now && room.matches('.two'));
      f.classList.toggle('shown', i === front || (d > -1 && d < 4 && (open > .001 || d < 1 && d !== 0)));
      f.style.zIndex = i;
      f.style.setProperty('--d', back.toFixed(3));
      f.style.transform = d >= 0 ? `translateY(${(open * (4.25 - back * 1.4)).toFixed(3)}rem) scale(${(1 - open * (.09 + back * .05)).toFixed(4)})` : `translateY(calc(${(4.25 * open).toFixed(3)}rem + ${(d * 30).toFixed(2)}%)) scale(${(1 - open * .09 - d * .3).toFixed(4)})`;
      f.style.opacity = d < 0 ? Math.min(1, Math.max(0, (1 + d) * 1.8)) : i === front ? 1 : Math.min(1, 4 - d) * open;
      f.style.filter = d < 0 && d > -1 ? `blur(${Math.max(0, -d * 14 - 4).toFixed(1)}px)` : '';
    });
    if (time) {
      time.style.setProperty('--p', at / last);
      range.value = at; range.setAttribute('aria-valuetext', frames[front].dataset.name);
      people.forEach((p, i) => p.classList.toggle('at', i === front));
      if (when.textContent !== frames[front].dataset.name) when.textContent = frames[front].dataset.name;
    }
    beside.hidden = wide > 0 || front === now; take.hidden = wide > 0 || front >= now;
    if (front === now) { room.classList.remove('two'); beside.setAttribute('aria-pressed', false); }
  }
  /** Goes to a moment, and opens or closes the row behind it. Everything moves in one loop. */
  function loop(t) {
    const dt = Math.min(.05, (t - before) / 1000 || .016); before = t;
    if (!pulling) at += (to - at) * (1 - Math.exp(-dt * 11));
    open += (wide - open) * (1 - Math.exp(-dt * 10));
    if (!pulling && Math.abs(to - at) < .002) at = to;
    if (Math.abs(wide - open) < .002) open = wide;
    draw();
    run = pulling || at !== to || open !== wide ? requestAnimationFrame(loop) : 0;
  }
  const go = () => { if (still) { at = to; open = wide; draw(); } else if (!run) { before = performance.now(); run = requestAnimationFrame(loop); } };
  const pull = () => { quiet(); room.classList.remove('two'); beside.setAttribute('aria-pressed', false); wide = 1; clearTimeout(rest); };
  const stop = (ms) => { clearTimeout(rest); rest = setTimeout(() => { wide = 0; go(); wake(Math.round(to)); }, still ? 0 : ms); go(); };
  const range = make(`<input type="range" min="0" max="${last}" step="0.001" aria-label="Go through time">`);
  if (time) {
    time.append(range); people.forEach((p) => (p.tabIndex = -1));
    range.oninput = () => { pull(); pulling = !still; at = to = +range.value; go(); };
    range.onchange = () => { pulling = false; to = near(); stop(350); };
    range.onkeydown = (e) => {
      const by = { ArrowLeft: -1, ArrowDown: -1, ArrowRight: 1, ArrowUp: 1, Home: -last, End: last }[e.key];
      if (!by) return;
      e.preventDefault(); pull(); to = Math.min(last, Math.max(0, Math.round(to) + by)); stop(700);
    };
  }
  beside.onclick = () => { quiet(); const two = room.classList.toggle('two'); beside.setAttribute('aria-pressed', two); if (two) wake(now); draw(); };

  // --- Saying something about it: a spot, and a sentence. It goes to whoever made that. ---
  const pin = $('.pin'), field = $('textarea', pin), shell = $('.shell', pin), veil = make('<div class="veil"></div>');
  let ring;
  function quiet() { ring?.remove(); veil.remove(); pin.hidden = true; shell.hidden = false; $$('.bubble, [role=status], .trouble', pin).forEach((el) => el.remove()); point.setAttribute('aria-pressed', false); }
  function tell(frame, x, y, spot, text = '') {
    ring?.remove(); $$('.bubble, [role=status]', pin).forEach((el) => el.remove()); shell.hidden = false; pin.hidden = false;
    pin.elements.to.value = frame.dataset.who; pin.elements.about.value = frame.dataset.about; pin.elements.spot.value = spot; field.value = text;
    const all = pin.parentElement.getBoundingClientRect(), up = y > all.height * .6;
    if (spot) { ring = make('<i class="ring"></i>'); Object.assign(ring.style, { left: `${x}px`, top: `${y}px` }); pin.before(ring); }
    Object.assign(pin.style, { left: `${Math.min(all.width - pin.offsetWidth - 8, Math.max(8, x - 28))}px`, top: up ? 'auto' : `${y + 32}px`, bottom: up ? `${all.height - y + 32}px` : 'auto' });
    field.focus(); field.setSelectionRange(text.length, text.length);
  }
  point.onclick = (e) => {
    if (point.getAttribute('aria-pressed') === 'true') return quiet();
    quiet(); point.setAttribute('aria-pressed', true);
    // Whoever has no pointer says it about the whole.
    if (!e.detail) { const r = room.getBoundingClientRect(); return tell(frames[near()], r.width / 2 - 150, r.height * .7, ''); }
    room.append(veil);
  };
  veil.onclick = (e) => {
    const all = pin.parentElement.getBoundingClientRect();
    const frame = frames.filter((f) => f.matches('.front, .two .now')).find((f) => { const r = f.getBoundingClientRect(); return e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom; });
    if (!frame) return quiet();
    const r = frame.getBoundingClientRect(), part = (n, of) => `${Math.round(100 * n / of)}%`;
    tell(frame, e.clientX - all.left, e.clientY - all.top, `${part(e.clientX - r.left, r.width)} from the left and ${part(e.clientY - r.top, r.height)} from the top of a window of ${Math.round(r.width)} by ${Math.round(r.height)}`);
  };
  take.onclick = () => { quiet(); const all = pin.parentElement.getBoundingClientRect(); tell(frames[near()], all.width, all.height - 72, '', 'Please make it the way it was then.'); };
  pin.addEventListener('sent', () => { shell.hidden = true; ring?.remove(); veil.remove(); point.setAttribute('aria-pressed', false); setTimeout(() => { if (shell.hidden) quiet(); }, 5000); });
  document.addEventListener('keydown', (e) => { if (e.key === 'Escape' && !pin.hidden || veil.isConnected && e.key === 'Escape') { quiet(); point.focus(); } });

  tools.hidden = false;
  draw();
}
