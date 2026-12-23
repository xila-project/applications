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

With `terminal-interrupt`, select the interactive shell before executing
a submitted line. Use its registration generation. Clear the selection
after execution, including a parse or launch failure. Use the original
input terminal even when a command redirects its input.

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
