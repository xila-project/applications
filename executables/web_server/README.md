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
builds `thumbv7em-none-eabihf` and `riscv32imac-unknown-none-elf` too.

The firmware must load native programs. The native example does it with its
feature `native-executables`. On a board, only developer firmware does it, with
the features `native-dev` and `services`. No board has run this service yet. The
build does not support Xtensa processors, for example the ESP32-S3.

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
- a request head with more than 1024 bytes or more than 16 fields;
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

- The service has no login and no encryption: each device on the network can
  read each file of the site.
- It listens on port 80 of all IPv4 addresses of one network interface, the
  first one that is up. A device with Ethernet and Wi-Fi does not serve both,
  see [Core issue 1582](https://github.com/xila-project/core/issues/1582). If
  the interface goes down, the service moves to another one after 30 seconds at
  most, counted from the last client.
- It serves one client at a time. One more client waits, and Xila refuses the
  others. A page that loads many files can miss some of them, so put styles and
  scripts in the page.
- A client has 5 seconds to send its request, and then 5 seconds to take each
  part of the answer. A silent client holds the service for 5 seconds. The
  complete exchange has 60 seconds. After a limit, the connection ends with a
  reset, and the size in the answer is larger than the received part.
- A client that takes less than about 200 bytes each second can lose the end of
  the answer, see [Core issue 1586](https://github.com/xila-project/core/issues/1586).
- `/status` does not contain the free memory, because Xila does not give it to
  a native program, see [Core issue 1583](https://github.com/xila-project/core/issues/1583).
- The service writes a message only if it cannot start.

## Memory

The program allocates no memory itself. The fixed parts are:

| Part | Native example (bytes) | Espressif developer firmware (bytes) |
|---|---:|---:|
| Stack of the program | 262144 | 16384 |
| Socket buffers of the client | 2048 | 2048 |
| Socket buffers of the listener, or of the client that waits | 2048 | 2048 |
| Image of the program | 17024 | 10664 |
| Total | 283264 | 31144 |

The size of the image is from the x86-64 and RISC-V builds of 2026-12-26. The
Espressif firmware puts the image in an area of 48 KiB that it always reserves.
During the start, Xila also holds the file of the program in RAM: 14616 bytes for
x86-64 and 11648 bytes for RISC-V.

These parts are not measured yet:

- the states of the two sockets and the state of the process;
- the small handles that Xila allocates for each request, for example for an
  open file. Xila releases them at the end of the request.

A connection that ends with a reset can keep its buffers for at most 15 seconds
more.
