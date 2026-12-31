# Show it

The person sees what became better, never your work. `land` takes a title, a sentence and a `proof`, the simplest that convinces:

| You have | `proof` |
|---|---|
| something to try | `plug.html`, below |
| a number that got better for them, best with the old one, never how many tests pass | `1.4 s -> 2 ms to open it` |
| a picture, best with the old one, cut close | `old.png -> new.png` |
| something that moves | `stairs.mp4` |
| nothing to see | leave it out |

A file can lie anywhere, also in an ignored folder. Don't add it to the project.

**Title:** what is true now, at most 40 letters. **Sentence:** their wish in their words, or what to try.

## Something to try

One HTML file: `<main>` is the thing, `<button>` does it, `<output>` says what happened.

- **One button, there and back.** First press: what they feared happens. Second: all is well. On the front page it presses itself, again once nothing moves, and only `<main>` shows.
- **Something they would miss:** a letter, a photo, a chair, as it looks on their desk. Never a file name. Large, few parts, no heading.
- **What you claim has to happen.** "30 minutes": let them go by. "Twice as fast": let it run.
- **It replays what is real.** Words and numbers from their project and your run, and nothing your work doesn't really do.
- **`say(words, face)`** after every press: one short sentence and your face: `landed` (all well), `asleep` (dark), `stuck` (something is lost), `writing` (at it).
- Toggle a class: colours, places and sizes move by themselves. Measure in `rem`; 32 × 18 fit, 25 wide on a phone.
- Black, white, grey: `--text --muted --line --paper`.
- Already dressed: `button`, `output`, `li` (a row), `input`, `textarea`, `.screen` (lit), dark and light. Everything is centred.
- No network, no storage, 200 KB.

```html
<style>
  .screen { height: 11rem; }
  .out .screen { background: #000; color: #000; }
</style>
<main>
  <textarea class="screen" aria-label="Your words">Dear museum, the chair I am sending you is the one that bro</textarea>
</main>
<button>Pull the plug</button>
<output>It happened 4,000 times last night.</output>
<script>
  const main = document.querySelector('main'), button = document.querySelector('button');
  button.onclick = () => {
    const out = main.classList.toggle('out');
    button.textContent = out ? 'Plug it back in' : 'Pull it again';
    if (out) say('Dark. No warning, no goodbye.', 'asleep');
    else say('Everything is there, down to the last letter.', 'landed');
  };
</script>
```

Title: *Pull the plug, and nothing is lost.* Sentence: *You said: "even if my Mac dies". So let it die.*
