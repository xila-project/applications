# Web Server

This package serves the files of one directory over HTTP, and a small status
page. It is a service: it starts with the device, and has no screen and no
shortcut. The program is native, so a package works on one type of processor.

## Installation

No release contains this package yet. Build it, and sign it with your own key.
Keep `package.seed` secret, because it can sign other packages:

```sh
mise run build:native
CI_APPLICATION=web_server CI_PACKAGE_STAGING=target/web-server \
  CI_WASM_DIRECTORY=target/x86_64-unknown-linux-gnu/release-wasm \
  mise -E ci run ci:stage-package
xila-package key generate package.seed package.pub
xila-package bundle build target/web-server target/web-server-bundle --signing-key package.seed
xila-package bundle archive target/web-server-bundle web-server.xpk
```

This package is for the native example of Platforms on a computer with an
x86-64 processor. For another processor, use the directory of its target, and
set `target` in the staged `xila-package.json` before `bundle build`. The task
builds `thumbv7em-none-eabihf` and `riscv32imac-unknown-none-elf` too. The
firmware must load native programs, and no board does this today.

Copy `web-server.xpk` and `package.pub` to `/temporary` on the device. Then open
a shell as root. The administrator must approve the service and its right to
listen on the network with `--allow-services`:

```sh
sudo command_line_shell
package install --allow-services --public-key /temporary/package.pub /temporary/web-server.xpk
reboot
```

At its first start, the service creates the directory of the site. Only root
and the user of the service can open it. Xila empties `/temporary` at each
start, so copy the files of the site to it after the restart. Then open the
shell as root again:

```sh
cp /temporary/index.html /users/service.dev.xila.web-server/site/index.html
```

The service reads a file for each request, so a new file needs no restart.

## Requests

| Target | Answer |
|---|---|
| `/` | `site/index.html` |
| `/pages/a.html` | `site/pages/a.html` |
| `/status` | `{"seconds_since_start":123}`, the time since the start of the device |

Each other request gets the answer 404 without a body. This applies to:

- a method other than `GET` and `HEAD`;
- a request head with more than 1024 bytes or more than 8 fields;
- a target with `%`, `\`, `?`, a zero byte or an empty segment, or with a segment that starts with `.`;
- a directory, and a file or a directory behind a symbolic link.

Thus use file names without spaces and accents. The names `status` and
`show-version` are free in the site, but `/status` never shows a file.

The media type comes from the extension: `.html`, `.css`, `.js`, `.json`,
`.txt`, `.svg`, `.png`, `.jpg` or `.ico`. A browser downloads each other file.

The version of Xila shows an attacker which defects exist, so `/status` does
not contain it. To add it, create the file `show-version` beside the directory
`site`. The service does not read its content:

```sh
echo yes > /users/service.dev.xila.web-server/show-version
```

## Limits

- The service listens on port 80 of all IPv4 addresses. It has no login and no
  encryption: each device on the network can read each file of the site.
- It serves one client at a time. One more client waits, and Xila refuses the
  others. A page that loads many files can miss some of them, so put styles and
  scripts in the page.
- An exchange has 5 seconds, from the connection to the last byte. A silent
  client holds the service for this time. A large file on a slow network does
  not arrive completely. The connection then ends with a reset, and the size in
  the answer is larger than the received part.
- Some browsers send more than 8 fields, for example when they load a page
  again without their cache. They get the answer 404.
- `/status` does not contain the free memory, because Xila does not give it to
  a native program.
- The service writes a message only if it cannot start.

The program allocates no memory. It uses one buffer of 1024 bytes on its stack
for the request and for the parts of the answer. A connection also has two
buffers of 1024 bytes in Xila, and one more client can wait with two others.
