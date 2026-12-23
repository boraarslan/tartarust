//! The `Exec=` value of a desktop entry, which the specification escapes twice: once as
//! a command argument, then again as a keyfile string.

use std::path::{Path, PathBuf};

const RESERVED: &[char] = &[
    ' ', '\t', '\n', '\r', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(',
    ')', '`',
];

pub fn quote(path: &Path) -> String {
    let path = path.to_string_lossy();
    let needs_quotes = path.contains(RESERVED);

    let mut argument = String::with_capacity(path.len() + 2);
    for character in path.chars() {
        match character {
            '"' | '`' | '$' | '\\' => argument.push('\\'),
            // A single percent sign would start a field code.
            '%' => argument.push('%'),
            _ => {}
        }
        argument.push(character);
    }
    if needs_quotes {
        argument = format!("\"{argument}\"");
    }

    argument
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
        .replace('\r', "\\r")
}

/// Undoes [`quote`]. `None` for anything it would not have written.
pub fn unquote(value: &str) -> Option<PathBuf> {
    let argument = unescape_keyfile_string(value)?;
    let (body, quoted) = match argument.strip_prefix('"') {
        Some(rest) => (rest.strip_suffix('"')?, true),
        None => (argument.as_str(), false),
    };

    let mut path = String::with_capacity(body.len());
    let mut characters = body.chars();
    while let Some(character) = characters.next() {
        path.push(match character {
            '\\' if quoted => characters.next()?,
            '%' => characters.next().filter(|&code| code == '%')?,
            other => other,
        });
    }
    Some(PathBuf::from(path))
}

fn unescape_keyfile_string(value: &str) -> Option<String> {
    let mut text = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        text.push(match character {
            '\\' => match characters.next()? {
                '\\' => '\\',
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                's' => ' ',
                _ => return None,
            },
            other => other,
        });
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_path_is_untouched() {
        let path = "/home/user/.cargo/bin/tartarust-ui";
        assert_eq!(quote(Path::new(path)), path);
    }

    #[test]
    fn a_space_forces_quotes() {
        assert_eq!(
            quote(Path::new("/opt/my apps/tartarust-ui")),
            "\"/opt/my apps/tartarust-ui\""
        );
    }

    #[test]
    fn reserved_characters_are_escaped_through_both_layers() {
        assert_eq!(quote(Path::new("/a dir/$x")), "\"/a dir/\\\\$x\"");
        assert_eq!(quote(Path::new("/plain/100%cpu")), "/plain/100%%cpu");
    }

    #[test]
    fn unquote_inverts_quote() {
        for text in [
            "/home/user/.cargo/bin/tartarust-ui",
            "/opt/my apps/tartarust-ui",
            "/a dir/$x",
            "/plain/100%cpu",
            "/weird/\"quo`te\"/bin\\x",
        ] {
            let path = Path::new(text);
            assert_eq!(unquote(&quote(path)).as_deref(), Some(path), "{text:?}");
        }
        assert_eq!(unquote("/usr/bin/foo %f"), None);
        assert_eq!(unquote("/usr/bin/foo\\"), None);
    }
}
