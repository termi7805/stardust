#[derive(Default)]
enum At {
    #[default]
    Text,
    Escape,
    Order(Vec<u8>),
}

#[derive(Default)]
pub struct Lines {
    at: At,
    row: usize,
}

const MAX_ORDER: usize = 32;
const MAX_GAP: usize = 4000;

impl Lines {
    pub fn read(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            match &mut self.at {
                At::Text if byte == 0x1b => self.at = At::Escape,
                At::Text => {
                    self.row += usize::from(byte == b'\n');
                    out.push(byte);
                }
                At::Escape if byte == b'[' => self.at = At::Order(vec![]),
                At::Escape => {
                    out.extend([0x1b, byte]);
                    self.at = At::Text;
                }
                At::Order(order) if matches!(byte, 0x20..=0x3f) && order.len() < MAX_ORDER => {
                    order.push(byte);
                }
                At::Order(order) => {
                    let order = std::mem::take(order);
                    self.at = At::Text;
                    self.obey(&order, byte, &mut out);
                }
            }
        }
        out
    }

    fn obey(&mut self, order: &[u8], last: u8, out: &mut Vec<u8>) {
        let first = order.split(|byte| *byte == b';').next().unwrap_or_default();
        let number = std::str::from_utf8(first).ok().and_then(|n| n.parse().ok());
        let number: usize = number.unwrap_or(1).max(1);
        match last {
            b'C' => out.extend(std::iter::repeat_n(b' ', number.min(MAX_GAP))),
            b'H' | b'f' if number - 1 == self.row => out.push(b'\r'),
            b'H' | b'f' => {
                self.row = number - 1;
                out.push(b'\n');
            }
            b'A' | b'B' | b'E' | b'F' | b'J' => out.push(b'\n'),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_console_draws_is_read_as_lines() {
        let drawn = "\x1b[?25l\x1b[2J\x1b[m\x1b[HOpening\x1b[1Cbrowser\x1b[3;1Hhttps://x.com/a\
            \x1b[4;1H\x1b]0;title\x07\x1b[94mPaste\x1b[3Ccode\x1b[39m >\x1b[?25h";
        for size in [1, 2, 5, 4096] {
            let mut lines = Lines::default();
            let pieces = drawn.as_bytes().chunks(size);
            let text: Vec<_> = pieces.flat_map(|piece| lines.read(piece)).collect();
            let text = String::from_utf8(text).unwrap();
            let all: Vec<_> = text.split(['\r', '\n']).filter(|line| !line.is_empty()).collect();
            let prompt = "\x1b]0;title\x07Paste   code >";
            assert_eq!(all, ["Opening browser", "https://x.com/a", prompt], "de {size}");
        }
    }

    #[test]
    fn an_order_without_end_does_not_grow() {
        let mut lines = Lines::default();
        assert!(lines.read(b"\x1b[").is_empty());
        let text = lines.read(&[b'1'; 100]);
        assert!(text.len() < 100 && lines.read(b"\x1b[999999999C").len() == MAX_GAP);
    }
}
