# mihon-rpc Android: roadmap

For Antigravity. Read `ANTIGRAVITY.md` first (layout, rules, how to build).
Work top to bottom, one item per commit. Do not start a phase until the one
before it passes on a real phone. Ideas marked **check** are unproven.

## Phase 0: prove it works (blocks everything)

- [ ] Run the phone checklist in `ANTIGRAVITY.md`, Task 4. Record what fails.
- [ ] Save `uiautomator` dumps (toolbar shown, hidden, chapter transition,
      webtoon mode) and turn them into tests in `android/native/src/engine.rs`.
      Replace the guessed `TOOLBAR_MARKERS` with what the dumps show.
- [ ] Note which transport really connects (headless or gateway).
      Done when: title, chapter and page show on Discord from a phone.

## Phase 1: never post the wrong thing

- [ ] **Failed metadata lookups are cached as "no result"** (`src/metadata.rs`,
      `resolve`). One network error means that title is never checked again
      while the app runs, and it is published unfiltered. Cache only real
      answers. Done when: a test shows a failed lookup is retried.
- [ ] With "Hide adult titles" on, hide when the rating can't be checked.
- [ ] Search takes the first result without comparing titles. Reject weak
      matches so the wrong cover, author or rating is not used.
- [ ] Add a "Pause sharing" switch and a "Never share these titles" box
      (`privacy.blocked_titles` already exists).
- [ ] **check:** cover art on the headless path. `gateway.rs` converts image
      URLs through `external-assets`; `headless.rs` sends them unchanged. If
      covers are missing, share that conversion between both.

## Phase 2: reliable day to day

- [ ] Show the real connection state: transport in use and the last Discord
      error. "Sent to Discord" currently also means "queued" on gateway.
- [ ] Login: stop `take_pending` blocking the UI thread, and ignore "Finish
      login" once already logged in.
- [ ] Keep the chapter right after auto-advance (read the transition screen).
- [ ] Limit updates to one every 5 seconds or so during fast page turns.
- [ ] **check:** background killing on the user's phone. If it happens, add a
      shortcut to the battery optimisation settings.

## Phase 3: easy to install (the original goal)

- [ ] Stable signing key (`ANTIGRAVITY.md`, Task 2).
- [ ] Publish the APK to GitHub Releases on a version tag, so users don't dig
      through Actions artifacts.
- [ ] Ship a default Discord Application ID, with the field kept as an
      override. With PKCE the ID is not a secret. This removes the Developer
      Portal step. The user has to create that app once.
- [ ] Turn the setup screen into a checklist with a tick per finished step.
- [ ] Move the workflow to current action versions (the run warns about
      deprecated Node 20 and `setup-java@v4`).

## Phase 4: nice to have

- [ ] Preview of the Discord card inside the app.
- [ ] Settings for activity name and type, and a "View on AniList" button
      (the config fields exist).
- [ ] Quick Settings tile to pause sharing.
- [ ] Toolbar words for non-English Mihon.

## Open question for the user (don't decide alone)

Discord's official Social SDK can set presence on Android through the installed
Discord app, without a login:
https://docs.discord.com/developers/discord-social-sdk/development-guides/setting-rich-presence
It could replace the login and the undocumented scope, but needs a closed-source
SDK file and the Discord app installed. Ask before switching.
