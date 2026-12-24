# 0063. Select the interactive shell for terminal interrupts

- Status: Accepted
- Date: 2026-12-23
- Issue: [Applications #572](https://github.com/xila-project/applications/issues/572)

## Context

A built-in runs in the shell task. A pipeline uses one task for each stage.
An external executable runs in a separate task. An administrator can start
a command as another user with `sudo`. Waiting for a command does not read
the console.

## Decision

With `terminal-interrupt`, select the interactive shell before each
foreground pipeline on a submitted line. Use its registration generation.
Clear the selection on return, including a launch failure. A parse failure
makes no selection. Use the original input even when a command redirects it.

A nested shell can replace and clear the selection. Only the outer shell
can select itself again with its own executor waker. It does this when it
starts the next pipeline, including after `&&`, `||` and `;`.

Each stage and executable joins the terminal interrupts of its parent.
The executable that runs under `sudo` joins after it receives its identity.
The shell never needs authority to signal another user's tasks. The task
that starts a background job does not join. Neither a script nor a pipeline
stage replaces the interactive shell's selection.

Consume only the interrupt, set status 130 and start a new prompt line.
Keep other stop signals pending. Leave the input mode under program control.

## Consequences

The shell uses the existing tasks and streams. It needs no extra reader
or pipe for terminal input. A terminal without this control keeps its
usual behavior. A command that ignores signals can continue to run.

Await each launch directly. Saving the future in a local variable can
increase the disabled build. On 2026-12-24 the STM32F746G Discovery
firmware used 374452 bytes of flash and 5800 bytes of static RAM with
the feature off, the same as the base. With the feature on, it used
377720 bytes of flash and 5836 bytes of static RAM. The base was Core
3a1997fe, Applications c9c7377 and Platforms addbff53. Each build used
the same dependency lockfile and the `release-embedded` profile.
