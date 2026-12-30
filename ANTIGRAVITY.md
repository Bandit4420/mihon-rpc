# Handoff: finish the mihon-rpc Android app

You are continuing an Android app built on the existing Rust code. Read this
whole file first. What to work on next, and in what
order, is in [ROADMAP.md](ROADMAP.md). Fix things in the order below, and keep the CLI working.

## What exists

| Path | What it is |
| --- | --- |
| `src/lib.rs` | New. The Rust modules are now a library; `main.rs` is just the CLI. |
| `src/session.rs` | New. Privacy filter, metadata and publishing, moved out of `watch.rs`, shared by CLI and app. |
| `src/auth.rs` | Callback listener is public and now skips stray browser requests. |
| `android/native/` | JNI crate. `engine.rs` (screen text -> presence), `login.rs` (OAuth), `lib.rs` (JNI). |
| `android/src/` | Java: `MainActivity` (setup screen), `ReaderService` (accessibility), `Native`, `Settings`. |
| `android/build.sh` | Builds the APK without Gradle. |
| `android/test/run.sh` | Desktop test of the Java <-> Rust bridge. |
| `.github/workflows/android.yml` | Builds the APK on GitHub and uploads it as an artifact. |

## Verified so far

- `cargo test` (root): 15 tests pass.
- `cargo test` (`android/native`): 4 tests pass, using the dry-run transport.
- `android/test/run.sh`: Java calls Rust, login URL and callback handling work.
- Java and resources compile and package against the **API 23** `android.jar`
  with `SKIP_NATIVE=1`.

- The "Android APK" GitHub Actions workflow passes: the Rust cross-compiles for
  arm64 and armv7, and the signed APK is uploaded as `mihon-rpc-apk`.

## NOT verified (nothing has run on a phone)

- Installing and launching the app, including loading the native library.
- The accessibility reading, login, and any real Discord call.

Do not describe any of these as working until you have run them.

## Task 1: get a green APK build (DONE)

The first run on the `android-app` branch passed. Download the artifact from
the repo's Actions tab.

## Task 2: stable signing key

Without it every CI build has a new key and Android refuses to update the app.

    keytool -genkeypair -keystore release.keystore -alias key -keyalg RSA \
        -keysize 2048 -validity 10000
    base64 -w0 release.keystore

Add repo secrets `KEYSTORE_BASE64` and `KEYSTORE_PASS`. The alias must be
`key`, and the key password must equal the store password. Never commit the file.

## Task 3: Discord setup (the user does this)

1. https://discord.com/developers/applications -> New Application.
2. OAuth2: enable **Public Client**, add redirect `http://127.0.0.1:8765/callback`.
3. Copy the Application ID into the app.

If login fails with `invalid_scope`, check whether the app needs the Discord
Social SDK enabled in the portal for `sdk.social_layer_presence`.

The whole Discord path depends on the same endpoints as the CLI. If the CLI has
never shown a status on the user's account, test that first:
`mihon-rpc auth` then `mihon-rpc demo --send`.

## Task 4: test on the phone

Install the APK. Android 13+ may need: App info -> menu -> "Allow restricted
settings" before accessibility can be enabled. Enable accessibility first,
then log in.

Check each one:

- [ ] Login returns to "Logged in to Discord" (if not, the paste box works).
- [ ] Open a chapter, tap once to show the toolbar: title and chapter appear on Discord.
- [ ] Hide the toolbar and turn pages: the page number updates.
- [ ] Go back to the library: status clears.
- [ ] Switch apps or lock the screen: clears in about 10 seconds, returns when you come back.
- [ ] An adult title is hidden.
- [ ] Read for over 20 minutes: status stays.

To see what the reader exposes (run with a chapter open, toolbar shown, then hidden):

    adb shell uiautomator dump /sdcard/ui.xml && adb pull /sdcard/ui.xml

`engine.rs` assumes English content descriptions such as "Navigate up" or
"Bookmark" mean the toolbar is open (`TOOLBAR_MARKERS`). This is a guess until
you compare it with a real dump. If nothing ever shows, look here first. Add
every dump you use as a test case in `engine.rs`.

## Known problems to fix after it works

1. **NSFW filter is weaker than the CLI's database mode.** Screen text has no
   source name or content rating, so it relies on an AniList/MangaDex title
   match. If the lookup fails, the title is published. For the app, consider
   hiding when the lookup fails, and add a "blocked titles" box to the UI
   (`privacy.blocked_titles` exists already).
2. **Chapter can go stale** when the reader moves to the next chapter with the
   toolbar hidden. Possible fix: parse the "Finished / Next" transition screen.
3. **Title needs one tap** to show the toolbar.
4. **Non-English Mihon** will not match the toolbar markers or chapter words.
5. **No page number** if it is turned off in Mihon.
6. **Gateway transport** reports "Sent to Discord" when the update is only
   queued. Surface `status_label()` errors in the app.
7. **Login buttons can freeze the UI** for a few seconds if pressed while a
   token exchange is running (`take_pending` joins the thread). Pressing
   "Finish login" after a successful login also shows a false failure.
8. **If Android kills the app**, a headless status can linger up to 20 minutes.
9. **Phone makers that kill background services** may need battery
   optimisation turned off for the app.

## Rules

- Keep `cargo test` passing in both crates, and `android/test/run.sh`.
- Never use a Discord user token or self-bot; OAuth2 only.
- Never commit tokens, keystores or `config.toml`.
- Do not read screen text from apps outside the Mihon package list.
- This is for sideloading. Google Play restricts accessibility use.
