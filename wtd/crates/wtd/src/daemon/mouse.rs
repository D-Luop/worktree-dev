//! Mouse reports an agent can read. It asks for the numbered form (`ESC [ < 35 ; 154 ; 72 M`), but a Windows
//! console can still send the old one, `ESC [ M` and a character each for button, column and row. Past column
//! 95 that character takes two bytes, and the agent takes the last one for a typed letter.

const OLD: &[u8] = b"\x1b[M";

#[derive(Default)]
pub struct Reports {
    /// The start of a report whose rest hasn't arrived.
    held: Vec<u8>,
}

impl Reports {
    /// `data` with every old report in the numbered form.
    pub fn numbered(&mut self, data: Vec<u8>) -> Vec<u8> {
        if self.held.is_empty() && !data.windows(OLD.len()).any(|w| w == OLD) {
            return data;
        }
        let mut b = std::mem::take(&mut self.held);
        b.extend(data);
        let mut out = Vec::with_capacity(b.len() * 2);
        let mut i = 0;
        while i < b.len() {
            if !b[i..].starts_with(OLD) {
                out.push(b[i]);
                i += 1;
                continue;
            }
            let mut at = i + OLD.len();
            let mut v = [0u32; 3];
            for v in &mut v {
                let Some((c, len)) = char_at(&b[at..]) else {
                    self.held = b[i..].to_vec();
                    return out;
                };
                *v = c.saturating_sub(32);
                at += len;
            }
            let [button, x, y] = v;
            // the old form doesn't say which button was let go
            let up = button & 0b1110_0011 == 3;
            out.extend(format!("\x1b[<{};{};{}{}", if up { button & !3 } else { button }, x.max(1), y.max(1), if up { 'm' } else { 'M' }).bytes());
            i = at;
        }
        out
    }
}

/// The first character and its length; a byte that isn't UTF-8 counts as itself. None: more is to come.
fn char_at(b: &[u8]) -> Option<(u32, usize)> {
    let len = match *b.first()? {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 1,
    };
    if len == 1 {
        return Some((b[0] as u32, 1));
    }
    let have = &b[..len.min(b.len())];
    if have[1..].iter().any(|c| c & 0xc0 != 0x80) {
        return Some((b[0] as u32, 1));
    }
    if have.len() < len {
        return None;
    }
    Some(std::str::from_utf8(have).ok().and_then(|s| s.chars().next()).map_or((b[0] as u32, 1), |c| (c as u32, len)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(s: &[u8]) -> String {
        String::from_utf8(Reports::default().numbered(s.to_vec())).unwrap()
    }

    #[test]
    fn old_reports_become_numbered_ones() {
        assert_eq!(all(b"\x1b[MC\xc2\x9ah\x1b[MC\xc2\x9aj"), "\x1b[<35;122;72M\x1b[<35;122;74M");
        assert_eq!(all(b"a\x1b[M !\"b\x1b[M#!\""), "a\x1b[<0;1;2Mb\x1b[<0;1;2m", "a click, with typing around it");
        assert_eq!(all(b"\x1b[M`!!\x1b[MC\xc8\x80!"), "\x1b[<64;1;1M\x1b[<35;480;1M", "the wheel, a wide window");
        assert_eq!(all(b"\x1b[M \xff!"), "\x1b[<0;223;1M", "one byte a column");
        for same in ["x", "\x1b", "\x1b[A", "\x1b[<35;154;72M", "\x1b[I", "h\u{e9}", "\x1b[200~MM\x1b[201~"] {
            assert_eq!(all(same.as_bytes()), same);
        }
    }

    #[test]
    fn a_report_in_pieces_is_put_together() {
        let s = b"\x1b[MC\xc2\x9ahok";
        for cut in 3..s.len() {
            let mut r = Reports::default();
            let mut out = r.numbered(s[..cut].to_vec());
            out.extend(r.numbered(s[cut..].to_vec()));
            assert_eq!(out, b"\x1b[<35;122;72Mok", "cut at {cut}");
        }
    }
}
