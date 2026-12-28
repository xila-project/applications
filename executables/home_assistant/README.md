# Home Assistant

Home Assistant shows and controls
[Home Assistant](https://www.home-assistant.io/) entities on a Xila device,
for a wall screen in a smart home. It is a WebAssembly application: it is
updated through the storage image or a package, without rebuilding the
firmware.

![Home Assistant settings with the server and token fields](screenshots/main.png)

The device talks to the Home Assistant REST API over the network. It is set
up from its own settings screen: the URL of the server, a sign-in with a user
name and a password, and the entities to show. A long-lived access token can
replace the sign-in.

## Screen

- **Header:** the application title, the time since the last refresh or the
  error of the last refresh (no network, token refused, entity missing), a
  reload button, and a settings button.
- **Cards:** one per configured entity, in the configured order: three per
  row on wide windows, two on narrow ones. A media player card spans the
  whole row, because it holds five controls. Each card shows the friendly
  name of the entity, its value, and its controls.
- **Controls, by domain:**
  - `light`, `switch` and `input_boolean`: a toggle button, which calls the
    `toggle` service;
  - `scene` and `script`: a turn on button, which calls `turn_on`;
  - `sensor` and `binary_sensor`: the value with its unit
    (`attributes.unit_of_measurement`), without controls;
  - `media_player`: the current title and artist
    (`attributes.media_title`, `attributes.media_artist`), the state with the
    volume in percent, and the previous, play or pause, next, volume down and
    volume up buttons, which call `media_previous_track`, `media_play_pause`,
    `media_next_track`, `volume_down` and `volume_up`;
  - `climate`: the present temperature
    (`attributes.current_temperature`) with the state, and the target
    (`attributes.temperature`) between a minus and a plus button. The target
    stays between `attributes.min_temp` and `attributes.max_temp`, in steps of
    `attributes.target_temp_step`, or else 0.5 degrees (1 degree when
    `attributes.temperature_unit` is `°F`). The application calls
    `set_temperature` with the last value, 0.8 seconds after the last tap. A
    mode with a temperature range shows the range and disables the buttons.
    There is no control for the mode or the presets;
  - `cover`: the state, and the open, stop and close buttons, which call
    `open_cover`, `stop_cover` and `close_cover`. A button that
    `attributes.supported_features` does not declare is hidden. There is no
    control for the position or the tilt.
  - Any other domain shows its value only.
- **Refresh:** on the configured period, after each action, and when the
  reload button is tapped.
- **Errors:** the header shows the error of the last refresh, and each card
  shows its own error. A server that cannot be reached shows a network error,
  a refused token shows the 401 error, and an entity that does not exist
  shows the 404 error on its card. The application keeps running. After a
  network error, the periodic refresh continues. After a refused token, it stops,
  because Home Assistant counts each refused request as a failed sign-in and can
  ban the address of the device. Choose the reload button for one new attempt, or
  give another token or another address in the settings.

## Settings

The settings button in the header opens the settings screen. It also opens by
itself when the configuration or the token is missing. While it is open, the
header and the cards hide, so the screen gets the whole window. The screen
holds:

- **Connection:** the base URL of the Home Assistant server and the refresh
  period in seconds;
- **Sign in:** the user name and the password of a Home Assistant user, and the
  code of the second factor when Home Assistant asks for it. See
  [Signing in](#signing-in). The section is hidden while a token is set.
  **Replace** shows it again;
- **Advanced:** the long-lived access token. A saved token is never shown
  again: the settings show "Token set" with **Replace** and **Delete** actions.
  **Replace** opens an empty field, and the saved token stays until you save
  another one. **Delete** removes the saved token when you save. Show and Hide
  act only on the text that you type, and the token is never logged. **Import
  from file** opens the system file browser. It starts at
  `/media/sd_card/home_assistant_token.txt` if the SD card directory exists,
  or at the root of the filesystem. Import trims and validates the
  first non-empty line of the selected file. The imported token does not go
  into the field. Choose **Save** to store it. The source file stays unchanged. Cancelling the file browser
  keeps the token and the other settings unchanged;
- **Entities:** the ordered list of entity identifiers, with buttons to add
  an identifier by hand, remove an entry, and move an entry up or down. An
  "add from the server" button opens a picker that lists the areas of the
  Home Assistant installation, then the entities of a chosen area (and the
  entities without an area), each with a switch to add it. The picker reads
  the list through the `POST /api/template` endpoint with the token, so the
  token must belong to an administrator account. The picker does not
  download all the states of the installation.

Saving writes the `token` file and then `configuration.json`, each atomically
(a temporary file, then a rename), and returns to the cards.

A saved token stays with its server. If the scheme, host, port or base path of
the URL differs from the saved configuration, you must sign in or give the token
again, before you save and before the picker reads from the server. This also applies
to an imported file that holds the saved token.

## Files

The WebAssembly runner gives each application a private configuration
directory for each user, created with owner-only permissions (`0700`) and
passed in `XILA_APPLICATION_CONFIGURATION`. Installed from its package, the
directory is `/users/<user>/applications/dev.xila.home-assistant/configuration`.
It holds:

- `configuration.json`: the URL of the Home Assistant server, the refresh
  period in seconds, and the ordered list of the entity identifiers to show;
- `token`: the token alone, on one line: printable ASCII without spaces, at
  most 512 bytes. `refresh:` and a refresh token come from a sign-in. Any other
  text is a long-lived access token. A file that holds anything else is
  treated as having no token, since the token is sent in a request header.

A hand-written configuration looks like this:

```json
{
  "url": "http://192.168.1.20:8123",
  "refresh_seconds": 30,
  "entities": [
    "light.living_room",
    "switch.pump",
    "input_boolean.guest_mode",
    "scene.movie_night",
    "script.morning",
    "sensor.outdoor_temperature",
    "binary_sensor.front_door",
    "media_player.television"
  ]
}
```

The fields are:

- `url` (required): the base URL of the server, starting with `http://` or
  `https://`, with an optional port and sub-path, such as
  `https://homeassistant.example.com:8123`. Use an IP address or a name that
  the DNS server of the network knows. The device usually cannot resolve
  `homeassistant.local`, the default name of Home Assistant
  ([core#1374](https://github.com/xila-project/core/issues/1374));
- `refresh_seconds` (optional, 30 by default, at least 10): the period
  between two refreshes;
- `entities` (required): the entity identifiers to show, in order, such as
  `light.living_room`. Each identifier holds a domain and an object
  identifier, in lowercase, separated by a dot. At most 24 entities show.

### Signing in

1. Enter the URL of the server, the user name and the password, then choose
   **Sign in**. **Save** and **Add from the server** also sign in first when a
   password is in its field.
2. If the user has a second factor, enter its code, then choose **Sign in**
   again. Home Assistant accepts the code for 5 minutes.
3. Add the entities, then choose **Save**.

The device uses the
[login interface](https://contributors.home-assistant.io/core/internals/auth-api/) of Home
Assistant to get its own refresh token. **Save** stores only this token. The
device exchanges it for an access token of 30 minutes, which stays in memory.

- **Which users:** the users of Home Assistant itself. The sign-in does not
  support other login providers, such as `command_line` or
  `trusted_networks`. Use a long-lived access token for them.
- **Wrong password:** Home Assistant shows a notification for each failed
  sign-in. If `login_attempts_threshold` is set, it bans the address of the
  device after this number of failures. To remove the ban, delete the address
  from `ip_bans.yaml` and restart Home Assistant.
- **Expiry:** Home Assistant 2024.2 and later deletes a refresh token that was
  not used for 90 days. The device then shows an error and stops its requests.
  Sign in again in the settings.
- **Tokens that stay on the server:** the application does not delete a refresh
  token on the server. A sign-in without **Save**, a second sign-in, and
  **Delete** each leave one in the list. It ends after 90 days without use, or
  when you delete it there.
- **A lost device:** in Home Assistant, open **Profile**, then **Security**,
  then **Refresh tokens**, and delete the entry `https://www.xila.dev/`. All
  devices of the user have the same name in this list. The creation date and the
  last address identify one device. This access ends immediately.

### Creating a long-lived access token

1. In Home Assistant, open **Profile**, then **Security**, then **Long-Lived
   Access Tokens** (at the bottom of the page) and choose **Create Token**.
2. Give the token a name, such as `xila`, and copy it. The token shows once:
   keep it in a safe place.

To revoke it later, delete it under **Profile -> Security -> Long-Lived
Access Tokens**; the application then gets a 401 answer, shows the token
error and stops its requests.

### Reading the token from an SD card

Only the WT32-SC01 Plus has a microSD slot. The card must hold LittleFS: a
FAT card is not mounted. The firmware probes the card once, at boot, and
mounts it at `/media/sd_card`, so insert the card before starting the
device. The card must be formatted as LittleFS by Xila; see the board
documentation in xila-project/platforms for how to format it. Then put the
token in
`/media/sd_card/home_assistant_token.txt` on the card, for example from a
computer. In the settings, choose **Import from file** and select that file.

### Writing the files over the serial shell

Start Home Assistant once, so that the runner creates its directory. Then,
with Platforms' `tools/dev/serial_shell.py`, log in as the user who runs the
application and write the files. The shell supports `>` redirection, which
creates or truncates the file. Single quotes keep the JSON literal:

```text
cd /users/<user>/applications/dev.xila.home-assistant/configuration
echo '{"url": "http://192.168.1.20:8123", "refresh_seconds": 30, "entities": ["light.living_room", "sensor.outdoor_temperature"]}' > configuration.json
echo '<token>' > token
chmod 600 token
```

Keep the token out of shell history files and transcripts on the computer
that sends it: feed the command from a private file.

## Security

The token travels in an `Authorization: Bearer` header on every request. The
refresh token travels only when the device gets a new access token.
No token is written to logs or error messages.

The application sends the password one time and never stores or logs it. It
overwrites its own copies after use. The HTTP device of the system and the text
field also hold copies for a short time. The application cannot make sure that
these are overwritten.

The settings screen does not show a saved token, and does not send it to a new
server. The code of the second factor goes only to the server that asked for
it. The file sits in the owner-only configuration directory. The settings have
no lock: a person at the
screen can still change the entity list, delete the token, or import a file
that the user can read. After **Delete** and **Save**, the application no
longer knows the old token, so it accepts a copy of it for any server. Remove
token files from removable media after the import. A URL that starts with
`http://` sends the password and the tokens unencrypted, and any device that
reads the network traffic can use them: use it only on a network you trust.
A separate Home Assistant user for the devices limits the damage. A user that is
not an administrator can sign in, but cannot use the entity picker.

Use an HTTPS endpoint and a platform build that verifies server
certificates. The network device checks the name from the Home Assistant
URL.
For a private certificate authority, ask the system administrator to
install its trust anchor. The configured trust store publisher must sign
the anchor file. The browser uses its own certificate trust store.
Older builds affected by
[Platforms #186](https://github.com/xila-project/platforms/issues/186)
can expose the token to a server that impersonates Home Assistant.

## Memory

Xila targets devices with 256 KB of RAM. Each state answer is read as a
stream through a small buffer: only the shown attributes are kept, a
response longer than 2 MiB is refused, and at most 24 entities show. One
request is sent per entity, at each refresh and after each action. The
answers of the template endpoint are bounded to 64 KiB as well.

## Development

```sh
cargo test -p xila-home-assistant
cargo clippy --target wasm32-wasip1 -p xila-home-assistant -- -D warnings
mise run build:applications
```

The library (`src/lib.rs`) holds the configuration, the Home Assistant
requests and their streaming parsers, the entity states, the service calls,
the entity picker and the storage, and is tested on the host with fixtures
in `tests/fixtures`. The user interface (`src/interface.rs` and
`src/settings.rs`) only builds for the guest, and is exercised by the Wasm
host test `executables/wasm/tests/home_assistant.rs` against a scripted
device.

## Design decisions

- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0013. Link guests with byte-sized memory pages and a 32 KiB stack](../../documentation/decisions/0013-byte-pages-and-32kib-stack.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0016. Share the JSON and HTTP response readers of the guests](../../documentation/decisions/0016-shared-wasm-response-readers.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0036. Build released guests with a standard library for size and abort on panic](../../documentation/decisions/0036-standard-library-for-size-and-immediate-abort.md)
- [0101. Sign in to Home Assistant and store a refresh token](../../documentation/decisions/0101-sign-in-to-home-assistant-and-store-a-refresh-token.md)
- [0106. Share the interface code of three applications](../../documentation/decisions/0106-share-the-interface-code-of-the-applications.md)
