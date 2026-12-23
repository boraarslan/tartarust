//! A launch command as one line of text, quoted like in a shell.

/// Returns `None` while a quote is not closed.
pub fn parse(text: &str) -> Option<Vec<String>> {
    shlex::split(text)
}

/// Quotes only what needs it, so that common commands look the way they were typed.
pub fn render(command: &[String]) -> String {
    let quote = |argument: &String| {
        let needs_quotes = |character: char| {
            character.is_whitespace() || matches!(character, '\'' | '"' | '\\' | '#')
        };
        if argument.is_empty() || argument.contains(needs_quotes) {
            format!("'{}'", argument.replace('\'', r"'\''"))
        } else {
            argument.clone()
        }
    };
    command.iter().map(quote).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_survive_being_edited() {
        let commands: [&[&str]; 5] = [
            &["firefox", "--new-window=1", "https://a.b/?c&d"],
            &["notify-send", "two words", ""],
            &["sh", "-c", "echo \"it's $HOME\" # no comment"],
            &["odd", "back\\slash", "#tag", "tab\there"],
            &[],
        ];
        for command in commands {
            let command: Vec<String> = command.iter().map(ToString::to_string).collect();
            assert_eq!(parse(&render(&command)), Some(command));
        }
        assert_eq!(
            render(&["firefox".into(), "--new-window=1".into()]),
            "firefox --new-window=1"
        );
    }

    #[test]
    fn an_open_quote_is_not_a_command() {
        assert_eq!(parse("notify-send 'two words"), None);
    }
}
