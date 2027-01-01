---
name: seek-ui
description: Design rules and a visual test bench for Seek's search bar (ui/app.js, panel.js, talk.js, style.css). Use before adding or changing anything people see or press in Seek, for a new / command, when something feels unpolished, and to look for UI bugs in /ai, /chats, /github or /convert.
---

# Seek's interface

Work in this order: look at every state (bench below), fix what breaks a rule, look again, run the keys.

## Rules

**One meaning for what's typed**
- Text after a command does one thing. `/ai` text is a prompt and nothing else; searching is its own command (`/chats`) plus one row that leads there.
- Send what is in the box, not what a row remembered: the rows are a moment behind the last letter.
- An empty command says what it wants in grey behind the cursor (`ASKS` in `app.js`).

**Nothing typed gets lost**
- Esc is one step back, to the row it was left from (`go`, `stepBack`, `talk.back`). The next message of the same chat is not a step.
- Unsent text survives Esc, hiding and clicking away (`drafts`).
- Prompts keep their line breaks. Shift+Enter is a new line wherever text goes to an agent.

**Enter is safe**
- Starting an agent without a word typed, deleting, and full access need a second Enter, and the footer says so.
- A held Enter counts once. Enter never acts on rows that belong to an earlier search.

**Always say what's going on**
- Under 0.1 s: nothing. From 0.2 s: the moving line, and a spinner row with words ("Asking GitHub…") in place of old rows.
- From 2 s: a clock that counts. From 10 s: a percentage if it's known, and always a way to stop. Never 100% while work goes on.
- Work that runs without the bar says so, and ends in a notification.

**Errors are for people**
- What happened and what to do next, in words, in `es.json` too. No codes, library names or paths of Seek's own.
- A failure offers the retry as the first row, already selected.
- Show the cached or partial answer before an error.

**Show choices, don't hide them**
- What changes the result (who, where, what it may do) is visible as a pill and opens only its own list. Ctrl+K stays the complete list.
- The footer names what Enter does, with a verb for this row: Send, Read, Choose. Not "Run" for everything.
- An action people want every time (copy the answer, stop) is one click or one key, not only in the menu.

**Looks**
- Use the variables in `style.css`, `--accent` for what's alive, `--err` only for trouble. Green is done or open, purple merged or a closed issue, red a closed pull request.
- Pills 28 px, rows 50 px, footer 34 px. Labels and counts are centred on the row, a title keeps at least half of it.
- Movement through `motion.js` and only when something really moved; `SeekMotion.still()` and reduced motion turn it off.
- Check dark, light and Spanish. A word that is a verb and a state in English ("Open") needs two keys.

## Bench

```
bash .claude/skills/seek-ui/bench/shot.sh look ai aitext ailong pill chats chat work chatmenu gh wait issue armed conv convrun convone convdone convfail convpick
LIGHT=1 bash .claude/skills/seek-ui/bench/shot.sh light ailong chat armed convfail gh pill
ES=1 bash .claude/skills/seek-ui/bench/shot.sh es ai armed work convrun chatmenu wait
bash .claude/skills/seek-ui/bench/shot.sh keys
```

The first three print the path of one picture with all cases: open it and read it against the rules. `keys` presses the keys in the real page. A new state gets a case in `mock.js`, a fixed bug a line in `drive.js`. Then `node tests/back.js && node tests/lang.js`.

It doesn't show the glass, the window growing, or the real backend: check those in the installed app.

## Where the rules come from

- Raycast: [Quick AI](https://manual.raycast.com/ai/quick-ai) (asking is separate from history, a composer with several lines), [best practices](https://developers.raycast.com/information/best-practices) and [store guidelines](https://developers.raycast.com/basics/prepare-an-extension-for-store) (loading before empty, placeholders, action names)
- Superhuman: [a remarkable command palette](https://blog.superhuman.com/how-to-build-a-remarkable-command-palette/)
- NN/g: [response times](https://www.nngroup.com/articles/response-times-3-important-limits/), [progress indicators](https://www.nngroup.com/articles/progress-indicators/)
- Bugs found in Seek itself
