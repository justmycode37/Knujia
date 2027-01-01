// Coming in to a hub on the internet: with an invitation, with a passkey, and the line for a computer.
const hex = (data) => Array.from(new Uint8Array(data), (byte) => byte.toString(16).padStart(2, '0')).join('');
const bytes = (text) => Uint8Array.from(atob(text), (letter) => letter.charCodeAt());
const unhex = (text) => Uint8Array.from(text.match(/../g), (two) => parseInt(two, 16));

const told = (message, next) => Object.assign(Error(message), { told: true, next });

let isTold = false;   // whether we have asked the hub to let somebody in
// Who is asking says a cookie that no script can read.
async function door(what, body, headers) {
  // The end of the code wakes up a hub that sleeps, for somebody whom it doesn't know yet.
  const { invitation, code } = $('[data-invitation], [data-code]')?.dataset ?? {};
  const end = (invitation ?? code)?.split('_')[1];
  const wasTold = isTold;
  if (what === 'in') {
    isTold = true;
    // The same one until we have heard the answer, so that this browser is never let in twice.
    body = { ...body, mine: localStorage.mine ??= hex(crypto.getRandomValues(new Uint8Array(24))) };
  }
  const answer = await fetch(`/api/door/${what}`, { method: 'POST', body: JSON.stringify(body), headers: { ...(end && { 'knujia-wakes': end }), ...headers } });
  const said = await answer.json();
  // Our answer to the last try may have got lost, and then they are the one who has that name.
  const mine = ['name_taken', 'no_invitation'].includes(said.code) && wasTold ? ' If that was you a moment ago, take “I have been here before”.' : '';
  if (!answer.ok) throw told((said.message ?? 'That didn’t work. Try it again.') + mine, said.next);
  if (what === 'in') delete localStorage.mine;
  return said;
}

/** What a passkey has to sign. Browsers inside of other apps often have none. */
async function ask(body) {
  if (!window.PublicKeyCredential) throw told('This browser can’t use passkeys. Open the page in Safari, Chrome or Firefox.');
  return door('ask', body);
}

/** One touch, and this device has a passkey for `name`: for a new account with this invitation, or one more. */
async function made(name, invitation) {
  const { challenge, has } = await ask(invitation ? { name, invitation } : {});
  const { rawId, response } = await navigator.credentials.create({ publicKey: {
    challenge: bytes(challenge), rp: { name: 'Knujia' }, user: { id: new TextEncoder().encode(name), name, displayName: name },
    pubKeyCredParams: [-7, -8, -257].map((alg) => ({ type: 'public-key', alg })),
    authenticatorSelection: { residentKey: 'required', userVerification: 'required' },
    // Otherwise this device would put the new one in the place of the one it has.
    excludeCredentials: invitation ? [] : (has ?? []).map((id) => ({ type: 'public-key', id: unhex(id) })),
  } });
  return { challenge, made: { id: hex(rawId), key: hex(response.getPublicKey()), client: hex(response.clientDataJSON), auth: hex(response.getAuthenticatorData()) } };
}

/** One touch, and this device has signed it. */
async function signed(challenge) {
  const { rawId, response } = await navigator.credentials.get({ publicKey: { challenge: bytes(challenge), userVerification: 'required' } });
  return { id: hex(rawId), client: hex(response.clientDataJSON), auth: hex(response.authenticatorData), signature: hex(response.signature) };
}

/** The same, to show who is there. */
async function used() {
  const { challenge } = await ask({});
  return { challenge, used: await signed(challenge) };
}

/** Something that needs a touch. */
const deed = async (what, body) => door(what, body, await touch(`/api/door/${what}`, JSON.stringify(body)));

/** One touch for one request and nothing else: what is signed is made of all that it does. The headers for it. */
async function touch(address, body) {
  const { challenge: number } = await ask({});
  const hash = async (text) => hex(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text)));
  const { pathname, search } = new URL(address, location);
  const all = await hash([number, 'POST', pathname + search, await hash(body)].join('\n'));
  return { 'x-knujia-touch': JSON.stringify({ number, used: await signed(all) }) };
}

const comeIn = async (body) => location.replace((await door('in', body)).to);
const DOORS = {
  join: async ({ invitation }, form) => {
    const name = form.elements.name?.value.trim();
    await comeIn({ invitation, ...(name && { name, ...await made(name, invitation) }) });
  },
  use: async ({ invitation }) => comeIn({ invitation, ...await used() }),
  enter: ({ code }) => comeIn({ code }),
  out: async () => location.replace((await door('out', {})).to),
  // It counts in a day, or as soon as they agree to it with one that they had before. That is a click of its own:
  // Safari gives one touch for each.
  add: async ({ name }) => {
    await door('passkey', await made(name));
    location.reload();
  },
  agree: async ({ id }) => {
    await deed('agree', { id: Number(id) });
    location.reload();
  },
  // Nobody who only has this computer takes away what the person comes in with.
  shut: async ({ kind, id, agrees }) => {
    const { came } = await (agrees === undefined ? door : deed)('shut', { kind, id: Number(id) });
    // Whoever has come in by an invitation from there. Only the person knows whether it was theirs.
    location.replace(came.length ? `/account?came=${came.map((one) => one.id)}` : '/account');
  },
  // The one that is still open will do, unless they want another.
  invite: async ({ project, another }) => {
    const { link, until } = await door('invite', { project, open: another === undefined });
    const [form, shown] = $('.invite').children, copy = $('[data-copy]', shown);
    $('code', shown).textContent = link;
    $('[data-until]', shown).textContent = new Date(until).toLocaleDateString('en', { weekday: 'long', day: 'numeric', month: 'long' });
    [form.hidden, shown.hidden, copy.textContent] = [true, false, 'Copy'];
    copy.focus();
  },
};

const trouble = (e) => {
  const place = $('[data-trouble]');
  place.hidden = false;
  if (e.told) return say(place, e);
  place.textContent = {
    NotAllowedError: 'There was no touch in time, or this device has no passkey of yours.',
    InvalidStateError: 'This device has a passkey of yours already.',
  }[e.name] ?? 'That didn’t work. Try it again.';
};
document.addEventListener('submit', async (e) => {
  const go = DOORS[e.target.dataset.door];
  if (!go) return;
  e.preventDefault();
  $('[data-trouble]').hidden = true;
  e.submitter.disabled = true;
  await go(e.target.dataset, e.target).catch(trouble);
  e.submitter.disabled = false;
});

const line = $('.line[data-line]');
if (line) door('computer', { project: line.dataset.project }).then((said) => { $('code', line).textContent = said.line; goOn({ code: said.code }); }, trouble);
if ($('[data-waits]')) goOn({});

/** As soon as it has happened in the terminal. It asks for ten minutes, and seldom after the first: whoever asks too
 * often isn't let through any more, and a hub that is asked doesn't sleep. */
async function goOn(what) {
  for (let i = 0; i < 74; i++) {
    do await new Promise((done) => setTimeout(done, i < 20 ? 3000 : 10000)); while (document.hidden);
    const { to } = await door('came', what).catch(() => ({}));
    if (to) return location.replace(to);
  }
}
$('.begin details')?.addEventListener('toggle', ({ target }) => $('input', target).focus());
$('[data-copy]')?.addEventListener('click', async ({ target }) => {
  await navigator.clipboard.writeText($('.line code').textContent);
  target.textContent = 'Copied';
});

// The rules that somebody wants to have stand behind the #, which is never sent by itself.
const rules = $('[data-rules]');
async function ahead() {
  const answer = await fetch(rules.dataset.rules, { method: 'POST', body: new URLSearchParams({ set: decodeURIComponent(location.hash.slice(1)) }), headers: localStorage.knujia ? { authorization: `Bearer ${localStorage.knujia}` } : {} });
  if (!answer.ok) { const { message, next } = await answer.json(); throw told(message, next); }
  rules.innerHTML = await answer.text();
}
if (rules && location.hash) ahead().catch(trouble);
if (rules) addEventListener('hashchange', () => location.reload());

// --- From GitHub: whatever is still on its way is asked for again, and what somebody writes beside it stays ---
(async () => {
  for (let moves; (moves = document.querySelector('[data-moves]'));) {
    await new Promise((done) => setTimeout(done, document.hidden ? 5e3 : 700));
    const text = await fetch(location.href, { headers: { accept: 'text/html' } }).then((answer) => answer.text(), () => '');
    const now = new DOMParser().parseFromString(text, 'text/html').getElementById(moves.id);
    if (now && now.outerHTML !== moves.outerHTML) moves.replaceWith(now);
  }
})();
