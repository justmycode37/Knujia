// The stairs, the flags in the wind, and what happens when something works.
const pause = (ms) => new Promise((r) => setTimeout(r, still ? 0 : ms));
/** Calls `draw` with 0 to 1 for a while. */
const during = (ms, draw) => new Promise((done) => {
  if (still) return done(draw(1));
  const start = performance.now(), step = (t) => { const k = Math.min(1, Math.max(0, (t - start) / ms)); draw(k); k < 1 ? requestAnimationFrame(step) : done(); };
  requestAnimationFrame(step);
});
/** Arrives with a little too much, and settles. */
const settle = (k) => (k === 1 ? 1 : 1 - Math.exp(-5.5 * k) * Math.cos(9 * k) );

// --- One shape. Its corners are softer than a circle: they begin early and bend late. ---
function soft(points, r) {
  const p = points.filter(([x, y], i) => { const [u, v] = points.at(i - 1); return Math.abs(x - u) + Math.abs(y - v) > .1; });
  const f = (n) => n.toFixed(2);
  return p.map(([x, y], i) => {
    const [a, b] = [p.at(i - 1), p[(i + 1) % p.length]], la = Math.hypot(a[0] - x, a[1] - y), lb = Math.hypot(b[0] - x, b[1] - y), d = Math.min(1.25 * r, la / 2, lb / 2);
    const at = ([u, v], l, k) => `${f(x + ((u - x) / l) * d * k)} ${f(y + ((v - y) / l) * d * k)}`;
    return `${i ? 'L' : 'M'}${at(a, la, 1)}C${at(a, la, .36)} ${at(b, lb, .36)} ${at(b, lb, 1)}`;
  }).join('') + 'Z';
}
/** Draws a staircase. `el.grown` is how far each solid step has risen, from 0 to 1. */
function draw(el) {
  const list = $('ol', el), H = list.clientHeight, top = list.offsetTop, items = [...list.children], done = items.filter((li) => li.matches('.done, .failed'));
  if (!H) return;
  const r = Math.min(26, 6 + H * .052, 4 + list.clientWidth * .03);
  const shape = (some, tall) => {
    if (!some.length) return '';
    const x0 = list.getBoundingClientRect().left, left = (li) => li.getBoundingClientRect().left - x0, right = (li) => li.getBoundingClientRect().right - x0, steps = some.flatMap((li) => { const y = top + H - tall(li); return [[left(li), y], [right(li), y]]; });
    // Two steps of the same height are one
    const line = steps.filter(([, y], i) => !(steps[i - 1]?.[1] === y && steps[i + 1]?.[1] === y));
    return soft([[left(some[0]), top + H], ...line, [right(some.at(-1)), top + H]], r);
  };
  const solid = shape(done.filter((li) => (li.grown ?? 1) > .004), (li) => li.offsetHeight * (li.dataset.in ?? 1) * (li.grown ?? 1));
  $('.pale', el).setAttribute('d', shape(items, (li) => li.offsetHeight));
  $('.solid', el).setAttribute('d', solid); $('.his', el).setAttribute('d', el.his ? solid : '');
}
const sizes = new ResizeObserver((list) => list.forEach(({ target }) => draw(target)));
live((part) => $$('.stairs', part).forEach((el) => { draw(el); sizes.observe(el); }));

/** A step rises out of the ground. */
const rise = (li, ms = 900) => during(ms, (k) => { li.grown = settle(k); draw(li.closest('.stairs')); });

// --- A character jumps from where another step is to where it stands. It hops by itself; this carries it along. ---
const foot = (li) => { const r = li.getBoundingClientRect(), hole = +(li.dataset.in ?? 1); return [r.x + r.width / 2, r.bottom - r.height * hole]; };
function carry(mark, points) {
  if (still) return;
  const n = 16, high = mark.offsetHeight * .45, home = points.at(-1), long = 500;
  return points.slice(1).reduce(async (before, to, i) => {
    await before;
    const [fx, fy] = points[i], [dx, dy] = [to[0] - fx, to[1] - fy];
    Marks.act(mark, 'hop');
    // Down to duck, then through the air: across evenly, up and down like anything thrown
    const frames = Array.from({ length: n + 1 }, (_, j) => { const t = Math.max(0, (j / n - .24) / .76), x = fx + dx * t, y = fy + dy * t - 4 * (high + Math.abs(dy) * .15) * t * (1 - t); return { translate: `${x - home[0]}px ${y - home[1]}px` }; });
    await mark.animate(frames, { duration: long, fill: 'both' }).finished.then((a) => (i === points.length - 2 ? a.cancel() : 0));
  }, Promise.resolve());
}

// --- Flags: the wind comes and goes, reaching one makes a lot of it, and where nobody is at work there is none. ---
let flags = [];
function cloth({ gust, lift, hoist, beat }, t) {
  const wind = (.75 + .35 * Math.sin(t * .37 + beat) * Math.sin(t * .23)) * lift + gust, fast = 3.2 + gust * .9, n = 12, top = [], under = [];
  for (let i = 0; i <= n; i++) {
    const u = i / n, wave = Math.sin(u * 4.6 - t * fast + beat) * 2.6 * Math.min(2, wind) * u ** .7, hang = (1 - lift) * u;
    const x = 9 + u * (31 - 17 * (1 - lift)), y = 8 + (1 - hoist) * 68 + wave + hang * 26;
    top.push(`${x.toFixed(1)} ${y.toFixed(1)}`); under.unshift(`${(x - hang * 5).toFixed(1)} ${(y + 24 - 2 * u + Math.sin(u * 4.6 - t * fast + beat - .5) * .6 * wind * u).toFixed(1)}`);
  }
  return `M${top.join('L')}L${under.join('L')}Z`;
}
const wave = (t) => flags.forEach((f) => { if (!f.seen) return; f.cloth.setAttribute('d', cloth(f, t)); f.gust *= .965; });
const seen = new IntersectionObserver((list) => list.forEach((e) => { const f = flags.find((f) => f.el === e.target); if (f) f.seen = e.isIntersecting; }));
live((part) => {
  flags = flags.filter((f) => f.el.isConnected).concat($$('.flag', part).map((el) => ({ el, cloth: $('.cloth', el), gust: 0, lift: el.closest('.rests') ? 0 : 1, hoist: 1, seen: true, beat: Math.random() * 9 })));
  flags.forEach((f) => seen.observe(f.el));
  if (still) wave(1.4);
});
if (!still) {
  let last = 0;
  const loop = (ms) => { requestAnimationFrame(loop); if (ms - last < 24) return; last = ms; wave(ms / 1000); };
  requestAnimationFrame(loop);
}

// --- One wish: every step tells its part. What there was no room for on the step stands below, before its sentence. ---
live((part) => {
  const one = $('.one', part);
  if (!one) return;
  const told = $('.told', one), usual = $('span', told).textContent, rest = $('.here:has(.main) > :is(a, button)', one);
  const tell = (b) => {
    const say = b?.dataset.say ?? usual;
    $('b', told).textContent = b && !$('b', b)?.offsetWidth ? b.dataset.text : '';
    if ($('span', told).textContent === say) return;
    $('span', told).textContent = say;
    if (!still) told.animate([{ opacity: 0, filter: 'blur(4px)' }, {}], { duration: 220, easing: 'ease-out' });
    const m = $('.mark', b?.parentElement ?? told); if (m && b !== rest) Marks.act(m, 'hop');
  };
  $$('li > :is(a, button)', one).forEach((b) => { b.onpointerenter = b.onfocus = () => tell(b); if (b.matches('button')) b.onclick = () => tell(b); });
  one.addEventListener('pointerleave', (e) => e.pointerType === 'mouse' && tell(rest));
  tell(rest);
  // What is new plays once, on this computer
  const { play, new: id } = one.dataset, key = `seen ${location.pathname}`;
  if (!play || +localStorage[key] >= +id) return;
  localStorage[key] = id;
  if (play === 'reached') reached($('.stairs', one)); else news($('.stairs', one));
});

// --- What the picture does once, when he comes to see it ---
/** His blue runs from the flag through everything they built, and back into the flag. */
async function wash(el) {
  const his = $('.his', el), pole = $('.flag', el).getBoundingClientRect(), box = el.getBoundingClientRect();
  if (still || el.his) return;
  const [x, y] = [pole.x + pole.width * .15 - box.x, pole.bottom - box.y], far = Math.hypot(box.width, box.height) * 1.05;
  const circle = (r) => (his.style.clipPath = `circle(${r.toFixed(1)}px at ${x.toFixed(1)}px ${y.toFixed(1)}px)`);
  circle(0); el.his = true; draw(el);
  await during(1100, (k) => circle(far * (1 - (1 - k) ** 2.4)));
  await pause(500);
  await during(900, (k) => circle(far * (1 - k ** 2.2)));
  el.his = false; draw(el);
}
async function reached(el) {
  const items = $$('li', el), last = items.at(-1), before = items.at(-2), f = flags.find((x) => el.contains(x.el)), told = $('.told', el.closest('.one')), label = $('b', last);
  const hero = $('.mark', last), others = [...el.querySelectorAll('li:not(.failed) .mark')].filter((m) => m !== hero);
  if (still) { others.forEach((m) => $('.on', last).prepend(m)); hero.dataset.state = 'landed'; return; }
  told.style.visibility = 'hidden'; label.style.opacity = 0; last.grown = 0; draw(el);
  hero.dataset.state = 'writing';
  hero.style.translate = foot(before).map((v, i) => `${v - foot(last)[i] - (i ? 0 : hero.getBoundingClientRect().x + hero.offsetWidth / 2 - foot(last)[0])}px`).join(' ');
  await pause(1100);
  // The last step comes up out of the pale one, and it jumps
  const up = rise(last, 1000);
  await pause(260);
  const end = [hero.offsetLeft + hero.offsetWidth / 2 + last.getBoundingClientRect().x, foot(last)[1]];
  hero.style.translate = '';
  await carry(hero, [foot(before), end]);
  hero.dataset.state = 'landed'; f.gust = 3.2;
  wash(el);
  // Whoever helped comes along, step by step
  const on = $('.on', last), narrow = last.clientWidth < 150;
  await Promise.all(others.reverse().map(async (m, i) => {
    await pause(150 + i * 220);
    if (narrow) { for (let n = 0; n < 3; n++) { await Marks.act(m, 'hop'); } return; }
    const from = items.indexOf(m.closest('li')), way = items.slice(from).filter((li) => !li.classList.contains('failed')).map(foot);
    on.prepend(m);
    const r = m.getBoundingClientRect(), x = r.x + r.width / 2;
    await carry(m, [...way.slice(0, -1), [x, foot(last)[1]]]);
    f.gust = Math.max(f.gust, 1.6);
  }));
  label.style.opacity = ''; told.style.visibility = ''; told.animate([{ opacity: 0, filter: 'blur(6px)' }, {}], 400);
  for (let n = 0; n < 2; n++) for (const m of on.querySelectorAll('.mark')) { Marks.act(m, 'hop'); await pause(130); }
  await up;
}
/** Something works since he was last here: its step rises, and whoever made it moves on. */
async function news(el) {
  const items = $$('li', el), step = items.findLast((li) => li.classList.contains('done')), who = $('.mark.main', el);
  if (still || !step || !who) return;
  const at = who.closest('li'), from = items[items.indexOf(at) - 1], mine = at === step;
  if (!from) return;
  const home = [who.getBoundingClientRect().x + who.offsetWidth / 2, foot(at)[1]], start = [foot(from)[0], foot(from)[1]];
  const label = mine && $('b', step); if (label) label.style.opacity = 0;
  step.grown = 0; draw(el); who.style.translate = `${start[0] - home[0]}px ${mine ? start[1] - home[1] : foot(from)[1] - home[1]}px`;
  await pause(500);
  const up = rise(step);
  await pause(mine ? 240 : 620);
  who.style.translate = '';
  await carry(who, [start, home]); if (label) label.style.opacity = ''; await up;
}
// --- From the list into one of them, the picture grows ---
document.addEventListener('click', (e) => { const a = e.target.closest('.goal'); if (a) { $$('.goals .stairs').forEach((s) => (s.style.viewTransitionName = '')); $('.stairs', a).style.viewTransitionName = 'stairs'; } });

// --- No wish yet: the flag comes out of the ground while they write, letter by letter ---
if ($('.none')) {
  const f = flags[0];
  let want = 0;
  f.hoist = 0; if (still) wave(1.4);
  box.addEventListener('input', () => { want = box.value ? 1 - .93 ** box.value.length : 0; const from = f.hoist, to = want; during(260, (k) => { if (want === to) f.hoist = from + (to - from) * k; if (still) wave(1.4); }); });
}
