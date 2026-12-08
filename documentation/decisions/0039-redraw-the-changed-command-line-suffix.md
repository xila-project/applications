# 0039. Redraw the changed command line suffix

- Status: Accepted
- Date: 2026-12-08
- Source: Recorded ([Issue 388](https://github.com/xila-project/applications/issues/388))
- Crates: xila-command-line-shell, xila-terminal
- Review trigger: Terminal reports its geometry or accepts the same relative cursor controls as serial consoles.

## Context

The editor cleared and wrote the entire command line for each key. The number of bytes sent to a serial console grew with the square of the command length.

## Decision

The editor reports where the text changed. The shell writes appended text at the cursor. For an edit, it keeps the common prefix and redraws from the first changed character. If a change affects a combining mark, it redraws the associated base character too. Cursor keys and line submission move the cursor without replaying text.

The shell keeps the 80 column assumption. It sends a carriage return and line feed after filling a row to clear the pending wrap. The graphical Terminal requests full redraws through a private device control. Its command widget tracks text and a cursor and interprets the previous redraw sequence.

## Impact on the design priorities

- RAM: the shell keeps one editable copy of the input. The interactive future stays at 3,864 bytes. Its nested edit future grows from 248 to 264 bytes. The shell object keeps 16 bytes of static RAM.
- Flash memory: the shell object adds 1,008 bytes of code and read-only data before firmware linking. The size measurements use Rust 1.97.0, `thumbv7em-none-eabihf`, size optimisation, and the `line-editing` feature alone. The baseline is Applications at `72577a0`.
- CPU time and serial traffic: the recording test types 40 ASCII characters with the prompt `root@xila:/$ `. The shell sends 1,180 bytes before the change and 40 bytes after it. The count excludes the prompt and Enter.
- Stability: the terminal model exercises wrapped edits, wide characters, combining marks, and cursor movement.

## Alternatives that were rejected

- Keep full redraws for edits in the middle of the line. This sends the unchanged prefix again.
- Keep a second copy of the line and compare after each key. The editor already knows where each edit starts.

## Consequences

The existing `line-editing` feature still controls the editor. Serial consoles need relative ANSI cursor movement and erase controls, as before. The graphical Terminal uses the existing full redraw sequence.
