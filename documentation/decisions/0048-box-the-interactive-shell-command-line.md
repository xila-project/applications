# 0048. Box the command line of the interactive shell

- Status: Accepted
- Date: 2026-12-12
- Source: Recorded ([Issue 491](https://github.com/xila-project/applications/issues/491))
- Crates: xila-command-line-shell
- Amends: [0035](0035-box-shell-command-execution.md), which rejected boxing authentication
- Review trigger: The flash of a board becomes the limit (option b below saves 1.2 KB on the Nano build and 3.8 KB on the WT32 build), or the stack at the shell poll is measured and has 1 KB to spare (option b+ below).

## Context

The shell task is one future. The future is one heap block with the size of its largest state, and the shell keeps the block for its full life. Decision 0035 boxed the execution of one line in `main_stream`. The interactive loop (`main_interactive`, feature `line-editing`) still awaited `execute_line` in the shell future. The WT32 boards and the Terminal application use that loop. Each of their shells kept 2,728 bytes for a command line while it waited for a key.

The dispatcher of the built-in commands (`dispatch_user_command`) is not on the path of the idle future. Its future is 976 bytes, and `sudo` (1,488 bytes) and the launch of an external command (1,384 bytes) are larger states of `run_arguments`.

## Decision

- `main_interactive` boxes the future of `execute_line`, as `main_stream` does.
- `Shell::main` boxes the future of `authenticate`. Login runs once.
- `Shell::new` is a plain function that returns an `async move` block. An `async fn` stores each argument two times in its future, and the standard streams are 272 bytes.
- The dispatcher keeps awaiting the built-in commands inline.

## Impact on the design priorities

Setup: measured on 2026-12-12 with Applications `248e64e` and Core pull request 1224 (`2e911913`), Rust 1.100.0, `-Zprint-type-sizes`, `thumbv7em-none-eabihf`. The sizes on `xtensa-esp32-none-elf` differ by 16 bytes or less. Flash is `.text` of a linked probe that calls `ShellExecutable::main` (`release-embedded`). The Nano build uses `--no-default-features`. The WT32 build adds `completion`, `history`, `line-editing`, `time-commands`, `network`, `wifi-command` and `time-zone-command`. No number comes from hardware. Type sizes: `RUSTC_BOOTSTRAP=1 cargo rustc --release --target thumbv7em-none-eabihf -p xila-command-line-shell -- -Zprint-type-sizes`, with `arm-none-eabi-gcc` on `PATH` for `littlefs2-sys`. The probe of these flash figures was not committed. `tools/size_probe` replaces it for new figures ([issue 495](https://github.com/xila-project/applications/issues/495)). Its figures do not compare with these.

| Future or section | Before (bytes) | After (bytes) |
| --- | ---: | ---: |
| Shell task block, Nano build | 1,552 | 992 |
| Shell task block, WT32 build | 3,600 | 1,440 |
| `.text`, Nano build | 225,152 | 225,192 |
| `.text`, WT32 build | 335,556 | 335,756 |

- RAM: an idle WT32 shell holds 2,160 bytes less, and an idle Nano shell holds 560 bytes less. A WT32 board runs two shells. A command line allocates 2,728 bytes while it runs, so the peak heap of a WT32 shell grows by 568 bytes (4,168 against 3,600). Each login attempt allocates 816 bytes and frees them before the next attempt, so the peak does not grow.
- Flash memory: +200 bytes in the WT32 build and +40 bytes in the Nano build.
- CPU time: one allocation for each command line in the interactive loop and one for each login attempt.
- Security and stability: no check changes. Before, the 2,728 bytes of a command line were reserved when the task started. Now each command line needs a contiguous 2,728-byte block, so on a fragmented heap a command can fail to allocate, and `handle_alloc_error` panics, where it could not before. Decision 0035 accepted the same tradeoff for `main_stream`.
- Maintainability: `Shell::new` needs a lint exception, as `execute_inner` in Core does (Core 0368).

## Alternatives that were rejected

- `#[inline(never)]` on each `execute`. It changes no future, because the command futures stay fields of the dispatcher. It costs 1,632 bytes of flash in the WT32 build.
- Box the future of each built-in command (option b). It reduces the dispatcher future from 976 to 248 bytes and the flash by 1,200 bytes (Nano) and 3,812 bytes (WT32). It does not change the idle size or `execute_line`. It adds one allocation for each command, up to 920 bytes, to the peak heap.
- Box also `sudo` and the external launch (option b+). It reduces `run_arguments` to 360 bytes, `execute_line` to 1,536 bytes and the block of a script shell from 2,888 to 1,696 bytes. The poll of `run_arguments` then has a 944-byte stack frame, against 36 bytes. Decision [0074](0074-keep-rare-shell-states-in-blocks-of-their-own.md) later accepted both options.

## Consequences

The shell task block is now the state that awaits `Shell::main` (368 bytes in the Nano build and 816 bytes in the WT32 build), the 336-byte `Shell` and the 272-byte `Standard` argument, which the block holds two times. A placeholder task identifier in `Shell` would remove the duplicate. The heap of an idle prompt is not measured on a board.
