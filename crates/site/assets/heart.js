// A heart wakes up at once. If the hub doesn't hear of it, it falls asleep again.
document.addEventListener('submit', async (e) => {
  const form = e.target.closest('.give');
  if (!form) return;
  e.preventDefault(); e.stopImmediatePropagation();
  const button = $('button', form), n = $('.n', button), likes = button.getAttribute('aria-pressed') !== 'true';
  const show = (likes) => { button.setAttribute('aria-pressed', likes); n.textContent = (+n.textContent.replace(/\D/g, '') + (likes ? 1 : -1)).toLocaleString('en'); };
  show(likes);
  button.classList.toggle('hop', likes);
  // One after the other, or the first of two could arrive last.
  const sent = form.sent = (form.sent ?? Promise.resolve()).then(() => fetch(form.action, { method: 'POST', headers: { authorization: `Bearer ${localStorage.knujia}` }, body: new URLSearchParams({ likes }) })).catch(() => {});
  if (!(await sent)?.ok) show(!likes);
}, true);
