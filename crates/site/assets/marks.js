/* The characters come to life. marks.rs draws the same faces and the same eyes, and says what the numbers are. */
(() => {
const { abs, min, max, random, hypot } = Math, f = (n) => n.toFixed(2);
const OPEN = { x: 0, y: 0, dx: 0, dy: 1.6, left: 0, right: 1.95, width: 1.95, lid: 0, squash: 0, turn: 0, size: 1 };
const FACES = {
	writing: { x: .8, y: .6, dy: 1.45, right: 1.8 },
	reading: { x: -.8, y: .1, dy: 1.25, right: 1.65 },
	waiting: { dy: 1.8, right: 2.15, width: 2.15 },
	landed: { y: -.1, dx: -1.2, dy: 0, left: 1.5, right: 1.5, width: 1.85 },
	asleep: { y: .7, dx: -1.1, dy: 0, right: 0, width: 1.75 },
	stuck: { x: -.3, y: .7, dy: 1.45, left: 1.8, right: 1.8, squash: .1 },
};
FACES.gone = FACES.asleep;
const face = (state) => ({ ...OPEN, ...FACES[state] });
const eyes = ([ex, ey, gap], { x, y, dx, dy, left, right, width, lid }) => [[-1, left], [1, right]].map(([side, tip]) => {
	const k = 1 + side * x * .12, out = tip / 2 / hypot(dx, dy), px = dy * out, py = -dx * out;
	return {
		d: `M${f(px - dx)} ${f(py - dy)}L${f(-px)} ${f(-py)}L${f(px + dx)} ${f(py + dy)}`, 'stroke-width': f(width),
		transform: `translate(${f(ex + (x * .55 + side) * gap)} ${f(ey + y * 1.6)})scale(${f(side * k)} ${f(k - lid * .75)})`,
	};
});
const SPRINGS = { lid: [1800, 70], squash: [330, 14], turn: [110, 11] }, EYE = [600, 40];
const marks = new WeakMap(), awake = new Set(), before = {};
const any = (a, b) => a + random() * (b - a), often = (p) => random() < p;
const aim = (m, ...at) => { m.want = at; [m.to.x, m.to.y] = m.glance || at; };
const wear = (m, state, at) => { m.to = face(state); aim(m, ...at ?? [m.to.x, m.to.y]); };
function* blinking(m) { for (;;) { yield often(.2) ? .16 : any(1, 7); m.to.lid = +(m.to.dy > 1); yield .08; m.to.lid = 0; } }
function* looking(m, far) {
	for (const [x, y] = m.want; ;) { yield any(.8, 3); aim(m, x + any(-far, far), y + any(-far, far)); }
}
function* along(m, from, lines) {
	for (;;) for (const y of lines) {
		for (let x = from; x < 1; x += any(.2, .5)) { aim(m, x, y); yield any(.16, .5); }
		m.v.turn -= 14;
		if (often(.2)) { aim(m, any(-.5, .5), -.8); yield any(.7, 1.5); }
	}
}
const LIFE = {
	writing: (m) => along(m, .1, [.65]),
	reading: (m) => along(m, -.95, [-.35, .1, .55]),
	*waiting(m) { for (;;) { yield any(1.5, 4); m.to.turn = m.to.turn ? 0 : often(.5) ? -7 : 7; } },
	*landed(m) { for (;;) { yield any(3.5, 7); wear(m, 'writing', [0, 1]); yield 1.2; wear(m, 'landed'); m.v.squash = 2; } },
};
const ACTS = {
	*hop(m) { m.to.squash = .17; yield .12; m.to.squash = 0; m.rise = 50; yield .75; },
	*arrive(m) { m.at.size = .3; m.up = 15; yield .5; aim(m, 0, 0); yield .9; },
	*leave(m) { aim(m, 0, 0); yield .8; m.to.squash = .2; yield .12; m.rise = 50; m.to.size = 0; yield .4; },
};
const act = (el, name) => new Promise((done) => {
	meet();
	const m = marks.get(el);
	if (!awake.has(m)) return done();
	m.act?.done(); m.act = { go: ACTS[name](m), at: 0, done }; run();
});
const LOOKS = { left: [-1, .1], right: [1, .1] };
const sleeps = (state) => FACES[state] === FACES.gone;
function be(m) {
	const { el, state: was } = m, state = before[m.key] = m.state = el.dataset.state, to = LOOKS[el.closest('[data-look]')?.dataset.look];
	wear(m, state, to);
	if (calm) return m.at = m.to, paint(m);
	m.life = m.big && !sleeps(state) && { go: !to && LIFE[state]?.(m) || looking(m, to || state === 'stuck' ? .15 : .7), at: 0 };
	if (state !== was) {
		if (state === 'landed' && !m.act && (m.big || was)) act(el, 'hop');
		if (state === 'stuck') m.v.turn = 260;
		if (sleeps(was)) m.v.squash = -4;
	}
	m.moves = true; run();
}
function step(m, dt) {
	m.moves = m.up || m.rise;
	for (const k in OPEN) {
		const [stiff, damp] = SPRINGS[k] ?? EYE, far = m.to[k] - m.at[k];
		m.v[k] = (m.v[k] || 0) * (1 - damp * dt) + far * stiff * dt; m.at[k] += m.v[k] * dt;
		m.moves ||= abs(m.v[k]) > .02 || abs(far) > .004;
	}
	if (!m.up && !m.rise) return;
	m.rise -= 260 * dt; m.up += m.rise * dt;
	if (m.up <= 0) { m.v.squash -= m.rise * .08; m.up = m.rise = 0; }
}
function paint({ at, up, rise, face, svg, both, drawn }) {
	const s = at.squash - abs(rise) * .0024;
	const body = `translateY(${f(-up / 24)}em)rotate(${f(at.turn + at.x * 1.5)}deg)scale(${f(at.size * (1 + s * .8))},${f(at.size * (1 - s))})`;
	if (drawn.body !== body) svg.style.transform = drawn.body = body;
	eyes(face, at).forEach((now, i) => { for (const k in now) if (drawn[k + i] !== now[k]) both[i].setAttribute(k, drawn[k + i] = now[k]); });
}
let frame = 0, timer = 0, last = 0;
const run = () => { clearTimeout(timer); frame ||= requestAnimationFrame(tick); };
function tick(now) {
	const dt = min(.03, (now - last) / 1000);
	let next = Infinity;
	last = now; frame = 0;
	for (const m of awake) {
		if (m.until < now) { m.until = NaN; m.glance = 0; aim(m, ...m.want); m.moves = true; }
		for (const p of [m.blink, m.act || m.life]) {
			if (!p) continue;
			if (p.at <= now) {
				const { value, done } = p.go.next();
				p.at = now + value * 1000; m.moves = true;
				if (done) { m.act = null; p.done(); be(m); }
			}
			next = min(next, p.at || now, m.until || Infinity);
		}
		if (!m.moves) continue;
		step(m, dt / 2); step(m, dt / 2); paint(m); next = 0;
	}
	if (!next) run(); else if (next < Infinity) timer = setTimeout(run, next - now);
}
globalThis.Marks = { act };
const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
const sight = new IntersectionObserver((list) => {
	for (const { target: el, isIntersecting } of list) {
		const m = marks.get(el);
		if (!isIntersecting) { awake.delete(m); continue; }
		awake.add(m); m.big = el.clientWidth >= 40; be(m);
	}
});
function meet() {
	for (const el of document.querySelectorAll('.mark')) {
		const svg = el.querySelector('svg'), key = el.dataset.n + el.className, state = before[key] ?? el.dataset.state;
		if (!svg || marks.has(el)) continue;
		const m = { el, svg, key, state: before[key], at: face(state), to: face(state), v: {}, drawn: {}, up: 0, rise: 0, face: svg.dataset.face.split(' ').map(Number), both: svg.querySelectorAll('.eye') };
		m.blink = { go: blinking(m), at: 0 };
		marks.set(el, m);
		if (calm) be(m); else { awake.add(m); sight.observe(el); }
	}
}
meet();
new MutationObserver((list) => {
	meet();
	for (const { attributeName, target } of list) if (attributeName && marks.has(target)) be(marks.get(target));
})
	.observe(document.body, { childList: true, subtree: true, attributeFilter: ['data-state'] });
addEventListener('pointermove', (e) => {
	for (const m of awake) if (m.big && !m.act && !sleeps(m.state)) {
		const r = m.el.getBoundingClientRect(), x = (e.x - r.x) / r.width - .5, y = (e.y - r.y) / r.width - .5, d = max(1, Math.hypot(x, y)), near = d < 1.7;
		if (near && (m.state === 'waiting' || !m.near)) m.until = e.timeStamp + 1300;
		m.near = near;
		if (m.until) { m.glance = [x / d, y / d]; aim(m, ...m.want); m.moves = true; }
	}
	run();
});
})();