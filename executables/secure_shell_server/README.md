# SSH server

`secure_shell` opens a Xila shell session over the network. The clients are the SSH clients that a user already has, for example OpenSSH. [Decision record 0103](../../documentation/decisions/0103-offer-remote-access-with-an-ssh-server.md) has the reasons, the threat model and the measurements.

A board mounts `SecureShellExecutable` at `/applications/executables/secure_shell` and calls `run` in a root task after the start of the network. The board selects the Cargo feature. Without it, the firmware has no code of the server. With it, the server is off until an administrator enables it.

## Use

An account of the `sudo` group controls the server. Each command acts at once and stays after a restart:

| Command | Effect |
|---|---|
| `sudo secure_shell enable` | Accept connections on port 22. |
| `sudo secure_shell disable` | Refuse new connections. The open sessions continue. |
| `sudo secure_shell disable --now` | Also end the open sessions. |
| `sudo secure_shell enable passwords` | Also accept the passwords of the accounts. |
| `sudo secure_shell disable passwords` | Accept keys only. This is the initial state. |
| `sudo secure_shell fingerprint` | Show the fingerprint of the host key. |
| `sudo secure_shell renew-host-key` | Replace the host key. Each client then reports a changed key. |
| `secure_shell status` | Show the settings, and whether the server accepts connections. |

Without a network, the server waits and tries again each 2 seconds. It accepts connections after the network comes or comes back, without a command. After an error of the host key, for example a damaged file, it waits for the next command.

Each user puts the public keys in `~/.ssh/authorized_keys`, one Ed25519 key on each line, without options, at most 4096 bytes. The user or root must own the file and its directories, and no other account can have write permission:

```sh
mkdir /users/alice/.ssh
echo ssh-ed25519 AAAA... > /users/alice/.ssh/authorized_keys
chmod 700 /users/alice/.ssh
chmod 600 /users/alice/.ssh/authorized_keys
```

From a computer, with the address of the device:

```sh
ssh alice@ADDRESS
ssh alice@ADDRESS "cat > /users/alice/file" < file
ssh alice@ADDRESS "cat /users/alice/file" > file
```

## Files

A factory reset removes these files, because their names start with `owner-`.

| File in `/configuration/system` | Content |
|---|---|
| `owner-secure_shell_host_key` | Private host key. The device makes it when the server first accepts connections. Only root can read it. |
| `owner-secure_shell_enabled` | Its presence enables the server. |
| `owner-secure_shell_passwords_enabled` | Its presence permits passwords. |

A copy of the storage contains the host key. After you copy the storage of one device to another device, run `sudo secure_shell renew-host-key` on the copy.

## Limits

- The client needs the cipher `chacha20-poly1305@openssh.com`. OpenSSH, PuTTY and Dropbear have it. A client without it, for example Paramiko, cannot connect. The other ciphers are absent because of their size.
- Two connections at the same time, one session for each connection.
- Before the sign-in: 8 KB of input, one key exchange, 12 keys that a client shows, six refusals, 15 seconds to the key exchange and 60 seconds in total.
- One connection without a sign-in for each address. After a connection without a sign-in, the address waits one second. After a loss of the link during a sign-in, a new connection from the same address can thus need 60 seconds.
- One new client with an unknown address each 500 ms. The server knows the addresses of the last two sign-ins until it restarts.
- A new client replaces the oldest connection without a sign-in, but not one of a known address. Two such connections can thus refuse new clients for 60 seconds. A session never gives way.
- After the sign-in, a client has 30 seconds to ask for a shell or a command. `ssh -N` thus ends after 30 seconds.
- The name of an account has at most 31 bytes, and a command about 1950 bytes. A longer one ends the connection. Send a long text as the input of the command.
- In a terminal, a program that does not read has 256 bytes of input that wait. After one second, the server discards the bytes that follow. Control+C interrupts the program and also discards the bytes that wait.
- Without a terminal, no byte is discarded. While the program does not read, the server sees that the client is gone, but it answers no other request. A client with `ServerAliveInterval` then ends the connection. When about 1 KB of packets wait, the server also does not see that the client is gone. In this state, it ends the session when the program takes no input for 5 minutes, also if the client is still there. Use `ssh -n` for a long program that reads no input.
- A session ends after 30 minutes without input or output. A client without a network ends after 90 seconds.
- A program that ignores a stop request keeps the place of its session until it ends. A new client then replaces a connection without a sign-in, if there is one.
- Each connection needs a free block of 24 KB in the heap when it starts, in addition to one for each other connection that starts. A connection starts until its shell or command writes output or takes more than 256 bytes of input. Without it, the server refuses the client. The check covers one new session and not the programs that run in it. An allocation that fails later restarts the device.
- Root and the accounts with a disabled login cannot sign in.
- A session gets `User`, `HOME`, and the values of `PATH`, `Host` and `TZ` of the device.
- No SFTP, no `scp`, no port forwarding, no agent forwarding and no size of the terminal.
- The error output of a command goes to the standard output of the client.

## Cargo features

- `post-quantum-key-exchange`: the key exchange `mlkem768x25519-sha256`. One key exchange then uses about 32 KB of stack, and not about 9 KB. The main stack of the WT32-SC01 Plus has 53 KB, and nobody has measured the largest use of the other code on it. Do not enable this feature on a board without that measurement.

Control+C needs the feature `terminal-interrupt` of `xila-command-line-shell`. The server enables the other parts itself.
