// Asking Kiwi. The talk lies in this page and nowhere else, and is gone with it.
const talk = [];
/** What Kiwi does is in their face. */
const look = (state) => { const face = $('#hello .huge'); if (face) face.dataset.state = state; };
const field = $('.ask textarea'), [asks, answers] = $$('.kiwi-talk > template');
/** One more message above the field, as the hub draws them. */
const says = (who) => $('.answers ol').appendChild(who.content.firstElementChild.cloneNode(true));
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
  // The first word can take its time, so the question already stands there.
  const question = says(asks), shown = says(answers), words = $('.words', shown);
  $('.words', question).textContent = asked;
  shown.ariaBusy = 'true';
  field.value = '';
  // What is said pushes the field down, and whoever writes there goes on seeing it.
  const stay = () => { if (document.activeElement === field) form.scrollIntoView({ block: 'nearest', behavior: 'instant' }); };
  stay();
  let end;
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
          look('writing');
          // It has been made harmless by the hub, as every message in a chat.
          words.innerHTML = end.html;
          stay();
        }
      }
    }
  } catch { /* the line broke off: `end` says how far it came */ }
  form.isUnderWay = false;
  const isWhole = end && 'text' in end && !end.trouble;
  if (end?.text) talk.push(['user', asked], ['model', end.text]);
  shown.ariaBusy = 'false';
  if (!end) {
    // Whoever has gone on writing meanwhile keeps that too.
    question.remove(); shown.remove();
    field.value = [asked, field.value].filter(Boolean).join(' ');
  } else {
    if (end.card) words.after(make(end.card));
    if (end.trouble) say(trouble, { message: [end.trouble.message, ...end.trouble.next ?? []].join(' ') });
    else trouble.textContent = 'The line broke off here. Ask again.';
  }
  if (!isWhole) end ? words.after(trouble) : form.prepend(trouble);
  stay();
  look(isWhole ? '' : 'stuck');
  if (!isWhole) setTimeout(() => { if (!form.isUnderWay) look(''); }, 4000);
  const away = $('.forget-key'); if (away) away.hidden = false;
});
