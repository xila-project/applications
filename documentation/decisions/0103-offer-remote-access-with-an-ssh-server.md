# 0103. Offer remote access with an SSH server

- Status: Accepted
- Date: 2026-12-27
- Source: [issue 535](https://github.com/xila-project/applications/issues/535)
- Crates: `xila-secure-shell-server`, `xila-shell-authentication`
- Review trigger: the server gets SFTP or port forwarding, a board needs more than two connections, `sunset` has no maintainer, or the fleet service gives a remote shell.

## Context

A person needs a shell on a device that has no cable to a computer. The shell
must have the rights of the account, and the client must exist on each computer
and phone already.

## Options

Flash is the increase of a Thumb probe with the network stack. The first line
is the choice.

| Option | Flash | Reason |
|---|---:|---|
| `sunset` at a commit after 0.6.0, curve25519 | 91,144 | Memory-safe, no unsafe code, asynchronous, no allocation. OpenSSH connects. |
| The same with ML-KEM | 107,028 | One key exchange needs 31.7 KB of stack. A Cargo feature, off by default. |
| `sunset` 0.6.0 | 104,628 | ML-KEM cannot be off, and it adds a second version of `cipher` and `chacha20`. |
| `zssh` 0.5.0 | 28,568 | No terminal, no password, and one direction at a time. |
| Dropbear | not built | It needs `fork`, `exec`, `openpty`, `select` and `setuid`. TinySSH needs a process for each connection too. |
| wolfSSH | not built | GPLv3 or a commercial licence. |
| Console protocol over TLS | not built | Core has only the client side of TLS, and only `xila device` can connect. |
| Terminal in a web page | not built | The same TLS server, with a certificate that a browser does not trust. |
| The device calls a relay server | near zero | It needs a server and accounts. It is better for a fleet, and does not replace local access. |

## Decision

- **Off by default.** The board selects the Cargo feature. The owner enables the
  server on the device, and enables passwords separately. Port 22.
- **Keys.** Ed25519 only, for the host and for the users. The host key file
  names its algorithm. The device makes the key, so an image has none.
- **Cipher.** Only `chacha20-poly1305@openssh.com`, the first choice of OpenSSH.
  PuTTY and Dropbear have it too. AES-256 with its HMAC would cost 17 KB of
  flash. A client without this cipher, for example Paramiko, cannot connect.
- **Identity.** The server starts as root from the board, because it opens the
  device of a session, reads the key files and gives the session its account.
  The shell gets the group and the user before it starts. Its environment is new.
  Root cannot sign in. The privileged steps are in about 150 lines.
- **Limits before the sign-in.** The library reports no false signature, so the
  server counts bytes: 4 KB to the key exchange and 4 KB to the sign-in. This
  permits about 18 signature checks. A second key exchange ends the connection.
- **Places.** Two connections. One connection without a sign-in for each
  address, and a pause of one second for the address after it. A new client
  replaces the oldest connection without a sign-in, never a session. The pause
  belongs to the address: two clients could keep two paused places occupied.
- **Known addresses.** The server remembers the addresses of the last two
  sign-ins until it restarts. They never give way to another address, so an
  attacker cannot cause a pause of the owner. A known address still has the pause
  after an attempt that fails, because an attacker can have the same address.
- **Unknown addresses.** The complete server admits one of them each 500 ms,
  because an attacker can have many addresses. Known addresses do not wait.
- **End of a session.** After the end of a shell, its client has some time to
  close. The server already listens in this time, and a new client waits up to
  200 ms for the place. Without this, 20 of 40 commands that followed each other
  were refused while another session was open.
- **Two listening sockets.** A handshake occupies its socket for a round trip.
  With one socket, 11 of 20 sign-ins of the owner failed during a test with two
  silent clients. With two sockets, none failed. The second one costs 2.4 KB.
- **Wait for the network.** The server opens a listening socket only on an
  interface with a link, and no event reports the link. The server thus tries again
  each 2 seconds and writes one message for each change. The network task of an
  interface without a link already wakes each second. A socket that listens
  continues after a loss of the link and after a new address.
- **Buffers.** Each socket has 1,024 bytes for each direction. With a delay of
  10 ms in the network, a session then sends 21 KB each second and receives 27 KB.
  Buffers of 1,536 bytes give about 40 KB each second, and cost 1 KB more for each
  socket. `SOCKET_CAPACITY` in `server.rs` is the only value to change.
- **Time.** 15 seconds to the key proposal of the client, 60 seconds to the
  sign-in. The first limit does not include the answer to the key of the host,
  because OpenSSH asks its user about an unknown key at that point. The device
  sends a lost packet again after 1, 2 and 4 seconds. With a limit of 5 seconds
  and about 7 % of lost packets, the WT32-SC01 Plus ended 1 of 10 connections after
  5.3 seconds; a key exchange without a loss takes 0.07 to 0.17 seconds. A client
  that waits gives way to a new one, except in two cases, which end after 60
  seconds at the latest: a client from a known address keeps its place, and a
  second client with the same address is refused. The 120 seconds of the OpenSSH
  server would make an owner who lost the link wait too long. The server reads
  the bytes that wait before it ends a sign-in, so that a stall of the device does
  not refuse a client. A client that
  signed in has 30 seconds to ask for a shell or a command.
- **Input that no program reads.** The library has one queue for the input of a
  connection, so a program that does not read stops the input of its complete
  connection. A terminal discards the new bytes after one second, as a full
  terminal of Linux does, and Control+C continues to work. A command must not lose
  bytes, so it waits, and the server looks at the state of the TCP connection. It
  does not see the end of the client while the receive buffer of 1 KB is full:
  with 60 packets of 16 bytes, a lost client kept its place for more than 8
  minutes. The server thus looks at the buffer each 5 minutes in this state, and
  ends the session if it is full. A client that is still there also loses its
  session. A better correction, and an answer to keep-alive requests in this time,
  need a library that opens the window of a channel only after the program read its
  bytes.
- **Memory.** The buffers of a connection cannot report a full heap: the device
  restarts. Without a limit, a person without an account could cause this. The
  server thus refuses a client unless the heap has a free block of 24 KB for it,
  and one more for each other connection that has no shell yet. One connection used
  at most 16 KB until its shell was open, and 21.5 KB with a pipeline of three
  programs (see below). A block proves more than the sum of the free bytes, because
  the heap can be in small parts. The check covers one new session and not the
  programs that run in it: they can still fill the heap, as on the console.
- **Stop of the device.** The lifecycle waits 5 seconds for all tasks, and commits
  the storage only when no program has an open file. The board starts the server
  after it recorded its runtime services, so that the stop includes the sessions. A
  client that lost its network then has 500 ms for its last bytes, not 5 seconds.
- **Passwords.** The failures over the network have their own count, so that a
  remote client cannot refuse the console login. Each refusal takes one second,
  also for a locked account.

## Threat model

The table describes the limits of the server. It does not include a fault of the
library: a panic restarts the device and ends each session. This is the largest
risk of the choice.

| Person | Can | Cannot |
|---|---|---|
| On the network, without an account | Use 11 KB of heap for each of two connections. Cause one key exchange and about 18 signature checks for each address and second. If passwords are enabled, lock the network password login of a known account: three wrong passwords refuse it for 30 seconds, and more of them for up to 5 minutes. Keys and the console continue to work | Stop a session, or lock the login on the console |
| With many addresses | Use about half of the processor, and refuse a part of the sign-ins. See below | Stop a session, or take the place of a known address |
| With incomplete handshakes | Refuse new clients for as long as the attacker repeats them. With two packets each second, 2 of 55 sign-ins worked in 35 seconds | Stop a session: the open sessions continue |
| With the address of the owner, for example behind the same router | Refuse the sign-in of the owner: an address has one connection without a sign-in. The address stays known, but its pause limits the load to the load of one address | Stop a session |
| Between the client and the device | Stop the traffic | Read or change it, if the user compares the fingerprint at the first connection |
| With an account | Use both places | Get the rights of root without the password of `sudo` |
| With a copy of the storage | Act as the device | Act as it after `renew-host-key` or a factory reset |

**Many addresses.** The limit of the unknown addresses gives two key exchanges and
about 34 signature checks each second. This is 52 to 55 % of one processor in the
native example (debug build), with 5 and with 40 addresses. Without the limit, it
was 89 % and 100 %. On the ESP32-S3, it is also about half of the processor,
estimated from the instruction count.

Each new connection also occupies one of the two listening sockets for a round
trip, and a client that comes at that time is refused. An owner with a known
address was refused 27 times of 436 while four silent clients came back at once,
never two times in a row, and signed in 1 to 8 times of 10 while 5 or 40 addresses
came back each 10 ms. A new attempt can work at once. An owner with an unknown address, for example after a restart of the
device, competes with the attacker for the next 500 ms: 1 and 6 of 20 sign-ins worked in
two measurements. These values are for sign-ins with a key, which end quickly. A
person with an unknown address who types a password probably loses the place before
the answer, which takes one second.
Then use the console, or remove the attacker from the network.

With 40 addresses, a sign-in can also wait for some seconds: 19 of 187 needed more
than 3 seconds. The network stack knows the hardware addresses of 8 neighbors only,
and must ask again for the address of the owner. With 64 entries, 0 of 504 did.

**Accounts.** The time of the answer to a key request shows which accounts have a
key file. The medians were 23.1 ms with a key file, 20.7 ms without one, and 20.5 ms
for an invented name. The last two are close, but they can also show which accounts
exist. Each refused password has its answer after one second, so its time does not
show this.

## Alternatives that were rejected

- A user of its own for the connection. It limits a logic fault in the file
  access, not a memory fault or a panic, and costs 100 to 150 lines and 1 to 2 KB
  for each connection. Examine it again before SFTP or port forwarding.
- A WebAssembly guest. Cryptography in an interpreter is slow, a guest cannot
  listen, and a root part stays necessary.
- A command `serve` that runs the server in the shell. A server that `sudo`
  starts gives its mark to each session, and WebAssembly guests then refuse to
  run ([decision record 0009](0009-no-granted-identity-for-guests.md)).

## Impact on the design priorities

Firmware of the WT32-SC01 Plus of 2026-12-28:

| Build | Flash (bytes) | Static internal RAM (bytes) |
|---|---:|---:|
| Without the server | 2,732,549 | 350,492 |
| With the server | +155,652 | +520 |
| With the server and ML-KEM | +177,768 | +552 |

The server enables `terminal-interrupt`, which is about 7 KB of its flash. The
largest savings were:

| Change | Flash (bytes) |
|---|---:|
| No `trace!` and `debug!` output of the library | -29,332 |
| No AES-256 and HMAC | -17,248 |
| No `Debug` output of errors and packets in the library | -6,668 |

These changes did not help and are not in the server: algorithm names as constants
(+1,144 bytes), one shared function that starts the tasks (+1,120), and the side of
the connection as a constant (+576).

Used heap of the native example on 2026-12-28, in a debug build for a 32-bit
computer. The sizes on a board must still be measured:

| State | Increase |
|---|---:|
| Built in, off | 1.1 KB |
| Enabled, no client | 5.2 KB more |
| One client before its sign-in, at most | 10.3 KB more |
| One session until its shell is open, at most | 16 KB more |
| One session with an open shell | 12.4 KB more |
| One session with a pipeline of three programs, at most | 21.5 KB more |

- Processor: a sign-in needs about 94 ms on the ESP32-S3, and its longest step
  about 45 ms, estimated from the instruction count. The user interface stops
  for this step.
- Security: see the threat model.

## Limits

The server ran on the WT32-SC01 Plus. See the
[result of the test](https://github.com/xila-project/platforms/pull/924#issuecomment-8229553777).

The dependency is a fork of `sunset` with eight pull requests of the original,
which `Cargo.toml` names. One of them is merged. The fork also has four changes for
the size and two corrections, which the original does not have. Return to the
original when it has all of them.
