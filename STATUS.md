# AI Translate — current state (2026-11-20)

EXE: C:\Users\erali\era\AI-translate\target\release\ai-translate.exe
(rebuilt 2026-11-20 22:15 with new API key and speed-optimized models.
The app restarted on that build, non-elevated; the Run key points at it.)

## Controls (two hotkeys + tray)
- Alt+E — translate the selection (or the whole field) IN PLACE: the
  translation is pasted back over the selection in the same app.
  Direction: INTO the target language picked in the tray (English default).
- Alt+S — screenshot translation. Full screen freezes + dims, drag a region,
  release → the text inside — whatever language/script it is in — is
  translated INTO RUSSIAN and shown as a card (image on screen). The card
  stays until the user presses LMB or RMB anywhere (that click is swallowed,
  it does not leak into the app below), or Esc. If the text is taller than
  the card cap, the wheel scrolls it. The translation also lands on the
  clipboard.
- Tray menu (right-click):
  - title lines: "Alt+E: перевод на <target> (<style>)"
    + "Alt+S: скриншот → карточка (в русский)"
  - Язык перевода (TARGET): 24 languages (English default, Русский,
    Українська, Español, Français, Deutsch, Italiano, Português, Polski,
    Nederlands, Svenska, Čeština, Ελληνικά, Türkçe, עברית, العربية, فارسی,
    हिन्दी, ไทย, Tiếng Việt, Bahasa Indonesia, 日本語, 한국어, 中文)
    (affects Alt+E only — Alt+S is always INTO Russian)
  - Стиль перевода: Gen-Z сленг (default) / Официальный / Исправить грамматику
  - Автозапуск с Windows (checkbox mirrors the real Run-key state)
  - Выход
- Selection is in-memory only — resets on restart.

## Autostart (2026-11-15)

Report: «исправь автозапуск с виндой а то не работает». Explorer logged the
launch (Shell-Core 9707/9708) but the entry reported PID 0 and no process
survived the logon. There was no log to say why: the app has no console and
`panic = "abort"` kills it silently.

### Root cause (2026-11-17)

`HKCU\Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers`
carried `C:\Users\erali\era\AI-translate\target\release\ai-translate.exe =
~ RUNASADMIN`. The logon launch cannot elevate: the shim turns CreateProcess
into ERROR_ELEVATION_REQUIRED, Explorer's startup code logs "executed (PID 0)"
and the process never reaches main() — hence zero boot-log lines. A manual
double-click still worked because ShellExecute raises the UAC prompt and
ConsentPromptBehaviorAdmin=0 auto-approves it, which made the app look fine
while only autostart was dead.

Fix: the layer is deleted on this box, and `autostart.rs` now removes any
RUNASADMIN layer for this exe (`find_runas_layer`, `clear_runas_layer`) in
`ensure_enabled` and `set_enabled(true)`. `is_enabled` reports off while such a
layer exists, so the tray checkbox matches reality and one click repairs it;
`--autostart-repair` prints `runas_layer=` in its status file. Verified live:
RUNASADMIN instance killed, layer absent, rebuilt exe launched from
`C:\Windows\System32` (logon cwd) as a standard-user process (path readable),
tray icon up, `enabled=true`, `runas_layer=<absent>`.

- HKCU\Software\Microsoft\Windows\CurrentVersion\Run, value AITranslate, now
  holds `"<exe>" --autostart-guard`. The supervisor starts the app and waits for
  a readiness event; if the app dies during startup it retries (4 attempts,
  20 s wait, 5 s backoff). A bare launch that dies silently used to leave the
  user without a tray icon and without a single log line.
- Readiness event: `Local\ai-translate-ready` (manual reset, set right before
  the message loop). The supervisor exits as soon as it is signaled, so a
  second logon trigger or a manual start never stacks instances.
- Single-instance mutex: `CreateMutexW` is now preceded by `SetLastError(0)` and
  the result is read with `GetLastError()`. The old `last_os_error() == 183`
  check could compare against leftover state and make a fresh copy exit.
- Tray icon recovery: the `Shell_NotifyIconW` result is checked. On failure —
  Explorer's notification area is not ready yet when Run entries start — the
  icon is re-added on the `TaskbarCreated` broadcast and by a bounded 2 s timer
  (30 tries, ~60 s).
- Diagnostics: every startup stage, the guard's decisions and any panic land in
  `%TEMP%\ai-translate-boot.log` (128 KB cap, one line per write). A panic hook
  runs before `panic = "abort"` kills the process.
- `--autostart-repair` forces the Run value into the supervisor form, clears the
  StartupApproved marker and writes status plus the last 20 boot-log lines to
  `%TEMP%\ai-translate-autostart.txt`.
- The on/off preference (`HKCU\Software\AI-Translate\Settings\Autostart`) still
  wins: an explicit off deletes the Run value and is respected at next start.
- `is_enabled()` also checks `Explorer\StartupApproved\Run`: a Task Manager
  "Disable" shows as unchecked, and enabling clears that marker.
- CLI (exits immediately, result in `%TEMP%\ai-translate-autostart.txt`):
  `--install-autostart`, `--remove-autostart`, `--autostart-ensure`,
  `--autostart-repair`, `--autostart-status` (also opens an info dialog),
  `--autostart-guard` (what the Run key calls).
- Skip for one run: `AI_TRANSLATE_NO_AUTOSTART=1`.

Verified on this box: guard launch with `cwd=C:\Windows\System32` (the logon
condition) → child ready in ~110 ms, guard exits, exactly one process; a second
guard exits on the ready event; a second bare instance exits on the real mutex.
The 15.11 boot itself could not be reproduced, so the boot log will pin the
cause on the next logon if anything still fails.

## Screenshot pipeline (screenshot.rs)
- Capture: BitBlt of the full virtual screen (CAPTUREBLT) before the overlay
  shows; two DIBs — bright original + pre-darkened copy.
- Overlay: WS_EX_TOPMOST fullscreen popup, cross cursor, dark 45% frame,
  bright sub-rect for the selection, size label "W × H" above the rect.
  Alt is released (release_modifiers + tap_alt) so Alt+S does not stick.
  Drag repaint: each WM_MOUSEMOVE invalidates only the union of the old and
  new selection footprints (rect + label); the update band is composed
  off-screen in a scratch DIB (dim base → bright hole → border → label) and
  pushed to the window with ONE BitBlt — no flicker strips, hole glued to
  the cursor. A release smaller than 8×8 px is treated as an accidental
  click, erased, and the overlay stays up for a retry.
- On mouse up: crop the bright DIB, downscale with HALFTONE StretchBlt if the
  longest side > 1600 (AI_TRANSLATE_SHOT_MAX_SIDE=800..2400), encode JPEG q78
  (AI_TRANSLATE_SHOT_QUALITY=50..95) — a dense 1200x800 screen is ~30-55 KB
  instead of ~1.1 MB as PNG — base64 (handwritten in api.rs), POST to Gemini
  (inlineData, mime image/jpeg) — see
  config::SCREENSHOT_PROMPT, which reads any language and answers in Russian.
- Popup: topmost WS_POPUP, toolwindow, noactivate; placed below the selection,
  flips above when there is no room, clamped to the monitor work area.
- Close paths: WH_MOUSE_LL hook installed only while the card is up —
  any LMB/RMB down closes it and the click+its up are swallowed
  (DROP_NEXT_UP); Esc on the keyboard hook closes it; wheel over the card
  scrolls (posted WM_MOUSEWHEEL).
- FLOW_ACTIVE guard: a second Alt+S during capture/API is ignored.

## Alt+E pipeline (input.rs) — in-place again
- run_pipeline: clipboard backup → select-all + Ctrl+C cascade (Alt, Shift,
  Home/End, app menu fallbacks) → read the clipboard token → Gemini → put the
  translation on the clipboard → Ctrl+V into the same field with the same
  injection method that copied it → restore the original clipboard.
- IS_PROCESSING guard: a second Alt+E during copy/API is ignored.
- Card rendering is shared with Alt+S (show_translation_card is only reachable
  through the AI_TRANSLATE_CARD_TEST valve and the screenshot flow).
- Clipboard: show_popup drops the card text on the clipboard once, so a
  screenshot translation can also be pasted (the card itself is read-only).
  All writes go through clipboard::set_text(), which now tags the item so it
  never reaches Win+V (see the history-hygiene section below).
- Fonts: GDI has no glyph fallback, so ui_font_for() picks the face from the
  first non-Latin script in the text — Microsoft YaHei UI (CJK + kana),
  Malgun Gothic (Hangul), Leelawadee UI (Thai), Nirmala UI (Devanagari),
  Segoe UI otherwise (covers Cyrillic, Greek, Hebrew, Arabic, Persian,
  Vietnamese). Measure and paint both use the same face.
- Prompt templates demand the native script of the target and forbid
  transliteration; the screenshot prompt takes the tray target too.

## Clipboard history hygiene (2026-11-06) — no Win+V traces

Problem: one Alt+E press used to leave up to four entries in Win+V — the
unique detection token, the source text (copied by the target application's
Ctrl+C), the translated text and the restored original clipboard. Alt+S left
the card text as well.

Two independent layers now handle this:

1. Native exclusion formats (`src/clipboard.rs`, windows-sys). Every
   `set_text()` registers and attaches three documented registered formats:
   - `ExcludeClipboardContentFromMonitorProcessing` (any data),
   - `CanIncludeInClipboardHistory` = serialized DWORD 0,
   - `CanUploadToCloudClipboard` = serialized DWORD 0.
   Windows then keeps the item out of Win+V, out of cloud clipboard sync and
   out of third-party clipboard monitors. This covers the token, the
   translation, the restored clipboard and the Alt+S card text.
2. WinRT cleanup (`src/history.rs`, new `windows` 0.61 dependency with
   `ApplicationModel_DataTransfer` / `Foundation` / `Win32_System_WinRT`).
   The target application's Ctrl+C is an unowned clipboard update: it calls
   `EmptyClipboard()` itself and wipes our markers, so its Win+V item remains.
   `cleanup_since(start_ft, traces)` runs on the translation worker thread
   after the pipeline (RoInitialize STA), reads
   `Clipboard.GetHistoryItemsAsync()` and calls `DeleteItemFromHistory()` for
   items whose `Timestamp` is at/after the pipeline start AND whose text
   exactly matches one of the pipeline strings (token, source, translation,
   restored backup). Three passes 60 ms apart cover the history service's
   asynchronous recording. Older items, pinned items and unrelated
   applications are untouched.

Verified live with `cargo test live_history_selftest -- --ignored --nocapture`:
tagged write -> absent from Win+V; untagged write (simulated external Ctrl+C)
-> present; after cleanup -> absent; no test items left behind.
`GetHistoryItemsAsync` / `DeleteItemFromHistory` were confirmed working from
this unpackaged desktop app on an STA thread (MTA returns
"single-threaded class activation not supported").

Valve: `AI_TRANSLATE_NO_HISTORY_CLEANUP=1` disables layer 2. If the worker
thread is already MTA or WinRT reports history disabled, cleanup is skipped
with a debug-log line only. Layer 1 always applies.

## Zoomer EN address words (2026-11-07) — «брат» → Bro

Reproduced on the primary text model gemini-3.5-flash-lite: «брат» and «бро»
came back as "bestie", «брат, как дела?» as "Yo bestie, what's good?",
«спасибо, брат» as "preciate it, fam". The user explicitly rejected that and
asked for "Bro".

Two layers in `src/config.rs` + `src/api.rs`:

1. `ZOOMER_EN_PROMPT` now has an ADDRESS WORDS hard rule:
   - брат / братан / бро / братишка -> "bro"; standalone -> "Bro",
     inside a sentence -> "bro";
   - explicit ban on "bestie", "fam", "dude", "mate", "buddy", "pal", "man"
     and transliteration;
   - 8 few-shot examples ("Брат" -> "Bro", "брат, как дела?" ->
     "Bro, what's good?", "привет, брат" -> "Yo bro", ...).
   `ZOOMER_GENERIC_PROMPT` got a short equivalent rule for the other 23
   target languages. Prompt grew 549 -> 1024 chars (EN), 374 -> ~484 (ES);
   the compactness test thresholds were raised accordingly. This is a
   deliberate quality/latency trade-off: roughly +120 input tokens per Alt+E.
2. `api::enforce_zoomer_address()` is a deterministic safety net. It applies
   only to the English Gen-Z prompt AND only when the source contains a whole
   Cyrillic address word (word-boundary check: «бросил» does not match «бро»).
   It replaces whole-word bestie/fam/dude/mate/buddy/pal with bro/Bro and
   capitalizes a standalone "bro" to "Bro". Cached results pass through the
   same guard. Other styles keep "bestie" as a valid translation of «подруга».

Live `cargo test live_zoomer_bro_probe -- --ignored --nocapture`:
```
"брат"            -> "Bro"
"Брат"            -> "Bro"
"братан"          -> "Bro"
"бро"             -> "Bro"
"брат, как дела?" -> "Bro, what's good?"
"привет, брат"    -> "Yo bro"
"спасибо, брат"   -> "Preciate it bro"
```
Regression on the other examples: «дарова, как дела?» -> "Yo, what's good?",
«Норм» -> "Bet", «Спасибо» -> "Preciate it", «Пойдём?» -> "We pullin up?".

## Zoomer EN prompt — rebuilt (2026-11-07)

The user supplied his own prompt and asked to improve it. `ZOOMER_EN_PROMPT` is
now a 6947-char (~1.8k token) system instruction, structure:

- OUTPUT CONTRACT — only the translation; same length and shape (a word stays
  a word); keep emojis, punctuation, capitalisation, line breaks, URLs, code,
  names; if the input is already English, keep it English.
- MAIN PRINCIPLE — meaning first, slang second; no invented slang, no calques.
- ALGORITHM — 8 steps: intent/register -> slang exists? -> fits tone/gender? ->
  else plain English -> torn means plain -> 1-2 slang items per sentence max ->
  keep length/rudeness/humour/gender -> readability wins.
- PROFANITY — a full mat table, not a hint list (see below).
- ADDRESS WORDS — the user's hard rule kept verbatim (bro, never bestie);
  plus the user's «bruh is a reaction», «brat ≠ брат», «bestie only for a real
  best friend / campy tone», and female-address guidance.
- SLANG list — the user's 16 items plus yo/sup/what's good/vibe/fire/
  preciate it/tryna/finna/ain't/deadass/goated/rent free/it's giving, with a
  ban on dated or forced slang (skibidi, rizz, gyatt).
- NO SLANG fallback + 27 few-shot examples (greetings, insults, mat, thanks,
  plain statements, female address, neutral lines).
- BANNED list and a final self-check (meaning/tone/length/would-a-native-type-it).

The first sentence is deliberately kept as "You translate Russian casual
speech into Gen Z English." — `api::is_zoomer_en()` keys the address safety net
on that substring.

### Mat table (user correction, 2026-11-07)

The first version softened Russian mat. The reported failure: «ты заебал уже,
серьёзно» -> "you're killing me, for real". The user rejected it: «заебал» is
not a joke, «уже» must survive, and «серьёзно» at the end of a complaint is
"seriously", not "for real" ("for real" only maps «реально/без вранья/правда?»).

The prompt now carries a hard rule plus a root-by-root table:
- заебал / заебало / заебали -> "pissing me off" / "fucking pissing me off" /
  "driving me crazy" / "I'm so done with you" / "fucking done"; "killing me"
  is explicitly banned for it;
- заебался -> "I'm fucking done" / "fucking exhausted";
- бля/блядь, сука, пиздец, пиздато, хуй, хуйня, нихуя, похуй, хуёво, охуел,
  охуенно, нахуй, нахуя, хули, ебать, еблан, долбоёб, уёбок, отъебись,
  съебись, выёбываться, охуеть, мудак, гандон, хуесос, пидор, ёбаный/блядский
  — each with its English match;
- density is one-to-one, no "heck/darn/fudge/shoot", no escalation («блин» is
  not "fuck"); «блин» alone is "damn"/"ugh", "freaking" only as an adjective.

Live probe (gemini-3.5-flash, all 16 cases answered):
```
ты заебал уже, серьёзно        -> you're fucking pissing me off already, seriously
да бля, опять                  -> fuck, not again
это пиздец, я всё сломал       -> this is fucked, I broke everything
мне похуй, делай что хочешь    -> I don't give a fuck, do whatever you want
ты охуел, я тебе кто?          -> have you lost your fucking mind, who do you think I am?
отъебись от меня               -> fuck off
я заебался, хочу спать         -> I'm fucking done, I wanna sleep
нихуя себе, вот это поворот    -> no fucking way, what a plot twist
сука, как больно               -> fuck, that hurts so bad
да ну нахуй, ты серьёзно?      -> no fucking way, are you serious?
брат, ты чё, долбоёб?          -> Bro, are you a fucking idiot?
серьёзно? ты правда так думаешь? -> seriously? you really think that?
блин, я забыл ключи            -> freaking, I forgot my keys   <- fixed after the probe
он сказал что придёт завтра    -> he said he's coming tomorrow
подруга, ты как?               -> Girl, how are you?
ладно, договорились, до завтра -> bet, sounds good, see you tomorrow
```
Only "блин" came back awkward ("freaking" as a standalone interjection), so the
rule was tightened to "damn"/"ugh"; that one-line change is covered by tests but
was not re-probed — the key hit its 429 quota again.

`cargo test` 16 passed — new `test_zoomer_en_profanity_rule` pins the
«заебал» rule and the "for real" restriction; the compactness ceiling for the
EN prompt moved to 9000 chars (6947 actual); the other two (600/700) stand.

Restart note: the instance running at the time was started from an elevated
shell, so a plain `Stop-Process` failed with access denied and the singleton
mutex swallowed every new start — the old binary kept answering. It was killed
with `Start-Process powershell -Verb RunAs ... Stop-Process -Id <pid> -Force`
(UAC), then the new build started non-elevated.

## Zoomer EN — regression fixes (2026-11-11)

User report: Alt+E got worse and mistranslated after the prompt rewrite. Live
probes reproduced three defects:

1. **Model order was measured against the wrong prompt.** `TEXT_MODELS[0]` was
   gemini-3.5-flash-lite, chosen when the prompt was ~1 KB. With the ~7 KB
   instruction lite degraded: 1.8-6.6 s and broken grammar ("the fuck is
   happening here"), while gemini-3-flash-preview answered in 1.4-1.6 s with
   better register. Order is now preview, 3.6-flash, 3.5-flash,
   3.5-flash-lite, 3.1-flash-lite.
2. **The mat table leaked profanity into clean text.** «это очень смешно,
   серьёзно» -> "this is fucking hilarious, for real" — no swear in the source.
   Added a hard rule ("If the source has no mat, the output has no mat"), a
   banned-list entry for added swears/intensifiers, and a clean-input example.
3. **"for real" still replaced «серьёзно».** The rule was scoped to complaints,
   which left the loophole. Now «серьёзно»/«серьёзно?» -> "seriously" in any
   position; "for real" only for «реально / без вранья / правда?».

Also fixed: `max_tokens_for_text` capped at 768, which truncated long
selections mid-sentence; the ceiling now scales to 2048 (`chars/2 + 64`,
clamped 128..2048).

Probe after the fix (gemini-3-flash-preview unless noted):
```
это очень смешно, серьёзно   -> that's so funny, seriously
привет, как сам?             -> yo, what's good?
да не, всё нормально         -> nah, it's all good
может сходим вечером?        -> down to go somewhere tonight?
ты заебал уже, серьёзно     -> you're fucking pissing me off already, seriously (3.6-flash)
```
Long-paragraph and «что за хуйня» cases could not be re-probed — the free-tier
key returned 503/429 on every model at that moment; not prompt-related.

`cargo test` 16 passed. App restarted (pid 3336) on the new build.

## Speed work (2026-11-06)

Live probes on the embedded key, 3 runs per model, short Russian text:
- gemini-3.5-flash-lite 1.00-1.15 s (most stable), gemini-3-flash-preview
  1.14-1.70 s, gemini-3.6-flash 1.4-10.3 s, gemini-3.5-flash 1.6-8.5 s,
  gemini-3.1-flash-lite 1.1-7.2 s. gemini-3.7/3.8-flash did not answer within
  15 s and were removed from the fallback list.
- Vision on a 600x200 text JPEG: gemini-3-flash-preview 1.16-1.34 s,
  gemini-3.5-flash-lite 1.24-1.78 s, gemini-3.5-flash 3.3-5.2 s. All returned
  the correct Russian translation.

Changes:
- Separate TEXT_MODELS (lite first) and VISION_MODELS (preview first); the
  last successful index is sticky, so a 429 on the primary does not get retried
  on every subsequent press.
- gemini-3.5-flash-lite returns 400 for thinkingConfig. Models now carry a
  `thinking` flag; the old code paid an extra 400 + retry on every call.
- Client timeout 12 s -> 8 s, connect_timeout 3 s, pool_max_idle_per_host(2).
  keepalive now pings IMMEDIATELY at startup, then every 45 s (before: the
  first ping was 45 s late, so the first hotkey paid a cold TLS handshake).
- 64-entry LRU for Alt+E keyed by (prompt, text): a repeated message is 0 ms.
  Disable with AI_TRANSLATE_NO_CACHE=1.
- Dynamic maxOutputTokens 128..768 for text (was 2048), 2048 for vision.
- Prompts compacted (Gen-Z EN ~1000 -> ~430 chars, screenshot ~700 -> ~550),
  fewer input tokens on every call. Style/direction tests still pass.
- Alt+E injection: chord delays 15/25 ms -> 6/12 ms, clipboard poll 15 -> 8 ms
  with polls scaled to keep the same total timeout, paste settle 120 -> 80 ms.
- Alt+S local path: dimming via a 256-entry LUT instead of 3 multiplies per
  pixel, preallocated RGB extraction, JPEG cap 2400 -> 1600 and q82 -> q78,
  startup sleeps 60/80 ms -> 15/25 ms. Debug log now records shot jpeg ms,
  shot api ms and shot flow_ms.

Measured with `cargo test live_text_probe -- --ignored --nocapture`:
- cold first call 1154 ms, warm second call 583 ms, cached repeat 0 ms.
  Old baseline in this file: 1724-1791 ms per Alt+E call.
- Vision API with the new prompt: 1160-1337 ms. Old Alt+S round trips were
  2429-3914 ms (those included capture + overlay + encode, so the local cuts
  above add to the network win).

## Latency + model failover (2026-10-23, historical)
- Root cause of the "минуту жду": the model list was ordered wrong and the
  client timeout was 30 s, so every call paid a dead model's timeout before
  falling through. Direct curl probes: gemini-3.1-flash-lite 15412 ms for a
  text prompt, gemini-3-flash-preview 1374 ms — and later flash-preview began
  answering 429 (quota) while lite hung past 30 s.
- MODELS now holds 5 entries ordered by measured latency:
  gemini-3.5-flash (1.8 s), gemini-3.6-flash (2.7 s), gemini-3.8-flash,
  gemini-3-flash-preview, gemini-3.1-flash-lite. A 404/408/429/5xx falls
  through to the next entry. Gemini 3.8/3.7-flash were 503 "high demand" at
  probe time, 2.5-* is retired, flash-latest hung 20 s — hence the ordering.
- Client timeout 30 s -> 12 s per attempt; on a timeout the pooled client is
  rebuilt (a dead keep-alive socket hangs until timeout) and retried once on a
  fresh connection. Connect failures retry too; success/failure is logged
  (`api retry: connect=... timeout=...`) in debug mode.
- maxOutputTokens 8192 -> 2048.
- Screenshots upload as JPEG q82 (jpeg-encoder 0.6, mime image/jpeg) instead
  of PNG: a dense 1200x800 screen is ~30-50 KB instead of ~1.1 MB. The png
  crate is gone from the dependency list.
- Transport errors are shown as one short Russian line (timeout / no
  connection) instead of the raw reqwest wall of text.
- Measured after the fix: Alt+S round trip 3914 ms (http 3911 ms,
  gemini-3.5-flash, 47984-byte JPEG); Alt+E text call 1768 ms.

## Phantom triggers — fixed (2026-10-19)
- The hook swallows the trigger chord's modifier keyups ONLY when a flow
  actually started (screenshot::start / input::execute_translation return
  bool). Before: a second Alt+S during a running flow ate the physical Alt
  keyup with nobody left to release the OS Alt state → the next plain "s"
  typed anywhere matched Alt+S → a translation popped up uninvited.
- Alt matching now requires the tracked physical Alt state AND the OS Alt
  state to agree (ALT_PHYSICAL, updated from the hook's own event stream;
  injected Alt taps — tap_alt — no longer count in normal operation). Either
  side being stuck alone can no longer fire the hotkey.
- Stray 4–8 px twitch on the overlay used to finalize a micro-selection and
  spend an API call; threshold is now 8×8 px.

## Verified (2026-11-07)
- cargo test: 15 passed, 3 ignored (live text / live history / live zoomer-bro
  probes); cargo build --release clean, zero warnings (exe 2026-11-07 02:30).
- Live zoomer-bro probe: all seven «брат/Брат/братан/бро/…» variants returned
  "Bro" / "… bro …", no "bestie" and no "fam". Details in the section above.
- Regression on the original few-shot examples passed; no placeholder
  `{TARGET}` left in any of the 24 language / 3 style combinations.
- `--autostart-ensure` smoke test on the final exe: exit 0, Run value present,
  preference=1, StartupApproved not disabled.
- Old elevated process PID 9108 is still running; full in-app Alt+E check
  requires a manual restart (tray -> Выход or re-logon).

## Verified (2026-11-06)
- cargo test: 13 passed, 2 ignored (live text + live history probes);
  cargo build --release clean, zero warnings.
- Autostart CLI: --remove-autostart -> Run value absent, preference=0;
  --autostart-ensure kept it absent (off now survives startup);
  --install-autostart -> Run value present, preference=1;
  --autostart-ensure kept it present; StartupApproved has no AITranslate value.
- Live text probe: cold 1154 ms, warm 583 ms, cached 0 ms; translation
  "Yo, what's good? speed check 2026-11-06".
- Vision probe with the new compact prompt: 1160-1337 ms, correct Russian.
- Live Win+V selftest: `excluded_seen=false unowned_seen=true
  unowned_after_cleanup=false final_excluded=false final_unowned=false`.
  All AITR_* test items were removed from history afterwards (25 items remain,
  the normal cap). WinRT history API confirmed working from this unpackaged
  desktop app on an STA thread.
- The old elevated process (PID 9108) could not be terminated from this
  non-elevated session; the release exe was rebuilt by renaming the locked
  file first. Close the old tray icon or re-logon to run the new build.

## Verified (2026-10-23, live)
- Card rendering per script (AI_TRANSLATE_CARD_TEST, sticky card + crop):
  ja 634x94, hi 288x95, ar 358x95, ko 402x95 — all glyphs correct, no tofu,
  Arabic shapes joined, Devanagari conjuncts intact, Hangul composed.
- Alt+E in-place selftest with AI_TRANSLATE_LANG=hi: pass1 4686 ms → EDIT now
  holds "है, क्या हाल है भाई?" (0939 093E 092F ...), pass2 2700 ms →
  "यो, क्या सीन है भाई?" — the translation really lands in the field.
  (One earlier ja run pasted into another window because the user was clicking
  during a 17 s copy cascade — the harness read the EDIT before the paste.)
- Alt+S prompt direction with AI_TRANSLATE_LANG=ja (AI_TRANSLATE_SHOT_TEST):
  the screen still came back in Russian ("ОС | Автозапуск проекта и
  ...", 041E 0421 0020 007C 0020 0410 0432 0442...) — the screenshot flow
  ignores the tray target and always translates INTO Russian, while the input
  side accepts any language/script.
- cargo test: 16 passed (screenshot prompt checked for all 24 tray targets —
  direction stays Russian, no placeholders).
- Latency fix measured: Alt+S 2429 ms round trip, Alt+E pass 1724/1791 ms
  (details in the Latency section).
- cargo build --release clean, zero warnings; Run key still
  "C:\Users\erali\era\AI-translate\target\release\ai-translate.exe".

## Verified (2026-10-19, live)
- Alt+S E2E: overlay + bright selection + size label (screenshot), mouse up →
  flow → card with translated text visible on screen.
- PNG: valid 1200x800 (System.Drawing), vision call ok (log: api ok,
  len= 21..50 chars across runs).
- Click close: card closed on injected LMB, the click was swallowed —
  video underneath kept playing, page did not scroll.
- Esc close: injected Esc closed the card two runs in a row (log breadcrumbs).
- Wheel scroll: card max_scroll=760, three wheel-downs → scroll 60 → 120 → 180
  (step 48×1.25 DPI), clamped, repainted.
- Autostart: Run value "AITranslate" = "C:\...\ai-translate.exe" present.
- cargo test: 6 passed. cargo build --release clean.
- Drag compositor: 20-move injected drag, screenshots mid-drag at moves 8/15 —
  no ghost strips, no torn frames, hole + label track the cursor (glide1/2).
- Phantom check: after a completed flow, three bare "s" taps (no Alt) started
  nothing (log shows no new grab). Double-move + cancel drag via RMB produced
  no region, no API call.
- The user exercised Alt+S live several times during the session — regions
  grabbed, API ok, cards shown and closed by their own clicks.

## Debug valves (env)
- AI_TRANSLATE_DEBUG=1 -> %TEMP%\ai-translate-debug.log (breadcrumbs: shot grab,
  shot region, shot png, api ms, popup shown/closed/wheel).
- AI_TRANSLATE_SELFTEST=1 -> %TEMP%\ai-translate-selftest.txt (Alt+E path).
- AI_TRANSLATE_SHOT_TEST=1 -> %TEMP%\ai-translate-shot-test.jpg/.txt
  (center-of-screen capture → vision, no overlay; the txt now carries
  jpeg_bytes and api_ms). AI_TRANSLATE_SHOT_SIZE=600x400 overrides the crop.
- AI_TRANSLATE_POPUP_TEST=1 -> three test cards: click-close, Esc-close,
  self-driven wheel scroll; breadcrumbs in the debug log.
- AI_TRANSLATE_TEST_INJECTED=1 -> hooks accept injected keys (for scripted
  tests; injected Esc too).
- AI_TRANSLATE_NO_AUTOSTART=1 -> skip Run-key write at startup.
- AI_TRANSLATE_NO_CACHE=1 -> bypass the 64-entry Alt+E translation cache.
- AI_TRANSLATE_NO_HISTORY_CLEANUP=1 -> skip the WinRT Win+V cleanup (the
  native clipboard exclusion formats always stay active).
- AI_TRANSLATE_SHOT_MAX_SIDE=800..2400 -> override the 1600 px JPEG cap.
- AI_TRANSLATE_SHOT_QUALITY=50..95 -> override JPEG quality 78.
- cargo test live_text_probe -- --ignored --nocapture -> real API latency
  (cold / warm / cached) using the embedded key.
- cargo test live_history_selftest -- --ignored --nocapture -> proves a tagged
  clipboard write stays out of Win+V, an untagged one appears, and cleanup
  removes it. Test items are deleted before the process exits.
- cargo test live_zoomer_bro_probe -- --ignored --nocapture -> real API check
  that «брат/братан/бро/…» becomes Bro/bro and never bestie/fam.
- AI_TRANSLATE_LANG=ja|21 -> preselect the target language at startup (id or
  index into LANGUAGES).
- AI_TRANSLATE_CARD_TEST=ja|zh|ko|ar|hi|th|en -> show a canned Alt+S-style
  card without a field or an API call; the card is sticky (no mouse hook) so
  a screenshot can be taken.

## If Alt+E does not react
1. Old tray instance must be fully exited (old build had the bug).
   Kill + start one-liner (PowerShell):
   Get-Process ai-translate -EA SilentlyContinue | Stop-Process -Force; Start-Process "C:\Users\erali\era\AI-translate\target\release\ai-translate.exe"
2. Click INTO the text field (caret inside) OR select text, then Alt+E.
3. If error box appears, report the last line:
   [diag class=... seq=... sent=... mods_ok=... mods=...]
   class=XxxEdit means classic EDIT; sent=0 means UIPI/anti-cheat blocked injection.
