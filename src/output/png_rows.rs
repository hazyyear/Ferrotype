//! A PNG's picture data, made on every core.
//!
//! The `png` crate filters and compresses a picture as one stream on one core: 2 s for 12 megapixels, four fifths of
//! it in the compressor. Here each row is filtered as that crate filters it (the same filter chosen, the same
//! bytes), every row on its own, and the filtered bytes are compressed in pieces of `PIECE`, each on its own. A
//! piece ends on a whole byte (a sync flush), so the pieces one after the other are one stream, which is how pigz
//! makes a .gz file. A reader gets the same pixels. The bytes of the file are not the ones the crate writes: a piece
//! starts without the 32 KiB before it to look back at.
use rayon::prelude::*;

/// How much is compressed on its own. Smaller pieces compress a little worse (each starts with nothing to look
/// back at) and larger ones leave cores idle on a small picture.
const PIECE: usize = 1 << 20;

/// 8-bit RGB: bytes to a pixel.
const BPP: usize = 3;

/// The contents of `IDAT` for an 8-bit RGB picture `w` pixels wide: a zlib stream of its filtered rows.
pub(super) fn idat(rgb: &[u8], w: usize) -> Result<Vec<u8>, String> {
    idat_in(rgb, w, PIECE)
}

fn idat_in(rgb: &[u8], w: usize, piece: usize) -> Result<Vec<u8>, String> {
    let filtered = filter_rows(rgb, w * BPP);
    // The last piece ends the stream. A picture with no rows is that one piece, of nothing.
    let last = filtered.len().saturating_sub(1) / piece;
    let pieces: Vec<&[u8]> = if filtered.is_empty() { vec![&[]] } else { filtered.chunks(piece).collect() };
    let made: Vec<(Vec<u8>, u32)> = pieces.par_iter().enumerate().map(|(i, p)| Ok((deflate(p, i == last)?, adler(p)))).collect::<Result<_, String>>()?;
    let mut out = Vec::with_capacity(6 + made.iter().map(|m| m.0.len()).sum::<usize>());
    // A zlib stream's two first bytes: deflate with a 32 KiB window, the default level, no dictionary.
    out.extend([0x78, 0x9c]);
    let mut sum = 1;
    for ((bytes, a), p) in made.iter().zip(&pieces) {
        out.extend(bytes);
        sum = adler_joined(sum, *a, p.len());
    }
    out.extend(sum.to_be_bytes());
    Ok(out)
}

/// Every row with its filter's number in front: what the `png` crate hands its compressor (`Filter::Adaptive`, its
/// default). A row only needs the row above it, so the rows are made side by side.
fn filter_rows(rgb: &[u8], len: usize) -> Vec<u8> {
    if len == 0 {
        return vec![];
    }
    let mut out = vec![0u8; rgb.len() / len * (len + 1)];
    let black = vec![0u8; len];
    out.par_chunks_mut(len + 1).enumerate().for_each_init(|| vec![0u8; len], |tried, (y, row)| {
        let above = if y == 0 { &black[..] } else { &rgb[(y - 1) * len..][..len] };
        let (kind, best) = row.split_first_mut().expect("a row has its filter's number in front");
        *kind = filter_row(above, &rgb[y * len..][..len], tried, best);
    });
    out
}

/// One row through the filter that leaves the smallest numbers, as the `png` crate chooses: Up, Sub, Average and
/// Paeth are tried in that order, a later one wins a tie, and one that leaves nothing but zeros is taken at once.
/// The filtered row goes into `best`, and the filter's number comes back.
fn filter_row(above: &[u8], row: &[u8], tried: &mut [u8], best: &mut [u8]) -> u8 {
    let mut least = u64::MAX;
    let mut choice = 0;
    // The first pixel has none to its left; after it each value has the one a pixel before it (`left`), the one
    // above (`up`) and the one above that one (`up_left`).
    let n = BPP.min(row.len());
    let (left, here, up, up_left) = (&row[..row.len() - n], &row[n..], &above[n..], &above[..row.len() - n]);
    for kind in [2u8, 1, 3, 4] {
        let (first, rest) = tried.split_at_mut(n);
        match kind {
            2 => {
                first.iter_mut().zip(row).zip(above).for_each(|((o, v), b)| *o = v.wrapping_sub(*b));
                rest.iter_mut().zip(here).zip(up).for_each(|((o, v), b)| *o = v.wrapping_sub(*b));
            }
            1 => {
                first.copy_from_slice(&row[..n]);
                rest.iter_mut().zip(here).zip(left).for_each(|((o, v), a)| *o = v.wrapping_sub(*a));
            }
            3 => {
                first.iter_mut().zip(row).zip(above).for_each(|((o, v), b)| *o = v.wrapping_sub(b / 2));
                rest.iter_mut().zip(here).zip(left).zip(up).for_each(|(((o, v), a), b)| *o = v.wrapping_sub(((*a as u16 + *b as u16) / 2) as u8));
            }
            _ => {
                // With nothing to the left, Paeth's guess is the value above.
                first.iter_mut().zip(row).zip(above).for_each(|((o, v), b)| *o = v.wrapping_sub(*b));
                rest.iter_mut().zip(here).zip(left).zip(up).zip(up_left).for_each(|((((o, v), a), b), c)| *o = v.wrapping_sub(paeth(*a, *b, *c)));
            }
        }
        let cost: u64 = tried.iter().map(|v| (*v as i8).unsigned_abs() as u64).sum();
        if cost <= least {
            (least, choice) = (cost, kind);
            best.copy_from_slice(tried);
            if cost == 0 {
                break;
            }
        }
    }
    choice
}

/// Paeth's guess for a value from its neighbours: the one of left, above and above-left nearest to
/// left + above - above-left, the earlier one at a tie.
#[inline]
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a, b, c) = (a as i16, b as i16, c as i16);
    let (pa, pb, pc) = ((b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs());
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// `piece` as deflate data that ends on a whole byte, so the next piece's can follow it; the `last` one ends the
/// stream.
fn deflate(piece: &[u8], last: bool) -> Result<Vec<u8>, String> {
    use flate2::{Compress, Compression, FlushCompress, Status};
    /// One call of the compressor, with room for what it gives made first.
    fn step(c: &mut Compress, from: &[u8], out: &mut Vec<u8>, how: FlushCompress) -> Result<Status, String> {
        if out.capacity() - out.len() < 1024 {
            out.reserve(out.capacity().max(4096));
        }
        c.compress_vec(from, out, how).map_err(|e| e.to_string())
    }
    let mut c = Compress::new(Compression::default(), false);
    let mut out = Vec::with_capacity(piece.len() / 2 + 1024);
    let how = if last { FlushCompress::Finish } else { FlushCompress::Sync };
    loop {
        let fed = c.total_in() as usize;
        let status = step(&mut c, &piece[fed..], &mut out, how)?;
        if status == Status::StreamEnd {
            return Ok(out);
        }
        if !last && c.total_in() as usize == piece.len() {
            break;
        }
    }
    // The flush is asked for: take what it still holds, until nothing more comes (as flate2's own writer does).
    loop {
        let before = c.total_out();
        step(&mut c, &[], &mut out, FlushCompress::None)?;
        if c.total_out() == before {
            return Ok(out);
        }
    }
}

/// The largest prime below 2^16, which Adler-32's two sums are taken modulo.
const ADLER: u32 = 65521;

/// Adler-32 of `bytes`: the check a zlib stream ends with.
fn adler(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    // 5552 bytes are the most the sums can take before they could pass 2^32.
    for part in bytes.chunks(5552) {
        for v in part {
            a += *v as u32;
            b += a;
        }
        a %= ADLER;
        b %= ADLER;
    }
    b << 16 | a
}

/// Adler-32 of two runs of bytes one after the other, from each run's own (`first`, `second`) and the length of
/// the second. The first sum is 1 and every byte; the second is the first sum as it stood after each byte.
fn adler_joined(first: u32, second: u32, second_len: usize) -> u32 {
    let (a1, b1, a2, b2) = (first & 0xffff, first >> 16, second & 0xffff, second >> 16);
    let n = (second_len % ADLER as usize) as u64;
    // Every one of the second run's `second_len` steps started `a1 - 1` higher than it did on its own.
    let lift = (n * ((a1 + ADLER - 1) % ADLER) as u64 % ADLER as u64) as u32;
    ((b1 + b2 + lift) % ADLER) << 16 | (a1 + a2 + ADLER - 1) % ADLER
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn random(seed: u64) -> impl FnMut(usize) -> usize {
        let mut s = seed;
        move |n| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s % n as u64) as usize
        }
    }

    /// A picture of one of several kinds: noise, a soft slope, flat colour, black, and rows that repeat.
    fn picture(w: usize, h: usize, kind: usize, r: &mut impl FnMut(usize) -> usize) -> Vec<u8> {
        let mut px = vec![0u8; w * h * 3];
        for (i, v) in px.iter_mut().enumerate() {
            let (x, y, c) = (i / 3 % w, i / 3 / w, i % 3);
            *v = match kind {
                0 => r(256) as u8,
                1 => ((x * 3 + y * 5 + c * 40) / 2 + r(3)) as u8,
                2 => [200, 100, 50][c],
                3 => 0,
                _ => ((x * 7 + c * 90) % 256) as u8,
            };
        }
        px
    }

    /// What is inside a zlib stream. An error for one that is damaged or whose check at the end is wrong.
    fn inflated(zlib: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut out = vec![];
        flate2::read::ZlibDecoder::new(zlib).read_to_end(&mut out)?;
        Ok(out)
    }

    /// The filtered rows the `png` crate compresses for this picture: its file's `IDAT`, inflated.
    fn filtered_by_the_crate(rgb: &[u8], w: usize) -> Vec<u8> {
        let mut file = vec![];
        let mut enc = png::Encoder::new(&mut file, w as u32, (rgb.len() / 3 / w) as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(rgb).unwrap();
        wr.finish().unwrap();
        let mut data = vec![];
        let mut at = 8;
        while at < file.len() {
            let n = u32::from_be_bytes(file[at..at + 4].try_into().unwrap()) as usize;
            if &file[at + 4..at + 8] == b"IDAT" {
                data.extend(&file[at + 8..at + 8 + n]);
            }
            at += 12 + n;
        }
        inflated(&data).unwrap()
    }

    #[test]
    fn rows_are_filtered_as_the_crate_filters_them_and_the_pieces_make_one_stream() {
        let mut r = random(0x9E37_79B9_7F4A_7C15);
        for round in 0..120 {
            let (w, h) = ([1, 2, 3, 4, 11, 12, 33, 64, 100, 257][r(10)], [1, 2, 3, 9, 40][r(5)]);
            let rgb = picture(w, h, round % 5, &mut r);
            let want = filtered_by_the_crate(&rgb, w);
            assert_eq!(filter_rows(&rgb, w * 3), want, "{w} x {h}, kind {}", round % 5);
            // Whatever the size of a piece: one byte, a few, a row and a bit, more than the whole picture.
            for piece in [1, 7, w * 3 + 2, 1000, want.len(), want.len() + 1].into_iter().filter(|p| want.len() / p <= 300) {
                let made = idat_in(&rgb, w, piece).unwrap();
                assert_eq!(inflated(&made).unwrap(), want, "{w} x {h}, pieces of {piece}");
            }
        }
        // A piece that ends exactly where the picture does, at the size the app uses, and one that doesn't.
        for (w, h) in [(349_525, 2), (700, 601)] {
            let rgb = picture(w, h, 1, &mut r);
            let made = idat(&rgb, w).unwrap();
            assert_eq!(inflated(&made).unwrap(), filtered_by_the_crate(&rgb, w), "{w} x {h}");
        }
        // No rows at all: still a stream, of nothing.
        assert_eq!(inflated(&idat(&[], 5).unwrap()).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn the_check_at_the_end_is_the_one_zlib_writes_whole_or_from_pieces() {
        let mut r = random(0x2545_F491_4F6C_DD1D);
        for n in [0usize, 1, 2, 5551, 5552, 5553, 65_521, 70_000, 200_003] {
            // Mostly high values, so the sums pass the modulus often.
            let bytes: Vec<u8> = (0..n).map(|_| 255 - r(9) as u8).collect();
            let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
            std::io::Write::write_all(&mut z, &bytes).unwrap();
            let z = z.finish().unwrap();
            let want = u32::from_be_bytes(z[z.len() - 4..].try_into().unwrap());
            assert_eq!(adler(&bytes), want, "{n} bytes");
            for cut in [0, 1, n / 3, n.saturating_sub(1), n] {
                let cut = cut.min(n);
                assert_eq!(adler_joined(adler(&bytes[..cut]), adler(&bytes[cut..]), n - cut), want, "{n} bytes cut at {cut}");
            }
        }
    }

    #[test]
    fn a_stream_with_a_wrong_check_is_not_one_the_reader_takes() {
        // What the other tests lean on: the reader used there refuses a stream whose check is off by one.
        let mut made = idat_in(&[1, 2, 3, 4, 5, 6], 2, 4).unwrap();
        assert!(inflated(&made).is_ok());
        let n = made.len();
        made[n - 1] ^= 1;
        assert!(inflated(&made).is_err());
    }
}
