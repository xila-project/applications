#[cfg(feature = "completion")]
use crate::completion::Matches;
#[cfg(feature = "history")]
use crate::line_editor::DEFAULT_HISTORY_CAPACITY;
use crate::{
    OutputBuffer, Result, Shell, execution,
    line_editor::{Action, LineEditor, Rejection},
    screen,
};
use alloc::{boxed::Box, string::String};
use xila::file_system::character_device::{
    GET_TERMINAL_ATTRIBUTES, IS_A_TERMINAL, SET_TERMINAL_ATTRIBUTES, TerminalAttributes,
};

// Private control from the graphical Terminal device. Its command widget
// interprets full redraws separately from normal terminal escape sequences.
// The kind byte comes from the device kind registry, not from a literal
// (xila-project/applications#466).
xila::file_system::define_command!(
    REQUIRES_FULL_LINE_REDRAW,
    Read,
    device::kind::TERMINAL,
    0x80,
    (),
    ()
);

#[cfg(feature = "history")]
const HISTORY_CAPACITY_VARIABLE: &str = "XILA_SHELL_HISTORY_CAPACITY";

impl Shell {
    pub(super) async fn main_interactive(&mut self) -> Result<()> {
        if self.standard.out().control(IS_A_TERMINAL, &()).await != Ok(1) {
            return self.main_stream().await;
        }
        let Ok(saved) = self
            .standard
            .input()
            .control(GET_TERMINAL_ATTRIBUTES, &())
            .await
        else {
            return self.main_stream().await;
        };
        let full_line_redraw = self
            .standard
            .out()
            .control(REQUIRES_FULL_LINE_REDRAW, &())
            .await
            .is_ok();
        #[cfg(feature = "history")]
        let mut editor = {
            let capacity = self
                .context
                .task_manager
                .get_environment_variable(self.task, HISTORY_CAPACITY_VARIABLE)
                .ok()
                .and_then(|value| value.get_value().parse().ok())
                .unwrap_or(DEFAULT_HISTORY_CAPACITY);
            LineEditor::with_history(capacity)
        };
        #[cfg(not(feature = "history"))]
        let mut editor = LineEditor::default();
        while self.running {
            if self
                .standard
                .input()
                .control(SET_TERMINAL_ATTRIBUTES, &TerminalAttributes::RAW)
                .await
                .is_err()
            {
                return self.main_stream().await;
            }
            let result = self.edit_command(&mut editor, full_line_redraw).await;
            self.restore_terminal_attributes(saved).await;
            match result? {
                Action::Submit => match editor.finish() {
                    Ok(source) => {
                        // The idle future reserves space for its largest await (applications#398, applications#491).
                        if let Err(error) = Box::pin(self.execute_submitted(&source)).await {
                            self.last_status = 2;
                            self.diagnostic(error).await;
                        }
                    }
                    Err(Rejection::TooLong) => {
                        self.last_status = 2;
                        self.diagnostic(xila::internationalization::t!(
                            "execution.errors.command_line_too_long"
                        ))
                        .await;
                    }
                    Err(Rejection::InvalidUtf8) => {
                        self.last_status = 2;
                        self.diagnostic(xila::internationalization::t!(
                            "errors.invalid_utf_8_input"
                        ))
                        .await;
                    }
                },
                Action::Cancel => editor.discard(),
                _ => self.running = false,
            }
        }
        Ok(())
    }

    async fn edit_command(
        &mut self,
        editor: &mut LineEditor,
        full_line_redraw: bool,
    ) -> Result<Action> {
        let mut output = OutputBuffer::default();
        let prompt = alloc::format!("{}@{}:{}$ ", self.user, self.host, self.current_directory);
        let columns = screen::columns(full_line_redraw);
        // ESC 7 marks the start of the edited line for the graphical terminal.
        // On a serial console it only saves the cursor position, which the
        // redraw never restores. When the prompt fills a row exactly, the
        // cursor is pending in the last column: move it to the next row, so
        // the redrawn line never overwrites the prompt. Prompt write errors
        // stay non-fatal, as in stream mode: the input read reports a broken
        // terminal instead.
        let mut sequence = String::new();
        sequence.push_str(&prompt);
        sequence.push_str("\x1b7");
        let prompt_position = screen::position(&prompt, "", columns);
        screen::leave_pending_wrap(&mut sequence, prompt_position, columns);
        let _ = output
            .write(self.standard.out(), format_args!("{sequence}"))
            .await;
        let _ = self.standard.out().flush().await;
        #[cfg(feature = "completion")]
        let mut pending_matches: Option<Matches> = None;
        let mut displayed_position = prompt_position;
        loop {
            let mut byte = [0; 1];
            let action = match self.read_input_byte(&mut byte).await? {
                Some(0) if !editor.line().is_empty() => Action::Submit,
                Some(1) => editor.feed(byte[0]),
                _ => Action::EndOfInput,
            };
            #[cfg(feature = "completion")]
            let action = match action {
                Action::Complete => {
                    if let Some(matches) = pending_matches.take() {
                        self.list_completions(
                            &mut output,
                            &prompt,
                            displayed_position,
                            editor,
                            &matches,
                            full_line_redraw,
                        )
                        .await;
                        // The prompt was just reprinted below the listing, so
                        // the cursor is back at the start of the line.
                        displayed_position = prompt_position;
                        Action::RedrawFrom(0)
                    } else if let Some(completion) =
                        // Keep the search out of the idle future (applications#491).
                        Box::pin(
                            self.complete(editor.line(), editor.before_cursor().len()),
                        )
                        .await
                    {
                        let zero_matches = completion.matches.is_empty();
                        if completion.matches.is_ambiguous() {
                            pending_matches = Some(completion.matches);
                        }
                        match completion.replacement {
                            Some((range, text)) => editor.replace(range, &text),
                            // Zero matches ring the bell and leave the line as typed.
                            None if zero_matches => Action::Bell,
                            None => Action::None,
                        }
                    } else {
                        Action::None
                    }
                }
                _ => {
                    pending_matches = None;
                    action
                }
            };

            sequence.clear();
            match action {
                Action::None => continue,
                #[cfg(feature = "completion")]
                Action::Complete => continue,
                Action::Append(_) | Action::RedrawFrom(_) | Action::MoveCursor
                    if full_line_redraw =>
                {
                    screen::redraw(
                        &mut sequence,
                        &prompt,
                        displayed_position,
                        editor.line(),
                        editor.before_cursor().len(),
                        columns,
                    );
                    displayed_position = screen::position(&prompt, editor.before_cursor(), columns);
                }
                Action::Append(start) => {
                    displayed_position = screen::append(
                        &mut sequence,
                        displayed_position,
                        &editor.line()[start..],
                        columns,
                    );
                }
                Action::RedrawFrom(start) => {
                    displayed_position = screen::redraw_suffix(
                        &mut sequence,
                        &prompt,
                        displayed_position,
                        editor.line(),
                        start,
                        editor.before_cursor().len(),
                        columns,
                    );
                }
                Action::MoveCursor => {
                    let position = screen::position(&prompt, editor.before_cursor(), columns);
                    screen::move_cursor(&mut sequence, displayed_position, position, columns);
                    displayed_position = position;
                }
                Action::Submit => {
                    screen::finish_line(
                        &mut sequence,
                        &prompt,
                        displayed_position,
                        editor.line(),
                        columns,
                        full_line_redraw,
                    );
                    let _ = execution::write_all(self.standard.out(), sequence.as_bytes()).await;
                    return Ok(action);
                }
                Action::Cancel | Action::EndOfInput => {
                    screen::erase_line(&mut sequence, &prompt, displayed_position, columns);
                    sequence.push_str("\r\n");
                    let _ = execution::write_all(self.standard.out(), sequence.as_bytes()).await;
                    return Ok(action);
                }
                Action::Bell => {
                    sequence.push('\x07');
                }
            }
            if !sequence.is_empty() {
                let _ = execution::write_all(self.standard.out(), sequence.as_bytes()).await;
            }
            let _ = self.standard.out().flush().await;
        }
    }

    /// Echo the line on its own row, list the matches below it and reprint
    /// the prompt for the line that follows the listing.
    #[cfg(feature = "completion")]
    async fn list_completions(
        &mut self,
        output: &mut OutputBuffer,
        prompt: &str,
        displayed_position: usize,
        editor: &LineEditor,
        matches: &Matches,
        full_line_redraw: bool,
    ) {
        let columns = screen::columns(full_line_redraw);
        let file = self.standard.out();
        let mut sequence = String::new();
        screen::finish_line(
            &mut sequence,
            prompt,
            displayed_position,
            editor.line(),
            columns,
            full_line_redraw,
        );
        let _ = output.write(file, format_args!("{sequence}")).await;
        for name in matches.visible() {
            let _ = output.write(file, format_args!("{name}\r\n")).await;
        }
        let hidden = matches.hidden_count();
        if hidden > 0 {
            let _ = output
                .write(
                    file,
                    format_args!(
                        "{}\r\n",
                        xila::internationalization::t!(
                            "completion.listing.hidden_matches",
                            arg0 = hidden
                        )
                    ),
                )
                .await;
        }
        if matches.is_incomplete() {
            let _ = output
                .write(
                    file,
                    format_args!(
                        "{}\r\n",
                        xila::internationalization::t!("completion.listing.search_limit_reached")
                    ),
                )
                .await;
        }
        // Reprint the prompt, moving out of a pending wrap when it fills a
        // row exactly, so the redrawn line never overwrites it.
        let mut sequence = String::new();
        sequence.push_str(prompt);
        sequence.push_str("\x1b7");
        screen::leave_pending_wrap(
            &mut sequence,
            screen::position(prompt, "", columns),
            columns,
        );
        let _ = output.write(file, format_args!("{sequence}")).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xila::file_system::ControlCommand;

    /// The command carries the registered terminal kind byte, and its
    /// declaration reads that byte from the `device::kind` registry instead
    /// of repeating a literal kind byte (xila-project/applications#466).
    #[test]
    fn full_line_redraw_command_uses_the_kind_registry() {
        assert_eq!(
            REQUIRES_FULL_LINE_REDRAW::IDENTIFIER.get_kind(),
            device::kind::TERMINAL
        );
        let source = include_str!("interactive.rs");
        let start = source
            .find("define_command!")
            .expect("the REQUIRES_FULL_LINE_REDRAW declaration");
        let end = source[start..]
            .find(");")
            .map(|offset| start + offset)
            .unwrap_or(source.len());
        let declaration = &source[start..end];
        assert!(
            declaration.contains("device::kind::TERMINAL"),
            "the command kind must come from the device::kind registry, not a literal: {declaration}"
        );
    }
}
