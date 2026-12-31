// The threads of the team: from behind every character down into one line, the product.
{
const svg = make('<svg class="threads" aria-hidden="true"><defs><linearGradient id="made" gradientUnits="userSpaceOnUse"/></defs><g></g><path class="product" fill="url(#made)"/><g></g></svg>');
if (!still) svg.classList.add('fresh-in');
const NS = svg.namespaceURI, [threads, arrivals] = $$(':scope > g', svg), product = $('.product', svg), made = $('#made', svg);
let flow, rows;

/** Everybody who lets a thread down, as the page says it. */
const strands = () => $$('[data-strand]', rows).map((li) => {
  const before = li.matches('.beside.left') && li.previousElementSibling;
  return { id: li.dataset.who, li, colour: li.style.getPropertyValue('--agent'), tries: +li.dataset.tries || 0, tested: 'tested' in li.dataset, beside: before && before.matches('[data-strand]') ? before.dataset.who : undefined };
});
const better = () => $('.shore', rows).dataset.better.split(' ').filter(Boolean);
/** How thick the product is: it grows with everything that got better. */
const thick = () => parseFloat($('.shore', rows).style.getPropertyValue('--thick'));

const { min, max, hypot, cos, sin, PI } = Math;
const mix = (a, b, t) => a + (b - a) * t;
const ease = (t) => (t <= 0 ? 0 : t >= 1 ? 1 : t * t * (3 - 2 * t));
const line = (points) => `M${points.map(([x, y]) => `${x.toFixed(2)} ${y.toFixed(2)}`).join('L')}`;
const normal = (points, i) => { const [a, b] = [points[max(0, i - 1)], points[min(points.length - 1, i + 1)]], l = hypot(b[0] - a[0], b[1] - a[1]) || 1; return [-(b[1] - a[1]) / l, (b[0] - a[0]) / l]; };
/** A shape along the points, as wide as `wide` says at each part (0 to 1) of the way. */
const stem = (points, wide) => {
  const there = [], back = [];
  points.forEach((p, i) => { const [nx, ny] = normal(points, i), w = wide(i / (points.length - 1)) / 2; there.push([p[0] + nx * w, p[1] + ny * w]); back.unshift([p[0] - nx * w, p[1] - ny * w]); });
  return `${line(there)}L${line(back).slice(1)}Z`;
};
/** Starting over: the thread makes a small loop and goes on. It turns back while it still moves, like a pen. */
const loop = (points, at, size) => {
  const seg = points.slice(1).map((p, i) => hypot(p[0] - points[i][0], p[1] - points[i][1])), half = size * 1.45;
  let way = 0; const far = [0, ...seg.map((l) => (way += l))], mid = way * at;
  const spot = (d) => { const i = max(1, far.findIndex((f) => f >= d)), t = (d - far[i - 1]) / (seg[i - 1] || 1); return [mix(points[i - 1][0], points[i][0], t), mix(points[i - 1][1], points[i][1], t)]; };
  const [p, q] = [spot(mid - 2), spot(mid + 2)], l = hypot(q[0] - p[0], q[1] - p[1]), [tx, ty] = [(q[0] - p[0]) / l, (q[1] - p[1]) / l];
  const turn = Array.from({ length: 41 }, (_, k) => { const a = (k / 20 - 1) * PI, [x, y] = spot(mid + a / PI * half), on = -size * sin(a), off = size * (1 + cos(a)); return [x + tx * on + ty * off, y + ty * on - tx * off]; });
  return [...points.filter((_, i) => far[i] < mid - half), ...turn, ...points.filter((_, i) => far[i] > mid + half)];
};
/** One element per key, so that what is still there moves instead of being made again. */
const keep = (layer, items) => {
  const have = new Map([...layer.children].map((el) => [el.dataset.key, el]));
  for (const [key, el] of have) if (!items.some((o) => o.id === key)) el.remove();
  return items.map((o) => {
    let el = have.get(o.id);
    if (!el) {
      el = document.createElementNS(NS, 'g'); el.dataset.key = o.id; el.style.setProperty('--agent', o.colour);
      const id = `${layer === threads ? 't' : 'a'}-${o.id}`;
      el.innerHTML = `<linearGradient id="${id}" gradientUnits="userSpaceOnUse"><stop stop-color="var(--agent)"/><stop offset="1" stop-color="var(--agent)"/></linearGradient><path fill="url(#${id})"/>`;
      layer.append(el);
    }
    return el;
  });
};
const along = (paint, [x1, y1], [x2, y2]) => Object.entries({ x1, y1, x2, y2 }).forEach(([k, v]) => paint.setAttribute(k, v.toFixed(1)));

/** How far a body is away from the edge of its box, straight below or left of its middle: that is where its thread begins. */
const edges = new Map();
function edge(mark, left) {
  const key = `${mark.dataset.n} ${left}`, body = mark.querySelector('.body');
  if (!edges.has(key) && body) {
    const inside = (d) => body.isPointInFill(new DOMPoint(left ? d : 12, left ? 12 : 24 - d));
    let d = 0;
    while (d < 12 && !inside(d)) d += .25;
    const sink = left ? 0 : parseFloat(mark.style.getPropertyValue('--sink')) * 24 || 0;
    edges.set(key, (d - sink) / 24);
  }
  return edges.get(key) ?? .1;
}
let ways = new Map(), width = 0;
function draw() {
  const frame = flow.getBoundingClientRect(), list = rows.querySelector('.team'), narrow = !!list && getComputedStyle(list).display === 'grid';
  const box = (el) => { const r = el.getBoundingClientRect(); return { x: r.left - frame.left + r.width / 2, y: r.top - frame.top + r.height / 2, h: r.height, bottom: r.bottom - frame.top }; };
  const T = box(rows.querySelector('.shore')).bottom, begin = -frame.left, end = document.documentElement.clientWidth - frame.left;
  svg.setAttribute('viewBox', `0 0 ${frame.width} ${frame.height}`);
  width = width && !still ? width + (thick() - width) * .08 : thick();
  // Wide, the product lies below them and flows to the right. Narrow, it flows down beside them. `u` runs along it, `v` away from it.
  const EDGE = 12, at = narrow ? (u, v) => [EDGE + v, u] : (u, v) => [u, T - v];

  // Where everyone lets its thread down: from behind its body
  const spot = new Map();
  for (const p of strands()) {
    const { li } = p, group = li.closest('.group'), from = (narrow && group || li).querySelector('.mark'), m = box(from);
    const y = group && !narrow ? box(group).bottom + 2 : m.bottom - edge(from, false) * m.h - 3;
    spot.set(p.id, { ...p, group, u: narrow ? m.y : m.x, v: narrow ? m.x - m.h / 2 + edge(from, true) * m.h + 3 - EDGE : T - y });
  }
  const busy_ = [...spot.values()];
  ways = new Map();
  const bundles = Map.groupBy(busy_, (p) => p.group ?? p.beside ?? p.id);
  for (const them of bundles.values()) {
    const u0 = them.reduce((s, p) => s + p.u, 0) / them.length, v0 = them.reduce((s, p) => s + p.v, 0) / them.length;
    const far = min(narrow ? 70 : max(120, v0 * .8), (narrow ? T - 20 : end) - u0);
    const twined = them.length === 2 && !them[0].group;
    them.forEach((p, i) => {
      const lane = narrow ? i * min(3, 22 / them.length) : (i - (them.length - 1) / 2) * min(4, 26 / them.length), away = p.u - u0;
      const middle = [], side = [];
      for (let k = 0; k <= 72; k++) {
        const t = k / 72, q = 1 - t;
        middle.push([u0 * (q * q * q + 3 * q * q * t) + (u0 + far * .3) * 3 * q * t * t + (u0 + far) * t * t * t, v0 * q * q * q + v0 * .4 * 3 * q * q * t]);
        const twist = (narrow ? 4 : 8) * (i ? 1 : -1) * cos((narrow ? 2 : 4) * PI * max(0, t - .36) / .64) * (1 - ease((t - .85) / .15));
        side.push(mix(away, twined ? twist : lane * (1 - ease((t - .7) / .3)), ease(t / (twined ? .4 : .55))));
      }
      let way = middle.map(([u, v], k) => { const [nu, nv] = normal(middle, k); return at(u + side[k] * Math.abs(nu), v + side[k] * Math.abs(nv)); });
      for (let n = min(3, p.tries ?? 0); n && !p.group && !narrow; n--) way = loop(way, .12 + n * .1, 17);
      ways.set(p.id, way);
    });
  }
  keep(threads, busy_).forEach((g, i) => {
    const p = busy_[i], way = ways.get(p.id), full = p.group ? 1.75 : 5;
    along(g.children[0], way[0], narrow ? [way.at(-1)[0], way[0][1]] : [way[0][0], way.at(-1)[1]]);
    g.children[0].children[1].setAttribute('stop-color', p.tested ? 'var(--agent)' : 'color-mix(in srgb, var(--agent) 42%, var(--canvas))');
    g.children[1].setAttribute('d', stem(way, (t) => mix(full, p.tested || p.group ? full : 2, t)));
  });

  // The product: thin where the night began, thicker with everything that came in
  const first = min(...busy_.map((p) => p.u), T), course = [];
  if (narrow) {
    for (let y = first - 40; y < T - 24; y += 6) course.push([EDGE, y]);
    for (let a = 0; a <= 12; a++) course.push([EDGE + 24 - 24 * cos(a / 12 * PI / 2), T - 24 + 24 * sin(a / 12 * PI / 2)]);
    for (let x = EDGE + 30; x < end; x += 6) course.push([x, T]);
  } else for (let x = begin; x < end; x += 8) course.push([x, T]);
  course.push([end, T]);
  const wide = (t) => mix(2, width, ease(t / .6));
  if (!narrow) course.forEach((p, i) => { p[1] += wide(i / (course.length - 1)) / 2; });   // level above, so that they stand on it
  product.setAttribute('d', stem(course, wide));
  // A breath of everyone who brought something, and then it is one
  along(made, course[0], narrow ? [EDGE, T] : [end, T]);
  const came = better(), n = came.length;
  made.innerHTML = `<stop stop-color="var(--line)" stop-opacity="0"/>${came.map((colour, i) => `<stop offset="${(.02 + .36 * (i + .5) / n).toFixed(3)}" stop-color="color-mix(in oklch, ${colour} 65%, var(--line))"/>`).join('')}<stop offset="${n ? .5 : .3}" stop-color="var(--line)"/>`;
}

/** It is done: the thread lets go of its character and runs into the product. */
function flowIn(id) {
  const way = ways.get(id), g = threads.querySelector(`[data-key="${CSS.escape(id)}"]`)?.cloneNode(true), began = performance.now();
  if (!way || !g) return;
  arrivals.append(g); g.dataset.key = `in-${id}`;
  const step = () => {
    const t = (performance.now() - began) / 1100, rest = way.slice(Math.floor(ease(t) * way.length));
    if (t >= 1 || rest.length < 3) return g.remove();
    g.children[1].setAttribute('d', stem(rest, () => 5));
    requestAnimationFrame(step);
  };
  step();
}

// ---------- Something changed ----------
const follow = (ms) => { const until = performance.now() + ms; const step = () => { draw(); if (performance.now() < until) requestAnimationFrame(step); }; step(); };
const places = () => new Map([...rows.querySelectorAll('[data-who]')].map((el) => { const r = el.querySelector('.mark').getBoundingClientRect(); return [el.dataset.who, [r.left + r.width / 2, r.bottom]]; }));
/** Everyone walks to their new place, and the threads stay fastened to them. */
moves.team = () => {
  const was = places(), before = strands().map((p) => p.id), came = $('.shore', rows).dataset.better;
  return () => {
    const now = strands().map((p) => p.id);
    if (still) return draw();
    if ($('.shore', rows).dataset.better !== came) before.filter((id) => !now.includes(id)).forEach(flowIn);
    for (const el of $$('[data-who]', rows)) {
      const from = was.get(el.dataset.who), m = $('.mark', el), r = m.getBoundingClientRect();
      if (!from) { Marks.act(m, 'arrive'); continue; }
      const [x, y] = [from[0] - r.left - r.width / 2, from[1] - r.bottom];
      if (hypot(x, y) > 1) el.animate([{ translate: `${x}px ${y}px` }, { translate: '0 0' }], { duration: 900, easing: 'cubic-bezier(.4, 0, .1, 1)' });
    }
    follow(1400);
  };
};

// ---------- Talking to one of them ----------
document.addEventListener('toggle', (e) => {
  if (!e.target.matches('.with')) return;
  const { who } = e.target.parentElement.dataset, open = e.newState === 'open';
  flow.classList.toggle('talking', open);
  $$('g', threads).forEach((g) => g.classList.toggle('its', open && g.dataset.key === who));
}, true);
// Left and right go from one to the next
document.addEventListener('keydown', (e) => {
  const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key], all = $$('.words [popovertarget], .newcomers button');
  const next = step && all.includes(e.target) && all[all.indexOf(e.target) + step];
  if (next) { e.preventDefault(); next.focus(); }
});

const size = new ResizeObserver(() => draw());
live((part) => {
  flow = $('.weave', part) ?? flow; rows = $('.words', flow);
  if (flow.contains(svg)) return;
  flow.prepend(svg); size.disconnect(); size.observe(flow); draw();
});
}
