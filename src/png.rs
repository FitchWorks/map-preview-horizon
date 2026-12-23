//! A small PNG reader for the textures the slot's frame and glass are cut
//! from: the mod API gives a resource pack's files, not an item texture's
//! pixels. Every colour type and bit depth; not interlaced files, which read
//! as None (the slot then shows the plain picture). Checksums aren't checked.

/// The longest side read.
const MAX_SIDE: usize = 4096;

/// A PNG file's pixels as RGBA8, row by row from the top left, its width and height.
pub fn decode(file: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut rest = file.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let mut header: Option<&[u8]> = None;
    let (mut palette, mut clear, mut packed) = (&[][..], &[][..], Vec::new());
    while let Some((len, tail)) = rest.split_first_chunk::<4>() {
        let len = u32::from_be_bytes(*len) as usize;
        let (kind, tail) = tail.split_first_chunk::<4>()?;
        let data = tail.get(..len)?;
        match kind {
            b"IHDR" => header = Some(data),
            b"PLTE" => palette = data,
            b"tRNS" => clear = data,
            b"IDAT" => packed.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        rest = tail.get(len.checked_add(4)?..)?;
    }
    let &[w0, w1, w2, w3, h0, h1, h2, h3, depth, colour, 0, 0, 0] = header? else {
        return None;
    };
    let (width, height) = (u32::from_be_bytes([w0, w1, w2, w3]), u32::from_be_bytes([h0, h1, h2, h3]));
    let (w, h) = (width as usize, height as usize);
    if !(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h) {
        return None;
    }
    let channels = match (colour, depth) {
        (0, 1 | 2 | 4 | 8 | 16) | (3, 1 | 2 | 4 | 8) => 1,
        (2, 8 | 16) => 3,
        (4, 8 | 16) => 2,
        (6, 8 | 16) => 4,
        _ => return None,
    };
    let bits = usize::from(depth) * channels;
    let stride = (w * bits).div_ceil(8);
    let mut raw = inflate(packed.get(2..)?, h * (stride + 1))?;
    unfilter(&mut raw, stride, bits.div_ceil(8))?;

    let mut out = Vec::with_capacity(w * h * 4);
    for row in raw.chunks_exact(stride + 1) {
        let row = &row[1..];
        // Sample `i` of the row, as the file keeps it.
        let sample = |i: usize| -> u16 {
            match depth {
                16 => u16::from_be_bytes([row[i * 2], row[i * 2 + 1]]),
                8 => u16::from(row[i]),
                d => {
                    let (d, at) = (usize::from(d), i * usize::from(d));
                    u16::from(row[at / 8] >> (8 - d - at % 8)) & ((1 << d) - 1)
                }
            }
        };
        // A sample as 8 bits.
        let byte = |v: u16| match depth {
            16 => (v >> 8) as u8,
            d => (u32::from(v) * 255 / ((1 << d) - 1)) as u8,
        };
        // The one grey or colour `tRNS` makes clear.
        let is_clear = |samples: &[u16]| {
            clear.len() == samples.len() * 2
                && clear.chunks_exact(2).zip(samples).all(|(c, s)| u16::from_be_bytes([c[0], c[1]]) == *s)
        };
        for x in 0..w {
            let s = |c: usize| sample(x * channels + c);
            out.extend_from_slice(&match colour {
                0 => {
                    let v = byte(s(0));
                    [v, v, v, if is_clear(&[s(0)]) { 0 } else { 255 }]
                }
                2 => {
                    let rgb = [s(0), s(1), s(2)];
                    let [r, g, b] = rgb.map(byte);
                    [r, g, b, if is_clear(&rgb) { 0 } else { 255 }]
                }
                3 => {
                    let i = usize::from(s(0));
                    let rgb = palette.get(i * 3..i * 3 + 3)?;
                    [rgb[0], rgb[1], rgb[2], clear.get(i).copied().unwrap_or(255)]
                }
                4 => {
                    let v = byte(s(0));
                    [v, v, v, byte(s(1))]
                }
                _ => [s(0), s(1), s(2), s(3)].map(byte),
            });
        }
    }
    Some((out, width, height))
}

/// Undoes each row's filter in place (`raw`: rows of a filter byte and
/// `stride` bytes; `bpp`: a pixel's bytes, at least 1).
fn unfilter(raw: &mut [u8], stride: usize, bpp: usize) -> Option<()> {
    let line = stride + 1;
    for start in (0..raw.len()).step_by(line) {
        let filter = raw[start];
        for i in start + 1..start + line {
            let has_left = i > start + bpp;
            let left = if has_left { raw[i - bpp] } else { 0 };
            let up = if start > 0 { raw[i - line] } else { 0 };
            let add = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                4 => {
                    let corner = if has_left && start > 0 { raw[i - line - bpp] } else { 0 };
                    paeth(left, up, corner)
                }
                _ => return None,
            };
            raw[i] = raw[i].wrapping_add(add);
        }
    }
    Some(())
}

fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let [a, b, c] = [left, up, corner].map(i16::from);
    let p = a + b - c;
    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
    if pa <= pb && pa <= pc {
        left
    } else if pb <= pc {
        up
    } else {
        corner
    }
}

/// Deflate's bits, lowest first.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn take(&mut self, count: usize) -> Option<usize> {
        let mut value = 0;
        for i in 0..count {
            let byte = *self.data.get(self.at / 8)?;
            value |= usize::from(byte >> (self.at % 8) & 1) << i;
            self.at += 1;
        }
        Some(value)
    }
}

/// A canonical Huffman code: how many codes each length has, and the symbols in code order.
struct Huffman {
    counts: [usize; 16],
    symbols: Vec<usize>,
}

impl Huffman {
    fn new(lengths: &[usize]) -> Self {
        let mut counts = [0; 16];
        let mut symbols = Vec::new();
        for len in 1..16 {
            let of_len = lengths.iter().enumerate().filter(|(_, l)| **l == len).map(|(s, _)| s);
            let before = symbols.len();
            symbols.extend(of_len);
            counts[len] = symbols.len() - before;
        }
        Self { counts, symbols }
    }

    fn read(&self, bits: &mut Bits<'_>) -> Option<usize> {
        let (mut code, mut first, mut index) = (0usize, 0usize, 0usize);
        for count in &self.counts[1..] {
            code |= bits.take(1)?;
            if code < first + count {
                return self.symbols.get(index + code.checked_sub(first)?).copied();
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

const LENGTH_BASE: [usize; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LENGTH_EXTRA: [usize; 29] =
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DISTANCE_BASE: [usize; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
/// The order the code-length code's own lengths come in.
const LENGTH_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// The deflate stream `data`, which must hold exactly `size` bytes (never more are made).
fn inflate(data: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut bits = Bits { data, at: 0 };
    let mut out: Vec<u8> = Vec::with_capacity(size);
    loop {
        let last = bits.take(1)? == 1;
        let (literals, distances) = match bits.take(2)? {
            0 => {
                let start = bits.at.div_ceil(8);
                let head = data.get(start..start + 4)?;
                let len = usize::from(u16::from_le_bytes([head[0], head[1]]));
                let stored = data.get(start + 4..start + 4 + len)?;
                if out.len() + len > size {
                    return None;
                }
                out.extend_from_slice(stored);
                bits.at = (start + 4 + len) * 8;
                if last {
                    break;
                }
                continue;
            }
            1 => {
                let mut lengths = [8; 288];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                (Huffman::new(&lengths), Huffman::new(&[5; 30]))
            }
            2 => {
                let literals = bits.take(5)? + 257;
                let total = literals + bits.take(5)? + 1;
                let mut code = [0; 19];
                for &at in &LENGTH_ORDER[..bits.take(4)? + 4] {
                    code[at] = bits.take(3)?;
                }
                let code = Huffman::new(&code);
                let mut lengths: Vec<usize> = Vec::with_capacity(total);
                while lengths.len() < total {
                    let (value, times) = match code.read(&mut bits)? {
                        16 => (*lengths.last()?, 3 + bits.take(2)?),
                        17 => (0, 3 + bits.take(3)?),
                        18 => (0, 11 + bits.take(7)?),
                        len => (len, 1),
                    };
                    lengths.resize(lengths.len() + times, value);
                }
                if lengths.len() != total {
                    return None;
                }
                (Huffman::new(&lengths[..literals]), Huffman::new(&lengths[literals..]))
            }
            _ => return None,
        };
        loop {
            match literals.read(&mut bits)? {
                256 => break,
                byte @ 0..256 => {
                    if out.len() == size {
                        return None;
                    }
                    out.push(byte as u8);
                }
                symbol => {
                    let i = symbol - 257;
                    let len = *LENGTH_BASE.get(i)? + bits.take(LENGTH_EXTRA[i])?;
                    let i = distances.read(&mut bits)?;
                    let distance = *DISTANCE_BASE.get(i)? + bits.take((i / 2).saturating_sub(1))?;
                    let from = out.len().checked_sub(distance)?;
                    if out.len() + len > size {
                        return None;
                    }
                    for k in from..from + len {
                        out.push(out[k]);
                    }
                }
            }
        }
        if last {
            break;
        }
    }
    (out.len() == size).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    include!("png_fixtures.rs");

    #[test]
    fn every_kind_of_png_reads() {
        for (name, file, w, h, rgba) in FIXTURES {
            assert_eq!(decode(file), Some((rgba.to_vec(), *w, *h)), "{name}");
        }
    }

    #[test]
    fn broken_files_are_refused() {
        assert_eq!(decode(b""), None);
        assert_eq!(decode(b"not a png"), None);
        for (name, file, ..) in FIXTURES {
            for cut in 0..file.len() - 12 {
                assert_eq!(decode(&file[..cut]), None, "{name} cut at {cut}");
            }
            // Any one byte changed: an answer or None, never a panic.
            for at in 0..file.len() {
                let mut bad = file.to_vec();
                bad[at] ^= 0x55;
                let _ = decode(&bad);
            }
        }
    }
}
