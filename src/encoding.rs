//! Character encodings for terminal I/O.
//!
//! The terminal emulator core works in UTF-8. When a tab uses another encoding, bytes read
//! from the PTY are transcoded to UTF-8 before parsing and text typed by the user is
//! transcoded back before it is written to the PTY.

use std::collections::HashMap;

use encoding_rs::{Decoder, EncoderResult, Encoding};

/// Encodings shown in the menu, grouped like in Konsole.
/// The name of a group in English and in Swedish, and its encodings.
pub const GROUPS: &[(&str, &str, &[&str])] = &[
    ("Unicode", "Unicode", &["UTF-8"]),
    ("Western European", "Västeuropeiska", &["ISO-8859-1", "ISO-8859-15", "Windows-1252", "macintosh"]),
    ("Nordic", "Nordiska", &["ISO-8859-10"]),
    ("Central European", "Centraleuropeiska", &["ISO-8859-2", "Windows-1250"]),
    ("South European", "Sydeuropeiska", &["ISO-8859-3", "ISO-8859-16"]),
    ("Baltic", "Baltiska", &["ISO-8859-4", "ISO-8859-13", "Windows-1257"]),
    ("Cyrillic", "Kyrilliska", &["ISO-8859-5", "KOI8-R", "KOI8-U", "Windows-1251", "IBM866"]),
    ("Greek", "Grekiska", &["ISO-8859-7", "Windows-1253"]),
    ("Turkish", "Turkiska", &["ISO-8859-9", "Windows-1254"]),
    ("Hebrew", "Hebreiska", &["ISO-8859-8", "Windows-1255"]),
    ("Arabic", "Arabiska", &["ISO-8859-6", "Windows-1256"]),
    ("Celtic", "Keltiska", &["ISO-8859-14"]),
    ("Thai", "Thailändska", &["Windows-874"]),
    ("Vietnamese", "Vietnamesiska", &["Windows-1258"]),
    ("Japanese", "Japanska", &["Shift_JIS", "EUC-JP"]),
    ("Chinese Simplified", "Kinesiska (förenklad)", &["GBK", "GB18030"]),
    ("Chinese Traditional", "Kinesiska (traditionell)", &["Big5"]),
    ("Korean", "Koreanska", &["EUC-KR"]),
    ("DOS", "DOS", &["IBM437", "IBM850"]),
];

pub fn is_known(name: &str) -> bool {
    canonical(name).is_some()
}

/// Return the canonical spelling of an encoding name from [`GROUPS`].
pub fn canonical(name: &str) -> Option<&'static str> {
    GROUPS
        .iter()
        .flat_map(|(_, _, names)| names.iter())
        .find(|n| n.eq_ignore_ascii_case(name.trim()))
        .copied()
}

/// Upper half (0x80..=0xFF) of code page 437.
const CP437_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»\
░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

/// Upper half (0x80..=0xFF) of code page 850.
const CP850_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»\
░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀\
ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}";

enum Imp {
    Utf8,
    Table { decode: Box<[char; 256]>, encode: HashMap<char, u8> },
    Stream { encoding: &'static Encoding, decoder: Decoder },
}

pub struct Codec {
    name: &'static str,
    imp: Imp,
}

impl Codec {
    pub fn new(name: &str) -> Codec {
        let name = canonical(name).unwrap_or("UTF-8");
        let imp = match name {
            "UTF-8" => Imp::Utf8,
            "ISO-8859-1" => table_imp(|b| char::from(b)),
            "IBM437" => table_from_high(CP437_HIGH),
            "IBM850" => table_from_high(CP850_HIGH),
            _ => match Encoding::for_label(name.as_bytes()) {
                Some(enc) if enc.is_single_byte() => {
                    // encoding_rs maps some ISO labels to Windows code pages (WHATWG); in a
                    // terminal 0x80..=0x9F must stay C1 control codes for ISO-8859-x.
                    let iso = name.starts_with("ISO-8859-");
                    table_imp(|b| {
                        if iso && (0x80..0xa0).contains(&b) {
                            return char::from(b);
                        }
                        let bytes = [b];
                        let (text, _) = enc.decode_without_bom_handling(&bytes);
                        text.chars().next().unwrap_or('\u{fffd}')
                    })
                },
                Some(enc) => Imp::Stream { encoding: enc, decoder: enc.new_decoder_without_bom_handling() },
                None => Imp::Utf8,
            },
        };
        Codec { name, imp }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn is_utf8(&self) -> bool {
        matches!(self.imp, Imp::Utf8)
    }

    /// Transcode bytes from the PTY into UTF-8, appending to `out`.
    pub fn decode(&mut self, input: &[u8], out: &mut Vec<u8>) {
        match &mut self.imp {
            Imp::Utf8 => out.extend_from_slice(input),
            Imp::Table { decode, .. } => {
                let mut tmp = [0u8; 4];
                for &b in input {
                    if b < 0x80 {
                        out.push(b);
                    } else {
                        out.extend_from_slice(decode[b as usize].encode_utf8(&mut tmp).as_bytes());
                    }
                }
            },
            Imp::Stream { decoder, .. } => {
                let mut text = String::with_capacity(
                    decoder.max_utf8_buffer_length(input.len()).unwrap_or(input.len() * 3),
                );
                let _ = decoder.decode_to_string(input, &mut text, false);
                out.extend_from_slice(text.as_bytes());
            },
        }
    }

    /// Transcode UTF-8 text into the PTY encoding. Unmappable characters become `?`.
    pub fn encode(&self, text: &str) -> Vec<u8> {
        match &self.imp {
            Imp::Utf8 => text.as_bytes().to_vec(),
            Imp::Table { encode, .. } => text
                .chars()
                .map(|c| if (c as u32) < 0x80 { c as u8 } else { *encode.get(&c).unwrap_or(&b'?') })
                .collect(),
            Imp::Stream { encoding, .. } => {
                let mut encoder = encoding.new_encoder();
                let mut out = Vec::with_capacity(text.len() * 2 + 16);
                let mut src = text;
                loop {
                    let need = encoder
                        .max_buffer_length_from_utf8_without_replacement(src.len())
                        .unwrap_or(src.len() * 4 + 16);
                    out.reserve(need);
                    let (result, read) =
                        encoder.encode_from_utf8_to_vec_without_replacement(src, &mut out, true);
                    src = &src[read..];
                    match result {
                        EncoderResult::InputEmpty => break,
                        EncoderResult::OutputFull => continue,
                        EncoderResult::Unmappable(_) => out.push(b'?'),
                    }
                }
                out
            },
        }
    }
}

fn table_imp(f: impl Fn(u8) -> char) -> Imp {
    let mut decode = Box::new(['\0'; 256]);
    let mut encode = HashMap::new();
    for b in 0..=255u8 {
        let c = if b < 0x80 { char::from(b) } else { f(b) };
        decode[b as usize] = c;
        if b >= 0x80 && c != '\u{fffd}' {
            encode.entry(c).or_insert(b);
        }
    }
    Imp::Table { decode, encode }
}

fn table_from_high(high: &str) -> Imp {
    let chars: Vec<char> = high.chars().collect();
    debug_assert_eq!(chars.len(), 128);
    table_imp(|b| chars.get(b as usize - 0x80).copied().unwrap_or('\u{fffd}'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_complete() {
        assert_eq!(CP437_HIGH.chars().count(), 128);
        assert_eq!(CP850_HIGH.chars().count(), 128);
    }

    #[test]
    fn latin1_roundtrip() {
        let mut c = Codec::new("iso-8859-1");
        let mut out = Vec::new();
        c.decode(&[b'a', 0xe5, 0xe4, 0xf6, 0x1b], &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "aåäö\x1b");
        assert_eq!(c.encode("åäö€"), vec![0xe5, 0xe4, 0xf6, b'?']);
    }

    #[test]
    fn iso_8859_15_euro() {
        let c = Codec::new("ISO-8859-15");
        assert_eq!(c.encode("€"), vec![0xa4]);
    }

    #[test]
    fn shift_jis_stream() {
        let mut c = Codec::new("Shift_JIS");
        let bytes = c.encode("日本");
        let mut out = Vec::new();
        c.decode(&bytes[..1], &mut out);
        c.decode(&bytes[1..], &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "日本");
    }

    #[test]
    fn cp437_box() {
        let mut c = Codec::new("IBM437");
        let mut out = Vec::new();
        c.decode(&[0xc9, 0xcd, 0xbb], &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "╔═╗");
    }

    #[test]
    fn all_names_resolve() {
        for (_, _, names) in GROUPS {
            for n in *names {
                let c = Codec::new(n);
                assert_eq!(c.name(), *n);
                if *n != "UTF-8" {
                    assert!(!c.is_utf8(), "{n} fell back to UTF-8");
                }
            }
        }
    }
}
