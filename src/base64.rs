//! Zero-dependency RFC 4648 base64 encoder and whitespace-tolerant decoder (for GitHub Contents API).

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i];
        let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };
        let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(ALPHABET[((triple >> 18) & 0x3F) as usize] as char);
        out.push(ALPHABET[((triple >> 12) & 0x3F) as usize] as char);
        if i + 1 < input.len() {
            out.push(ALPHABET[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(ALPHABET[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

fn decode_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub fn decode(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !matches!(b, b'\r' | b'\n' | b' ' | b'\t'))
        .collect();
    if !clean.len().is_multiple_of(4) {
        return Err("Invalid base64 length".to_string());
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    let mut i = 0;
    while i < clean.len() {
        let c0 = decode_val(clean[i]).ok_or_else(|| "Invalid base64 char".to_string())?;
        let c1 = decode_val(clean[i + 1]).ok_or_else(|| "Invalid base64 char".to_string())?;
        let p2 = clean[i + 2] == b'=';
        let p3 = clean[i + 3] == b'=';
        if p2 && !p3 {
            return Err("Invalid base64 padding".to_string());
        }
        if (p2 || p3) && i + 4 != clean.len() {
            return Err("Base64 padding before end".to_string());
        }
        let c2 = if p2 {
            0
        } else {
            decode_val(clean[i + 2]).ok_or_else(|| "Invalid base64 char".to_string())?
        };
        let c3 = if p3 {
            0
        } else {
            decode_val(clean[i + 3]).ok_or_else(|| "Invalid base64 char".to_string())?
        };
        out.push((c0 << 2) | (c1 >> 4));
        if !p2 {
            out.push((c1 << 4) | (c2 >> 2));
        }
        if !p3 {
            out.push((c2 << 6) | c3);
        }
        i += 4;
    }
    Ok(out)
}
