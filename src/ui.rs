use std::io::{IsTerminal, stdin, stdout};

use anyhow::{Result, anyhow};
use inquire::{Confirm, InquireError, MultiSelect};
use termimad::MadSkin;
use termimad::crossterm::style::{Color, Stylize};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const TABLE_MARGIN: usize = 2;
const CELL_PADDING: usize = 1;

/// True when prompts can safely be shown.
pub fn is_interactive() -> bool {
    stdin().is_terminal() && stdout().is_terminal()
}

/// Render markdown with termimad, falling back to plain text when piped.
pub fn print_markdown(markdown: &str) {
    let skin = if stdout().is_terminal() {
        MadSkin::default()
    } else {
        MadSkin::no_style()
    };
    skin.print_text(markdown);
}

/// Print a bordered table with padding around every cell, a margin on both
/// sides, a blank line above and below, and cells that wrap to the terminal.
pub fn print_table(headers: &[&str], rows: &[Vec<String>]) {
    if headers.is_empty() {
        return;
    }

    let columns = headers.len();
    let mut widths: Vec<usize> = headers.iter().map(|header| width(header)).collect();
    for row in rows {
        for (index, cell) in row.iter().enumerate().take(columns) {
            widths[index] = widths[index].max(width(cell));
        }
    }

    let terminal_width = termimad::terminal_size().0 as usize;
    let available = terminal_width
        .saturating_sub(2 * TABLE_MARGIN)
        .max(columns * 4 + 1);
    fit_widths(&mut widths, headers, available);

    let interactive = stdout().is_terminal();
    let border = Border::new(interactive);

    println!();
    print_border(&border.rule('┌', '┬', '┐', &widths), interactive);
    print_row(headers, &widths, &border, true);
    print_border(&border.rule('├', '┼', '┤', &widths), interactive);

    for (index, row) in rows.iter().enumerate() {
        print_row(row, &widths, &border, false);
        if index + 1 < rows.len() {
            print_border(&border.rule('├', '┼', '┤', &widths), interactive);
        }
    }

    print_border(&border.rule('└', '┴', '┘', &widths), interactive);
    println!();
}

/// Ask a yes/no question. Cancelling is treated as "no".
pub fn confirm(message: &str, default: bool) -> Result<bool> {
    match Confirm::new(message).with_default(default).prompt() {
        Ok(answer) => Ok(answer),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(false),
        Err(error) => Err(anyhow!("confirmation prompt failed: {error}")),
    }
}

/// Let the user pick zero or more options. Cancelling returns an empty list.
pub fn multi_select(message: &str, options: Vec<String>) -> Result<Vec<String>> {
    match MultiSelect::new(message, options)
        .with_help_message("Space to toggle, Enter to confirm")
        .prompt()
    {
        Ok(selected) => Ok(selected),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(Vec::new()),
        Err(error) => Err(anyhow!("selection prompt failed: {error}")),
    }
}

struct Border {
    vertical: String,
    horizontal: String,
}

impl Border {
    fn new(interactive: bool) -> Self {
        if interactive {
            Self {
                vertical: format!("{}", "│".with(Color::DarkGrey)),
                horizontal: "─".to_string(),
            }
        } else {
            Self {
                vertical: "│".to_string(),
                horizontal: "─".to_string(),
            }
        }
    }

    fn rule(&self, left: char, junction: char, right: char, widths: &[usize]) -> String {
        let mut rule = String::new();
        rule.push(left);
        for (index, width) in widths.iter().enumerate() {
            if index > 0 {
                rule.push(junction);
            }
            for _ in 0..width + 2 * CELL_PADDING {
                rule.push_str(&self.horizontal);
            }
        }
        rule.push(right);
        rule
    }
}

fn print_border(rule: &str, interactive: bool) {
    let margin = " ".repeat(TABLE_MARGIN);
    if interactive {
        println!("{margin}{}", rule.with(Color::DarkGrey));
    } else {
        println!("{margin}{rule}");
    }
}

fn print_row<T: AsRef<str>>(cells: &[T], widths: &[usize], border: &Border, header: bool) {
    let wrapped: Vec<Vec<String>> = widths
        .iter()
        .enumerate()
        .map(|(index, width)| wrap(cells.get(index).map(AsRef::as_ref).unwrap_or(""), *width))
        .collect();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
    let margin = " ".repeat(TABLE_MARGIN);

    for line in 0..height {
        print!("{margin}{}", border.vertical);
        for (index, width) in widths.iter().enumerate() {
            let text = wrapped[index].get(line).map(String::as_str).unwrap_or("");
            let padding = " ".repeat(width.saturating_sub(width_of(text)) + CELL_PADDING);
            let text = if header && stdout().is_terminal() {
                format!("{}", text.bold())
            } else {
                text.to_string()
            };
            print!(" {text}{padding}{}", border.vertical);
        }
        println!();
    }
}

/// Reduce the widest columns first, keeping header widths as the minimum.
fn fit_widths(widths: &mut [usize], headers: &[&str], available: usize) {
    let overhead = widths.len() * (2 * CELL_PADDING) + widths.len() + 1;
    let minimums: Vec<usize> = headers.iter().map(|header| width(header).max(1)).collect();

    loop {
        let total = widths.iter().sum::<usize>() + overhead;
        if total <= available {
            break;
        }

        let Some(index) = (0..widths.len())
            .filter(|&index| widths[index] > minimums[index])
            .max_by_key(|&index| widths[index] - minimums[index])
        else {
            break;
        };
        widths[index] -= 1;
    }
}

/// Split a cell into display lines that fit `width`, breaking at spaces where
/// possible and anywhere inside words that are wider than the column.
fn wrap(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }

    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_width = 0;

    for word in text.split_whitespace() {
        let word_width = width_of(word);

        if !current.is_empty() {
            if current_width + 1 + word_width <= width {
                current.push(' ');
                current.push_str(word);
                current_width += 1 + word_width;
                continue;
            }
            lines.push(std::mem::take(&mut current));
            current_width = 0;
        }

        if word_width <= width {
            current.push_str(word);
            current_width = word_width;
            continue;
        }

        for ch in word.chars() {
            let ch_width = ch.width().unwrap_or(0);
            if current_width + ch_width > width && !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                current_width = 0;
            }
            current.push(ch);
            current_width += ch_width;
        }
    }

    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }

    lines
}

fn width(value: &str) -> usize {
    value.width()
}

fn width_of(value: &str) -> usize {
    value.width()
}
