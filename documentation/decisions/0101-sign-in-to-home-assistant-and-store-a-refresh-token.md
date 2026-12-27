# 0101. Sign in to Home Assistant and store a refresh token

- Status: Proposed
- Date: 2026-12-26
- Source: [Applications issue 793](https://github.com/xila-project/applications/issues/793), option 5
- Crates: `xila-home-assistant`
- Review trigger: Home Assistant creates a long-lived access token over HTTP or supports a login on another device, or the HTTP devices support WebSocket.

## Context

The first setup needed a long-lived access token of about 183 characters, about
300 taps on the screen. Home Assistant has a documented login interface that
its own web page uses.

## Decision

- **Sign-in.** The user types the user name and the password one time. The
  application uses `POST /auth/login_flow` and `POST /auth/token`, with the
  second factor when the user has one. The typed token stays as the second way.
- **Refresh token.** The token file holds `refresh:` and the refresh token. It
  replaces the long-lived access token, so the device stores one secret, as
  before. An access token cannot hold a colon, so the two forms are different.
- **Renewal.** The access token stays in memory. The application renews it after
  half of its lifetime. It does not wait for a 401 answer, because Home
  Assistant counts each one as a failed sign-in and can ban the address.
- **Refusal.** When Home Assistant refuses the stored token, the application
  sends no request with it until the user chooses the reload button or gives
  another token or another server. The rule is the same for a refresh token and
  for a long-lived access token. After a 401 answer, a sign-in first gets one
  new access token, because a change of the clock of the server also ends the
  present one. A network fault or an answer of a proxy is not a refusal. The
  refusal is only in memory, so each start of the application makes one more
  refused request.
- **Server.** The password, the code and the tokens go only to the server that
  the user typed for them.
- **Client identifier.** It is `https://www.xila.dev/`, not the address of the
  server. The user can then find the device in the list of refresh tokens. The
  redirect address is the same, so Home Assistant makes no request to it.
- **Password.** It is not stored or logged. The application overwrites its
  copies with `zeroize`, which was already in the lock file.

## Alternatives that were rejected

- A long-lived access token from the command `auth/long_lived_access_token`. It
  exists only over WebSocket. The HTTP devices refuse the answer 101, and the
  TCP device of a guest has no Transport Layer Security. It would thus work only
  with `http://`, and needs a WebSocket client. Its name must also be different
  for each device of a user.
- The address of the server as the client identifier. The device then looks like
  a browser session in the list.
- A renewal after a 401 answer. Each one creates a notification in Home
  Assistant, every 30 minutes.
- A code page or a QR code. Both need a server on the device or on the Internet.

## Impact on the design priorities

- Flash memory: the optimized module with the English texts grows from 148113
  to 164044 bytes (+15931). A module holds one language. The firmware does not
  change.
- RAM: the module starts with 44944 bytes instead of 44192 (+752). The
  refresh token and the access token need about 330 bytes more on the heap
  (calculated). The peak is not measured. The limit stays 256 KiB.
- CPU time: one more request each 15 minutes, only when the application sends
  requests.
- Security: with `http://`, a device that reads the network traffic can read
  the password, not only the token. The settings show this. A refresh token ends
  after 90 days without use, and a long-lived access token after 10 years.

## Limits

The sign-in supports only the users of Home Assistant itself. The HTTP device
and the text field of the host hold copies of the password for a short time, and
do not overwrite them.

The application does not delete a refresh token on the server. **Delete**,
another sign-in, and **Cancel** after a sign-in each leave a token that ends
after 90 days without use. A request to delete it would make **Cancel** wait for
the network, and adds code to the module.
