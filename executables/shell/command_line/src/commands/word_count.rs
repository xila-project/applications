use crate::{Error, Result};
use getargs_derive::GetArgs;
use xila::{file_system::AccessFlags, virtual_file_system::File};

use super::{CommandContext, paths::join_path};

#[derive(GetArgs)]
#[command(name = "wc", about = "Count characters, words and lines.")]
pub(super) struct WordCountArguments<'a> {
    #[arg(default_value = "")]
    path: &'a str,
    #[arg(short = 'c', long = "characters")]
    characters: bool,
    #[arg(short = 'w', long = "words")]
    words: bool,
    #[arg(short = 'l', long = "lines")]
    lines: bool,
    #[arg(short = 'L', long = "longest-line")]
    longest_line: bool,
}

struct Counts {
    characters: usize,
    words: usize,
    lines: usize,
    longest_line: usize,
}

struct CountState {
    current_line_length: usize,
    in_word: bool,
}

fn update_counts(counts: &mut Counts, state: &mut CountState, byte: u8) {
    counts.characters += 1;

    if byte == b'\n' {
        counts.lines += 1;
        counts.longest_line = counts.longest_line.max(state.current_line_length);
        state.current_line_length = 0;
    } else {
        state.current_line_length += 1;
    }

    if byte.is_ascii_whitespace() {
        if state.in_word {
            counts.words += 1;
            state.in_word = false;
        }
    } else {
        state.in_word = true;
    }
}

fn finalize_counts(counts: &mut Counts, state: &CountState) {
    if state.in_word {
        counts.words += 1;
    }

    counts.longest_line = counts.longest_line.max(state.current_line_length);
}

async fn count_file(file: &mut File<'_>) -> Result<Counts> {
    let mut counts = Counts {
        characters: 0,
        words: 0,
        lines: 0,
        longest_line: 0,
    };
    let mut state = CountState {
        current_line_length: 0,
        in_word: false,
    };

    let mut buffer = [0u8; 256];
    loop {
        let bytes_read = file
            .read(&mut buffer)
            .await
            .map_err(Error::FailedToReadFile)?;

        if bytes_read == 0 {
            break;
        }

        for &byte in &buffer[..bytes_read] {
            update_counts(&mut counts, &mut state, byte);
        }
    }

    finalize_counts(&mut counts, &state);

    Ok(counts)
}

async fn write_counts<C: CommandContext>(
    context: &mut C,
    counts: &Counts,
    arguments: &WordCountArguments<'_>,
) -> Result<()> {
    if arguments.characters {
        context
            .write_out_fmt(format_args!("{} ", counts.characters))
            .await?;
    }
    if arguments.words {
        context
            .write_out_fmt(format_args!("{} ", counts.words))
            .await?;
    }
    if arguments.lines {
        context
            .write_out_fmt(format_args!("{} ", counts.lines))
            .await?;
    }
    if arguments.longest_line {
        context
            .write_out_fmt(format_args!("{}", counts.longest_line))
            .await?;
    }
    context.write_out_fmt(format_args!("\n")).await?;

    Ok(())
}

pub(super) async fn execute<'a>(
    context: &mut impl CommandContext,
    options: &mut getargs::Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let mut arguments = WordCountArguments::parse(options)?;

    if arguments.characters || arguments.words || arguments.lines || arguments.longest_line {
        // At least one specific count requested, do nothing
    } else {
        // No specific count requested, default to all counts
        arguments.characters = true;
        arguments.words = true;
        arguments.lines = true;
        arguments.longest_line = true;
    }

    let counts = if arguments.path.is_empty() || arguments.path == "-" {
        count_file(context.standard().input()).await?
    } else {
        let path = join_path(context.current_directory(), arguments.path)?;
        let mut file = File::open(
            context.executable_context().virtual_file_system,
            context.task_id(),
            &path,
            AccessFlags::Read.into(),
        )
        .await
        .map_err(Error::FailedToOpenFile)?;
        count_file(&mut file).await?
    };
    write_counts(context, &counts, &arguments).await
}

#[cfg(test)]
mod tests {
    use super::{CountState, Counts, finalize_counts, update_counts};

    #[test]
    fn update_counts_tracks_words_lines_and_characters() {
        let mut counts = Counts {
            characters: 0,
            words: 0,
            lines: 0,
            longest_line: 0,
        };
        let mut state = CountState {
            current_line_length: 0,
            in_word: false,
        };

        for byte in b"hello world\n" {
            update_counts(&mut counts, &mut state, *byte);
        }

        assert_eq!(counts.characters, 12);
        assert_eq!(counts.words, 2);
        assert_eq!(counts.lines, 1);
        assert_eq!(counts.longest_line, 11);
        assert_eq!(state.current_line_length, 0);
    }

    #[test]
    fn finalize_counts_counts_trailing_word_without_whitespace() {
        let mut counts = Counts {
            characters: 5,
            words: 0,
            lines: 0,
            longest_line: 0,
        };
        let state = CountState {
            current_line_length: 5,
            in_word: true,
        };

        finalize_counts(&mut counts, &state);

        assert_eq!(counts.words, 1);
        assert_eq!(counts.longest_line, 5);
    }

    #[test]
    fn finalize_counts_preserves_word_count_when_not_in_word() {
        let mut counts = Counts {
            characters: 6,
            words: 2,
            lines: 1,
            longest_line: 3,
        };
        let state = CountState {
            current_line_length: 1,
            in_word: false,
        };

        finalize_counts(&mut counts, &state);

        assert_eq!(counts.words, 2);
        assert_eq!(counts.longest_line, 3);
    }
}
