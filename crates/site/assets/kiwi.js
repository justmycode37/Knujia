// Asking Kiwi. The talk lies in this page and nowhere else, and is gone with it.
const talk = [];
/** What Kiwi does is in their face. */
const look = (state) => { const face = $('#hello .mark'); if (face) face.dataset.state = state; };
const field = $('.ask textarea');
field?.addEventListener('keydown', (e) => {
  // On a phone Enter is a new line, because there is a button right beside it.
  if (e.key !== 'Enter' || e.shiftKey || e.isComposing || !matchMedia('(hover: hover)').matches) return;
  e.preventDefault();
  if (field.value.trim() && !e.repeat) field.form.requestSubmit();
});
field?.form.addEventListener('submit', async (e) => {
  e.preventDefault(); e.stopPropagation();
  const form = field.form, asked = field.value.trim();
  if (!asked || form.isUnderWay) return;
  form.isUnderWay = true;
  $('.trouble', form)?.remove();
  look('reading');
  const trouble = make('<p class="trouble" role="alert">That didn’t arrive. Try it again.</p>');
  let shown, end;
  try {
    const answer = await fetch(form.action, { method: 'POST', body: new URLSearchParams({ talk: JSON.stringify([...talk.slice(-38), ['user', asked]]) }), headers: localStorage.knujia ? { authorization: `Bearer ${localStorage.knujia}` } : {} });
    if (answer.status === 401) trouble.innerHTML = '<a href="/in">Sign in</a> again, then try it.';
    else if (!answer.ok) await answer.json().then((said) => say(trouble, { message: [said.message, ...said.next ?? []].join(' ') }), () => {});
    else {
      const from = answer.body.pipeThrough(new TextDecoderStream()).getReader();
      for (let rest = '', part; !(part = await from.read()).done;) {
        const lines = (rest + part.value).split('\n');
        rest = lines.pop();
        for (const line of lines) {
          end = JSON.parse(line);
          if (!shown) {
            shown = make('<article aria-live="polite" aria-busy="true"><p class="question"></p><div class="document"></div></article>');
            shown.firstChild.textContent = asked;
            $('.answers').prepend(shown);
            // Whoever goes on writing meanwhile keeps that.
            field.value = field.value.trimStart().startsWith(asked) ? field.value.trimStart().slice(asked.length).trimStart() : field.value;
            look('writing');
          }
          // It has been made harmless by the hub, as every message in a chat.
          shown.lastChild.innerHTML = end.html;
        }
      }
    }
  } catch { /* the line broke off: `end` says how far it came */ }
  form.isUnderWay = false;
  const isWhole = end && 'text' in end && !end.trouble;
  if (end?.text) talk.push(['user', asked], ['model', end.text]);
  if (shown) {
    shown.ariaBusy = 'false';
    if (end.card) shown.append(make(end.card));
    if (end.trouble) say(trouble, { message: [end.trouble.message, ...end.trouble.next ?? []].join(' ') });
    else trouble.textContent = 'The line broke off here. Ask again.';
  }
  if (!isWhole) (shown ?? form)[shown ? 'append' : 'prepend'](trouble);
  look(isWhole ? '' : 'stuck');
  if (!isWhole) setTimeout(() => { if (!form.isUnderWay) look(''); }, 4000);
  const away = $('.forget-key'); if (away) away.hidden = false;
});
