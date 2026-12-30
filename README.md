# handsfree

Say or type what you want, and it happens on your Omarchy desktop. Press the
shortcut, ask, and handsfree opens apps, clicks, types, scrolls and points things
out while you watch. It is one Rust program inspired by OpenAI's Skydive, and
written for Hyprland and Omarchy only.

- "go to workspace 3 and open the terminal"
- "open youtube and search for rust tutorials"
- "set To to sam@example.com, write that I'm running late, and save the draft"
- "show me where to turn on dark mode"
- "what's the shortcut to lock the screen?"

> **Your privacy depends on the model provider you choose.** Handsfree sends it your
> requests and parts of what's on your screen. What it collects, how long it keeps that
> and what it uses it for is up to the provider, not handsfree. See
> [what the provider gets](#what-the-model-provider-gets).

![The handsfree app, and the bar you talk or type to](preview.png)

## Set up

You need Omarchy with Hyprland's Lua config, and Rust to build it, which
`omarchy install dev-env rust` adds. The first build takes several minutes and
about 3 GB. There are two ways to install it; pick one.

### Install it as a plugin

```sh
omarchy plugin add https://github.com/rohithrajasekharan/handsfree.git --enable
cargo install --locked --path ~/.config/omarchy/plugins/rohith.handsfree --target-dir ~/.cache/handsfree-build
~/.cargo/bin/handsfree setup --dry-run   # shows every line it would write
~/.cargo/bin/handsfree setup --voice     # leave out --voice if you only want to type
```

Then open **Handsfree** from the app launcher and choose who answers. Nobody does until
then.

The first line adds the bar icon, which is only a button and changes nothing
else. The rest builds the program from the same folder and sets it up. You can
delete `~/.cache/handsfree-build` afterwards.

To update, run `omarchy plugin update rohith.handsfree`, then the `cargo install`
line and `~/.cargo/bin/handsfree setup` again. Up to 0.6.8 handsfree picked a Claude
sign-in or key by itself, so after that you're asked to choose.

### Or from a clone

```sh
git clone https://github.com/rohithrajasekharan/handsfree
cd handsfree
cargo install --locked --path .
handsfree setup --dry-run
handsfree setup --voice
```

Here setup adds the bar icon itself, turned off until you choose a place for it in
the app.

### What setup does

Setup runs your own Hyprland config files to learn your shortcuts, then picks a
free one for handsfree, SUPER + D if you aren't using it. It never takes over a
shortcut that's in use unless you name it and add `--replace`. It writes:

| File | What |
|---|---|
| `~/.config/hypr/bindings.lua` | the shortcut |
| `~/.config/hypr/autostart.lua` | starts handsfree when you log in |
| `~/.config/<browser>-flags.conf` | lets handsfree read pages in Chromium browsers (`--no-browser` skips this) |
| `~/.config/handsfree/config.toml` | handsfree's settings |
| `~/.config/omarchy/plugins/rohith.handsfree/` | the icon for the Omarchy bar, unless you added it as a plugin |
| `~/.local/share/applications/handsfree.desktop` | Handsfree in the app launcher |

Files that were already there are backed up first, and everything is put back if
Hyprland reports an error. Restart your browser once after setup.

### Remove it

```sh
~/.cargo/bin/handsfree uninstall          # stops it and takes its lines out of your config
omarchy plugin remove rohith.handsfree    # if you added it as a plugin
cargo uninstall handsfree
```

Run them in this order. Your settings (`~/.config/handsfree`), what it learned and its
log (`~/.local/state/handsfree`) and the speech models (`~/.local/share/handsfree`)
stay until you delete those folders. Remove keys you pasted on the Model page first.

### What it depends on

- **To build:** Rust, the C compiler Omarchy comes with, and the crates in `Cargo.lock`.
  One of them, `sherpa-onnx-sys`, downloads a ready-made speech library, version 2.0.4,
  from [sherpa-onnx's releases](https://github.com/k2-fsa/sherpa-onnx/releases/tag/v2.0.4).
  Its copy in `vendor/` checks that the SHA-256 is the published one every time it unpacks
  it, and stops the build otherwise. `cargo install` with `--no-default-features` leaves
  it, and voice, out.
- **To run:** Hyprland, PipeWire with `pactl`, `wl-clipboard`, `libsecret`, `fontconfig`,
  `xdg-utils` and `curl`, all part of Omarchy.
- **A model that you choose:** Claude Code with a Claude plan, a key from one of the
  providers below, or a model on your own computer.
- **From the network:** that model, and the speech models if you want voice.

### Choose a model

**Nobody answers until you choose who does.** Pick them on the Model page of the app, and
paste a key if they need one. Before that, handsfree only does what needs no model, like
opening apps and using your shortcuts. It doesn't look for or use any plan, account or
key you have, and nothing is sent or billed.

| Provider | What it uses, once you choose it | Models it suggests |
|---|---|---|
| Claude Code, your plan | the Claude plan Claude Code is signed in with (Free, Pro, Max, Ultra or Team), and nothing else | Opus 5.6, Sonnet 5.6, Haiku 5.5, Fable 5.2 |
| Claude API | `ant auth login`, `ANTHROPIC_API_KEY`, or a key you paste | the same |
| OpenAI | `OPENAI_API_KEY` | GPT-6.1 Terra, GPT-6.2 Sol, GPT-6 Luna, GPT-6.3 Astra |
| Google | `GEMINI_API_KEY` | Gemini Helium, Gemini 4 Neon, Gemini 4 Carbon |
| xAI | `XAI_API_KEY` | Grok 4.7, Grok 4.3 |
| Meta | `MODEL_API_KEY` | Muse Spark 1.3, Muse Ember 1.1, Muse Wonder 1.0 |
| Mistral | `MISTRAL_API_KEY` | Mistral Large 4, Mistral Small |
| OpenRouter | `OPENROUTER_API_KEY` | one key for models from nearly everyone |
| On this computer | none | whatever [Ollama](https://ollama.com) or a server like it has |
| Another address | `HANDSFREE_API_KEY` | anything that works like OpenAI's Chat Completions |

"Show all" lists everything a provider has right now, so new models work without
an update. A key you paste is kept in your system keyring, never in the settings
file. A name like `OPENAI_API_KEY` in the table is a key that's used if it's in your
environment, once you've chosen that provider. The Model page says so when it is.

**What it costs.** API keys are billed by their provider for each request, separately
from a chat subscription, and one task can take many requests. While handsfree is open
and listening, speech it doesn't know as a simple command goes to the model too, even if
you were talking to someone else. With "Claude Code, your plan", requests count towards
your plan's limits, together with your other use of Claude. If Claude Code isn't on a
plan, for example because it's signed in with an API key or an Enterprise account,
handsfree doesn't send anything. If you turned on paid credits and reach your
plan's limit, Claude Code goes on to use them by itself. It only says so once a request
is under way, so that one may be charged. Handsfree then stops, tells you, and doesn't
ask again until the limit resets.

Anthropic's [terms for Claude Code](https://code.claude.com/docs/en/legal-and-compliance)
ask developers to use API keys, and don't say whether an app may run your own signed-in
Claude Code like this. Read them before you choose it.

For the Claude API, sign in or use a key:

```sh
ant auth login   # or set ANTHROPIC_API_KEY, ant CLI: https://platform.claude.com/docs/en/cli-sdks-libraries/cli/quickstart
```

## The app

Open **Handsfree** from the app launcher, or run `handsfree`. Every change is saved
and used at once.

| Page | What's on it |
|---|---|
| General | start and stop handsfree, change the shortcut by pressing it, put an icon on the left, center or right of the Omarchy bar, start at login |
| Model | who answers, their key, which model, how hard it works, and a button that times it |
| Voice | download the speech model, pick a microphone, and a test that shows whether it hears you and not your speakers |
| Safety | whether it lets go when you move the mouse, whether it trusts what buttons are called, and the apps it never looks at |
| Your config | everything it read from your Omarchy and Hyprland files, searchable |

The bar icon is an Omarchy plugin. Click it for the app, right-click to talk or
type, middle-click to stop. It turns into a microphone while handsfree listens,
and a question mark when it needs an answer. `omarchy plugin` and `omarchy bar`
work on it like on any other.

## Sites and web apps

A site you've installed as an Omarchy web app opens there, searches included.
"Search YouTube for rust tutorials" goes to your YouTube app, and uses the
search box of its window if one is open. Sites without a web app open in your
browser, and so does anything you ask for "in the browser". A web app you add
or remove counts from your next request.

"Open" and a name means something you have installed, web apps included, so
"open maps" is your Google Maps web app, and a slightly misheard name still finds
its app.

## Learning

When a request was misheard but handsfree worked out what you meant, or you said or
typed it again, it remembers those words for next time. Saying "no" right after
makes it forget. In a test with generated voices this got 2 to 3 more requests in
100 right without the model, so it's a help, not a cure. The speech models
themselves don't change.

It keeps this in `~/.local/state/handsfree/learned.json`, readable only by you:
only the words of short requests that turned out to open or do something, never
sound. The Voice page has a switch for it and a button to forget everything.

## Use

| | |
|---|---|
| Your shortcut | open handsfree; press it again to close it, which also stops a run |
| Escape twice | stop a run, and stay open |
| Move the mouse | handsfree pauses, and goes on when you let go |
| Click the bar during a run | add or correct something |
| Click the square, or say "stop" | stop, and stay open |
| Click the bar between requests | type the next one; click a window to give the keyboard back |
| Ctrl + , | your current config |
| Ctrl + R | read the config files again |

It stays open between requests, listening for the next one, and moves to the
monitor you're on when you make one. The words it hears aren't shown: they're
often slightly wrong while what you meant is understood. It closes by itself
when the screen locks.

**One after another.** You don't have to wait for a request to finish. A new one
said meanwhile ("open a new tab", "go to Google Slides") is done next, in order,
and the bar shows how many are waiting. Anything else you say, like "the second
one", is taken as a correction of the current request. "Stop" ends it and drops
the ones waiting. "Do that again" repeats the last request.

**Pauses.** "Open…" and a second later "…new tab" is one request. If the rest
doesn't come within a few seconds, handsfree drops it.

**In the browser** these need no model: new, close, reopen, next and previous
tab, new window, back, forward, refresh, zoom, and going to well-known sites.

From a terminal: `handsfree run "…"`, `handsfree toggle`, `handsfree stop`,
`handsfree status`.

### See your config

`handsfree config` prints what handsfree read: your shortcuts and the file and line
each comes from, theme, monitors, default apps, Hyprland options, and anything
in the files that isn't active. `handsfree config workspace` filters it, `--json`
is for scripts, and `--bar` shows it on screen, as does Ctrl + , in the bar.
handsfree reads your config again whenever Hyprland reloads it.

## Why it's quick

1. **Many requests need no model.** Your shortcuts, apps, themes, browser tabs and
   common sites are matched on your machine, also when a word was slightly
   misheard ("close the stab").
2. **It reads instead of looking.** Apps report their buttons and fields over
   the accessibility bus. A picture is only sent when an app reports almost
   nothing.
3. **Actions run while the answer is being written.** Each line of the model's
   plan runs as soon as it's complete, and one plan covers many steps.
4. **Speech starts work early.** "Open Chromium and…" opens Chromium while
   you're still talking.
5. **No helpers in between.** Input, capture and drawing talk to Hyprland
   directly.

Measured on an 8-thread laptop with the release build, in a test copy of
Hyprland (the config read is from a real Omarchy setup):

| Step | Typical time |
|---|---|
| Read a full Omarchy config, 255 shortcuts | 11 ms |
| Work out a request that needs no model | 2 µs |
| Read 81 controls from a Chromium page | 26 ms |
| Capture the screen | 17 ms |
| Move the pointer | 0.1 ms |
| Claude Opus 5.6 through Claude Code, asking to first action | 0.85 s |

| Whole request | Time |
|---|---|
| "open chromium" (already running) | 0.04 s |
| "click load more and then archive 7" | 1.1 s |
| "set To to sam@example.com, write Running late, and save the draft" | 1.2 s |
| "what is the heading of this page?" | 1.2 s |
| "add product 3 to the basket" | 1.5 to 3.4 s |

Run `handsfree bench` for your own numbers, and `handsfree bench --model` to include
the model. The model is by far the slowest part.

**Compared with Skydive:** it hasn't been measured side by side. Skydive runs
only in the ChatGPT app on macOS and Windows, and OpenAI gives speed-ups over
its own earlier tools, not times that could be compared with these.

## Safety and privacy

- It asks before sending, posting, buying or deleting, and before anything the model
  wants to do whose effect it can't tell. These rules are in the program, not only in
  the model's instructions. It waits for as long as you take: nothing goes ahead
  without your yes.
- A yes is for the one action you were shown: that command, or that button, key or
  text in that window. It's looked up again right before it's done, and if anything
  about it changed, you're asked again. The model can add a few words, which are marked
  as its own and approve nothing. If a question is too long to show in full, the action
  isn't done.
- What the model may do without asking is a fixed list: open apps, addresses and files
  that aren't programs, go to where a link in a browser leads, use the browser's own
  tabs and its Back, Forward, Reload, New Tab and Close buttons, scroll, move around with
  keys, click into a field and write in it, press Enter in the address bar or for a new
  line in a text editor it knows, and use Omarchy's own shortcuts except those that
  paste, record, share or switch something off.
- It doesn't click a link for that, because a page can make a click do anything. It
  reads the link's address from the browser and types it into the address bar. An
  address that looks like it does something, such as `/logout` or `/delete`, asks first.
- Everything else in an app or page asks first, whatever it's called: buttons, switches,
  menus, list items, table cells, headings, a page's own tabs, choices, Enter in a search
  field, controls and places without a name, anything that something else is on top of,
  dragging, other keys, your own shortcuts that do more than open an app, and keys for a
  program in a terminal. An app chooses those names itself, so "Next" could buy something.
- The exceptions are places whose controls are known. On YouTube, Netflix, Twitch, Vimeo,
  Prime Video, Disney+, Apple TV and Spotify, and in mpv, VLC and Omaview, it uses the
  controls for playing and looking around, and links to the same sites. On Google, Bing,
  DuckDuckGo and Brave Search it presses Enter in the search field. It knows a site by the
  address the browser gives, not by a title, which any page can choose.
- **Trust what things are called**, under Safety, is for fewer questions, and is off
  unless you turn it on. Buttons, links, menus, lists and search fields with harmless
  names then go ahead in every app and page. That's less safe: a page that calls its buy
  button "Next page" isn't seen through. What says it sends, buys or deletes, and commands
  that may change something, still ask.
- What you name yourself, in words it understands without the model, such as "click
  Next" or "type hello", is done at once unless it's known to send, buy or delete.
- Commands that only look, such as `ls`, `cat` and `git status`, run at once.
  Any other command, in a shell or typed into a terminal, is shown in full and
  waits for your answer: Enter or Escape, or say "yes" or "no". Only what you say
  after the question appears counts, and what the computer plays doesn't. If it
  can't tell whether you said yes, it asks again. A
  command it doesn't know counts as one that changes something, and so does one
  that would show passwords or keys.
- In a terminal it checks that a shell is waiting for a command, not a program or a
  script, and that nothing else can be on the line. If it can't tell, it asks, even
  about `ls`. The model clears the line first with Ctrl+C, so that's rare.
- It never types into password fields.
- While a password manager is on screen, no picture is taken. Its controls are never
  read and its window title is never sent. Add other apps under
  `privacy.never_look_at`.
- Speech is turned into text on your machine and the sound goes nowhere.
- It can still make mistakes, and a web page can try to mislead it. Watch it
  when it matters.

### What the model provider gets

Handsfree has no server, no account and no tracking of its own. But unless the model
runs on your computer, each request that needs it sends the provider:

- your words, as text, and what happened in the request so far
- the active window's app, title and controls, with the text on them
- the app and title of up to 20 other open windows
- a picture of the whole monitor, when the app reports few controls or the model asks
- the names of your shortcuts, installed apps and default apps
- the output of commands it runs. Ones that only look, like `cat`, run without
  asking, so that can include what's in your files

That can hold private things: messages, documents, names. **From there your privacy
depends on the provider**: what it collects, how long it keeps it, who can read it and
whether it trains models with it. That differs between providers, and often between a
subscription, a free quota and a paid key, so read the terms of the one you choose.
Two things to know: on Google's free quota, Google uses what's sent to improve its
products and people there may read it, and OpenRouter passes everything on to whoever
runs the model.

To keep it all on your computer, pick a model that runs there, and not one of Ollama's
cloud models. Requests that need no model, like opening an app, send none of this;
handsfree only opens an empty connection beforehand, so it's ready.

## Settings

The app writes `~/.config/handsfree/config.toml`, and you can edit it yourself:

```toml
[model]
provider = "none"          # nobody until you choose: claude-code, claude-api, openai,
                           # google, xai, meta, mistral, openrouter, local, custom
name = "claude-opus-5-6"
effort = "low"             # higher thinks longer
# address = "http://localhost:11434/v1"   # only for local and custom

[ui]
position = "bottom"        # or "top"
cursor = "fast"            # "instant", or "slow" to follow along

[safety]
yield_to_mouse = true
# trust_labels = true      # fewer questions, but less safe: see "Safety and privacy"

[voice]
listen_on_open = true
microphone = ""            # a PipeWire source; empty is your default
auto_level = true          # see below
learn = true               # remember what misheard requests meant
```

**Microphone level.** Many laptops come with every microphone gain at its
maximum, which buries speech in noise. While handsfree listens it turns such a
microphone down until speech is clear, and puts your level back when it stops,
or when it next starts if it was killed. It never goes above your level. Other
programs recording at that moment hear the lower level too.

**Your speakers.** A microphone also picks up what the computer plays. PipeWire's
echo canceller takes that out before anything is recognised, so a video can't
give orders. Talking over a loud one still costs a word here and there. It
follows your default output; sound from a second output, a TV or a phone in the
room is heard like anyone else in it. If the canceller can't run, handsfree ignores
speech while anything is playing.

**Bluetooth headsets.** They can play music well or be a microphone, not both.
So handsfree listens through one only while nothing plays on it. When something
does, or you ask for something with sound, it puts the headset back to music and
listens through the computer's own microphone until eight seconds after the sound
stops. If you start a video by hand, its first second may still sound like a call.
A headset takes a second or two to change over. The computer's microphone listens
until it's ready, so you can talk at once. Without another microphone handsfree
has to stay with the headset's.

**When something goes wrong.** `~/.local/state/handsfree/log` lists what happened
and when: which microphone was used, that something was heard, how a request
ended. It never holds what you said or typed.
If the computer's sound system hangs, handsfree says so instead of waiting for it,
and `omarchy restart audio` in a terminal starts it again.

`claude-opus-5-6` needs an account with 30-day data retention. When it declines
a request through the API, another Claude model answers instead.

## Limits

- Voice is English only. It has been tested with synthetic voices, clean and with
  noise and echo added, and with recordings of one Indian English speaker from a public
  speech dataset, not yet measured with people talking to it live. Unusual names and short words are still misheard at
  times.
- Only Claude, through Claude Code, has done real work with handsfree so far, and
  everything above was measured with it. The other providers and the direct Claude
  API are written from their documentation. The others were tested with stand-in
  servers, and with a made-up key against the real ones. How well each model works
  a desktop is still to be found out.
- A model has to be able to see pictures. One on your own computer also needs at
  least 32,000 tokens of context, and Ollama often starts with 4,000:
  `OLLAMA_CONTEXT_LENGTH=32000 ollama serve`.
- Firefox hasn't been tested. Chromium and Brave have.
- Apps that report no controls, like terminals and games, are handled from
  pictures, which is slower and less exact.

## Speech models

The Voice page, or `setup --voice`, downloads two, 145 MB together, and checks them
against known checksums. Both run on your computer:

- NVIDIA's [Parakeet TDT-CTC 110M](https://huggingface.co/nvidia/parakeet-tdt_ctc-110m)
  (CC-BY-4.0), in [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx)'s conversion,
  hears everything you say, in about a tenth of a second.
- Telegram's [TinyASR](https://huggingface.co/TelegramMessenger/TinyASR) (Apache-2.0)
  is asked when the first one's words are nothing handsfree knows. It's told the names of
  your apps and of well-known sites, so it's better at those. If that doesn't settle it,
  the model you chose gets both versions.

[Silero](https://github.com/snakers4/silero-vad) (MIT) tells speech from silence.
Both models stay in memory while you use voice and for ten minutes after, when
handsfree takes about 350 MB.

## License

[MIT](LICENSE). The crates it's built from keep their own licenses, nearly all MIT,
Apache-2.0 or similar; `wayland-protocols-hyprland` is LGPL-3.0. The two in `vendor/`
are Apache-2.0: sherpa-onnx's, with a build step that checks its download, and
[TinyASR](https://github.com/dkaraush/tinyasr), unchanged. The speech models are
downloaded separately and keep theirs, named above. Handsfree is an independent project,
not affiliated with Omarchy or any of the providers above.
