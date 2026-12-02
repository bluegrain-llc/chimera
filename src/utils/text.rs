/// Decode StreamReader-compatible BOMs and replace malformed code units.
pub(crate) fn decode_stream_text(bytes: &[u8]) -> String {
    if let Some(bytes) = bytes.strip_prefix(&[0xff, 0xfe, 0, 0]) {
        return utf32(bytes, true);
    }
    if let Some(bytes) = bytes.strip_prefix(&[0, 0, 0xfe, 0xff]) {
        return utf32(bytes, false);
    }
    for (bom, little) in [([0xff, 0xfe], true), ([0xfe, 0xff], false)] {
        if let Some(bytes) = bytes.strip_prefix(&bom) {
            let mut units: Vec<_> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| {
                    if little {
                        u16::from_le_bytes([pair[0], pair[1]])
                    } else {
                        u16::from_be_bytes([pair[0], pair[1]])
                    }
                })
                .collect();
            if !bytes.len().is_multiple_of(2) {
                units.push(0xfffd);
            }
            return String::from_utf16_lossy(&units);
        }
    }
    String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes)).into_owned()
}

fn utf32(bytes: &[u8], little: bool) -> String {
    let mut value: String = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| {
            let bytes = [chunk[0], chunk[1], chunk[2], chunk[3]];
            let value = if little {
                u32::from_le_bytes(bytes)
            } else {
                u32::from_be_bytes(bytes)
            };
            char::from_u32(value).unwrap_or(char::REPLACEMENT_CHARACTER)
        })
        .collect();
    if !bytes.len().is_multiple_of(4) {
        value.push(char::REPLACEMENT_CHARACTER);
    }
    value
}
