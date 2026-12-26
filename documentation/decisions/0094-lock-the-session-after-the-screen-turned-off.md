# 0094. Lock the session after the screen turned off

- Status: Accepted
- Date: 2026-12-26
- Source: [Issue 362](https://github.com/xila-project/applications/issues/362)
- Crates: `xila-graphical-shell`, `xila-settings`
- Review trigger: Core gives an exclusive input focus or an event for the screen that turns off, Core lets a guest create an object outside its windows, or a device needs one choice for all its accounts.

## Context

A wall panel in a factory turns its screen off when nobody uses it. The next person who touches the screen gets the session of the previous person. A logout would stop the applications of the session, for example a dashboard or a gateway.

## Decision

The graphical shell locks the session when the screen turns off. The applications continue to run. The session opens after the password of the same account is correct.

- **Choice.** The lock is off by default. Each user selects it in Settings, below **Turn screen off after**. The file `.session_lock` in the home directory of the user holds the choice: the lock is on when the file exists. An error other than a missing file locks the session. The Cargo feature `session-lock` of `xila-graphical-shell` enables the lock and the switch in Settings. It is off by default.
- **Session.** The lock hides each child of the active screen except the status bar and its form. It does this again in a callback of the display at the start of each refresh (`LV_EVENT_REFR_START`), only while the session is locked. LVGL sends no event when an object becomes visible, but it then starts a refresh. Thus a dialog or a list that opens later is never drawn. LVGL gives no press to a hidden object, and Core closes the on-screen keyboard of a hidden text input.
- **Keypad.** The form has its own input group. A callback on each keypad gives the group back to the form before LVGL uses the key, because a Core dialog that opens takes the keypad.
- **Shell.** The shell deletes its gesture and key callbacks for the time of the lock, and hides the home indicator and the name of the application.
- **Password.** The form is the login window with a fixed user name. `shell_authentication::run_as_root` calls the login check, because the session cannot read the account records. The failures count in the retry limit of the login. The password field becomes empty when the screen turns off again.
- **Account without a password.** A session must never stay locked because no password can open it. Settings refuses the lock for an account without a password and shows the reason. If the password is removed later, one touch on **Unlock** opens the session.
- **Notifications.** A banner of the shell must stay hidden while the session is locked, because its text belongs to the session and it is on the top layer, above the lock. This rule applies to the banner of record 0096 and to each object that the shell puts on the top layer.
- **New start of the shell.** The locked account is a static value of the shell crate. A new shell shows the lock form for this account. A restart of the device shows the normal login.

## Alternatives that were rejected

- Log out. It stops the applications.
- One choice for the device in `/configuration/system/`. Only an administrator can write it, so it needs a second rights check, and the panel in the factory has one account. An image can contain the file for its account.
- A new field in the appearance record of Core. The record is a format of Core, and the choice has no effect in Core.
- A cover on the top layer of LVGL, or a second LVGL screen. The on-screen keyboard of Core observes only text inputs of the active screen, and the status bar is on it.

## Impact on the design priorities

- RAM: a few bytes of static data and of shell state, by an estimate from the source. While the session is locked, the form and one input group are in memory, and the state of the shell gestures is not.
- Flash memory: more than 1 KB by an estimate from the source, so the feature is off by default.
- CPU time: one comparison in each pass of the shell. One file lookup when the screen turns off. The callback of the display exists only during the lock.
- Security: a person without the password gets no display and no input of the session.

## Limits

- After three wrong passwords, the delay of the login also applies to an account whose password was then removed. The delay is at most five minutes. An account whose login is disabled, or that is deleted, stays locked until the device restarts.
- The shell reads the state of the screen each 50 ms. If the shell does not run for the whole time that the screen is off, the session does not lock. This limit is accepted. [Core issue 1559](https://github.com/xila-project/core/issues/1559) has the options that remove it.
- A screen without brightness control never turns off, so it never locks. **Never** in **Turn screen off after** has the same effect.
- The serial console is a separate session. The lock does not cover it, and does not cover a development debugging connection. Between the end of a shell and the start of the next one, a new window is visible.
- A native application is trusted. It can load another LVGL screen or use the top layer. A WebAssembly guest cannot: each object that it creates needs a parent that it owns. It can open the list of a dropdown, which is a child of the screen, and the lock hides this list. An object that opens during the lock can get a touch before the next refresh. It is not drawn.
- A list that is open at the start of the lock, or opens during it, and closes before the unlock is visible again after the unlock. The next touch on the list closes it. A keypad that is connected during the lock goes to the form in the next pass of the shell.
