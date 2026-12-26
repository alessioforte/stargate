use std::{borrow::Cow, fmt::Write};

/// One encoded path for configuration, routing and dispatch. The router decides
/// whether to admit a retained %2F, so segment checks must work either way.
pub fn canonical_path(
    path: &str,
    allow_encoded_slashes: bool,
) -> Result<Cow<'_, str>, &'static str> {
    if !path.starts_with('/') {
        return Err("path must start with /");
    }

    // RFC 3986 §§2.1, 2.3 and 6.2.2. Never decode a reserved character.
    let mut output = String::new();
    let mut start = 0;
    for (index, ch) in path.char_indices() {
        match ch {
            '%' => {}
            '\\' | '?' | '#' | '<' | '>' | '`' | '\0'..=' ' | '\x7f' => {
                return Err("invalid path character");
            }
            c if c.is_ascii() => continue,
            _ => {
                // RFC 3987 §3.1 maps literal non-ASCII text to its UTF-8 octets.
                output.push_str(&path[start..index]);
                start = index + ch.len_utf8();
                for byte in &path.as_bytes()[index..start] {
                    write!(output, "%{byte:02X}").unwrap();
                }
                continue;
            }
        }
        let hex = path
            .as_bytes()
            .get(index + 1..index + 3)
            .ok_or("incomplete percent encoding")?;
        let digit = |byte: u8| {
            char::from(byte)
                .to_digit(16)
                .ok_or("invalid percent encoding")
        };
        let decoded = ((digit(hex[0])? << 4) | digit(hex[1])?) as u8;
        if decoded == b'\\' {
            return Err("encoded backslash in path");
        }
        if decoded == b'/' && !allow_encoded_slashes {
            return Err("encoded slash requires allow_encoded_slashes");
        }
        let unreserved =
            decoded.is_ascii_alphanumeric() || matches!(decoded, b'-' | b'.' | b'_' | b'~');
        if !unreserved && !hex.iter().any(u8::is_ascii_lowercase) {
            continue;
        }
        if start == 0 {
            output.reserve(path.len());
        }
        output.push_str(&path[start..index]);
        if unreserved {
            output.push(char::from(decoded));
        } else {
            write!(output, "%{decoded:02X}").unwrap();
        }
        start = index + 3;
    }
    let path = if start == 0 {
        Cow::Borrowed(path)
    } else {
        output.push_str(&path[start..]);
        Cow::Owned(output)
    };

    // Some upstreams split encoded slashes and remove path parameters
    // (RFC 3986 §3.3) before interpreting dot segments.
    let mut segments = path[1..].split("%2F").flat_map(|s| s.split('/')).peekable();
    while let Some(segment) = segments.next() {
        if segment.is_empty() && segments.peek().is_some() {
            return Err("empty path segment");
        }
        if let Some(rest) = segment
            .strip_prefix("..")
            .or_else(|| segment.strip_prefix('.'))
            && (rest.is_empty() || rest.starts_with(';') || rest.starts_with("%3B"))
        {
            return Err("dot segment in path");
        }
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_paths_are_borrowed() {
        for path in [
            "/",
            "/items/",
            "/example.Service/Method",
            "/a%20b%3A%C3%A8",
            "/a%2Fb",
            "/a;p=1/..x",
        ] {
            assert!(matches!(canonical_path(path, true), Ok(Cow::Borrowed(s)) if s == path));
        }
    }

    #[test]
    fn only_unreserved_characters_are_decoded_once() {
        let path = "/%41%7a%30%39%2d%2E%5f%7E/%20%3a%3b%2f%c3%a8/%252e";
        let expected = "/Az09-._~/%20%3A%3B%2F%C3%A8/%252e";
        assert!(canonical_path(path, false).is_err());
        assert_eq!(canonical_path(path, true).unwrap(), expected);
        assert!(matches!(
            canonical_path(expected, true),
            Ok(Cow::Borrowed(_))
        ));
    }

    #[test]
    fn literal_utf8_uses_uppercase_escapes() {
        assert_eq!(canonical_path("/caffè", false).unwrap(), "/caff%C3%A8");
        assert_eq!(
            canonical_path("/%61è茶/%3a💡", false).unwrap(),
            "/a%C3%A8%E8%8C%B6/%3A%F0%9F%92%A1"
        );
    }

    #[test]
    fn invalid_paths_and_dot_segments_are_rejected() {
        for path in [
            "",
            "relative",
            "/a?b",
            "/a#b",
            "/a b",
            "/%",
            "/%a",
            "/%0g",
            "/%+1",
            "/%é",
            "/a\\b",
            "/a%5cb",
            "/%5C",
            "//",
            "/a//b",
            "/a//",
            "/a/%2Fb",
            "/a%2F%2Fb",
            "/.",
            "/%2E/",
            "/a/..",
            "/a/.%2e/b",
            "/..;v",
            "/a/%2e%3Bv/x",
            "/a%2f.%2E%3bv%2fb",
            "/a%2F.",
            "/x/..%2Fy",
            "/a;x%2F..;y/b",
        ] {
            assert!(canonical_path(path, true).is_err(), "{path}");
        }
    }
}
