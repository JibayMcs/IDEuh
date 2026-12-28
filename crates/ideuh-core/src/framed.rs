//! Messages encadrés par `Content-Length` (LSP et DAP).

use std::io::BufRead;

/// Lit un message encadré par `Content-Length`. `None` à la fin du flux.
pub(crate) fn read_message(reader: &mut impl BufRead) -> Option<String> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            length = v.trim().parse::<usize>().ok();
        }
    }
    let mut body = vec![0u8; length?];
    reader.read_exact(&mut body).ok()?;
    Some(String::from_utf8_lossy(&body).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    #[test]
    fn reads_framed_messages() {
        let raw =
            "Content-Length: 7\r\nContent-Type: application/vscode-jsonrpc\r\n\r\n{\"a\":1}Content-Length: 2\r\n\r\n{}";
        let mut r = BufReader::new(raw.as_bytes());
        assert_eq!(read_message(&mut r).as_deref(), Some("{\"a\":1}"));
        assert_eq!(read_message(&mut r).as_deref(), Some("{}"));
        assert_eq!(read_message(&mut r), None);
    }

    #[test]
    fn utf8_length_is_in_bytes() {
        let body = "{\"é\":1}";
        let raw = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        let mut r = BufReader::new(raw.as_bytes());
        assert_eq!(read_message(&mut r).as_deref(), Some(body));
    }
}
