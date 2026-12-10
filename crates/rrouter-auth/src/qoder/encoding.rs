use base64::Engine as _;
use rrouter_core::{Error, Result};

const STD_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

const CUSTOM_ALPHABET: &[u8; 64] =
    b"_doRTgHZBKcGVjlvpC,@aFSx#DPuNJme&i*MzLOEn)sUrthbf%Y^w.(kIQyXqWA!";

const STD_PAD: u8 = b'=';
const CUSTOM_PAD: u8 = b'$';

pub fn encode_body(plain: &[u8]) -> Vec<u8> {
    let standard = base64::engine::general_purpose::STANDARD.encode(plain);
    let standard = standard.as_bytes();
    let len = standard.len();
    let third = len / 3;
    let mut out = Vec::with_capacity(len);
    let (head, rest) = standard.split_at(third);
    let (mid, tail) = rest.split_at(len - 2 * third);
    for byte in tail.iter().chain(mid).chain(head) {
        out.push(substitute(*byte));
    }
    out
}

pub fn decode_body(encoded: &[u8]) -> Result<Vec<u8>> {
    let len = encoded.len();
    let third = len / 3;
    let (tail, rest) = encoded.split_at(third);
    let (mid, head) = rest.split_at(rest.len() - third);
    let mut standard = Vec::with_capacity(len);
    for byte in head.iter().chain(mid).chain(tail) {
        standard.push(unsubstitute(*byte)?);
    }
    base64::engine::general_purpose::STANDARD
        .decode(&standard)
        .map_err(|e| Error::Translation(format!("qoder body: not base64 after de-shuffle: {e}")))
}

fn substitute(byte: u8) -> u8 {
    if byte == STD_PAD {
        return CUSTOM_PAD;
    }
    STD_ALPHABET
        .iter()
        .position(|candidate| *candidate == byte)
        .map(|i| CUSTOM_ALPHABET[i])
        .unwrap_or(byte)
}

fn unsubstitute(byte: u8) -> Result<u8> {
    if byte == CUSTOM_PAD {
        return Ok(STD_PAD);
    }
    CUSTOM_ALPHABET
        .iter()
        .position(|candidate| *candidate == byte)
        .map(|i| STD_ALPHABET[i])
        .ok_or_else(|| {
            Error::Translation(format!(
                "qoder body: 0x{byte:02x} is not in the custom alphabet"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(plain: &[u8]) {
        let encoded = encode_body(plain);
        assert_eq!(decode_body(&encoded).expect("decode"), plain);
        assert!(!encoded.contains(&b'='), "padding is substituted");
        assert!(
            !encoded.iter().any(u8::is_ascii_digit),
            "the custom alphabet has no digits: {:?}",
            String::from_utf8_lossy(&encoded)
        );
    }

    #[test]
    fn every_residue_class_round_trips() {
        for len in 0..40 {
            round_trip(&vec![b'x'; len]);
        }
        round_trip(b"{}");
        round_trip(r#"{"system":"你好","messages":[{"role":"user","content":"hi"}]}"#.as_bytes());
    }

    #[test]
    fn an_unknown_symbol_is_refused() {
        assert!(decode_body(&[b'a', b'b', b'c', 0x7f]).is_err());
    }
}
