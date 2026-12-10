//! The `.cim` skin image reader: a file named with the `.cim` extension
//! is one zlib stream whose content is a big-endian header (width, height
//! and a pixel format code, each 32 bits) and then the rows of pixels, top
//! row first, tightly packed.
//!
//! It is one more format on the skin images' one path: admission's header
//! read ([`header`]) and the atlas's decode ([`decode`]) inflate the
//! header through the same function ([`Inflater::header`]), from at most
//! the file's first [`HEADER_BYTES`], and check it before any pixel
//! memory. The pixels are inflated into a buffer of
//! exactly the length the header implies and the stream is stopped there:
//! a stream that ends short, runs past it, or carries bytes after its end
//! refuses the image for its reason ([`CimError`]). The working memory is
//! the inflater's fixed state (its 32 KiB window included), the one pixel
//! buffer and its RGBA8 copy, each charged before it is allocated.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::fs::File;

use image::RgbaImage;
use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use super::decode::{self, DecodeError, Halt, Mode, Probe, Site};
use super::{HEADER_BYTES, MAX_IMAGE_TEXELS, MAX_SIDE, Unbanded};

/// The header's bytes: width, height and format code.
const HEADER_LEN: usize = 12;

const INFLATE_STEP: usize = 1 << 20;

/// The most decoded bytes one image holds at once: the native pixels and
/// their RGBA8 copy at [`MAX_IMAGE_TEXELS`], 4 bytes a texel each at most.
pub(crate) const DECODED_BYTES: u64 = 8 * MAX_IMAGE_TEXELS;

/// Whether `name` is read by this reader: it ends with `.cim`, in any
/// ASCII case.
pub(crate) fn names(name: &std::path::Path) -> bool {
    name.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cim"))
}

/// A pixel format, by its code in the header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CimFormat {
    /// 1: one byte a texel, its alpha: zero RGB with that alpha.
    Alpha,
    /// 2: luminance, then alpha.
    LuminanceAlpha,
    /// 3: red, green, blue.
    Rgb888,
    /// 4: red, green, blue, alpha.
    Rgba8888,
    /// 5: a little-endian 16-bit texel, red in its top 5 bits, green in
    /// the next 6, blue in the low 5.
    Rgb565,
    /// 6: a little-endian 16-bit texel, red, green, blue and alpha 4 bits
    /// each from its top.
    Rgba4444,
}

impl CimFormat {
    fn of_code(code: u32) -> Option<Self> {
        Some(match code {
            1 => Self::Alpha,
            2 => Self::LuminanceAlpha,
            3 => Self::Rgb888,
            4 => Self::Rgba8888,
            5 => Self::Rgb565,
            6 => Self::Rgba4444,
            _ => return None,
        })
    }

    /// The bytes of one texel.
    const fn bytes(self) -> usize {
        match self {
            Self::Alpha => 1,
            Self::LuminanceAlpha | Self::Rgb565 | Self::Rgba4444 => 2,
            Self::Rgb888 => 3,
            Self::Rgba8888 => 4,
        }
    }

    /// Texel `src` (of [`Self::bytes`] bytes) in RGBA8: a 5-, 6- or 4-bit
    /// field `v` widened to the nearest of `v · 255 / max`.
    fn rgba(self, src: &[u8]) -> [u8; 4] {
        let at = |i: usize| src.get(i).copied().unwrap_or(0);
        let wide = || u16::from_le_bytes([at(0), at(1)]);
        match self {
            Self::Alpha => [0, 0, 0, at(0)],
            Self::LuminanceAlpha => [at(0), at(0), at(0), at(1)],
            Self::Rgb888 => [at(0), at(1), at(2), u8::MAX],
            Self::Rgba8888 => [at(0), at(1), at(2), at(3)],
            Self::Rgb565 => {
                let v = wide();
                [widen(v >> 11, 5), widen(v >> 5, 6), widen(v, 5), u8::MAX]
            }
            Self::Rgba4444 => {
                let v = wide();
                [
                    widen(v >> 12, 4),
                    widen(v >> 8, 4),
                    widen(v >> 4, 4),
                    widen(v, 4),
                ]
            }
        }
    }
}

/// The low `bits` of `v` widened to 8 bits, to the nearest.
fn widen(v: u16, bits: u32) -> u8 {
    let max = (1_u32 << bits) - 1;
    let v = u32::from(v) & max;
    u8::try_from((v * 255 + max / 2) / max).unwrap_or(u8::MAX)
}

/// A header's dimensions and pixel format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CimHeader {
    pub dims: [u32; 2],
    pub format: CimFormat,
}

/// Why a `.cim` file's stream was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CimError {
    /// Not a zlib stream, corrupt, or its checksum does not match.
    #[error("its zlib stream is corrupt")]
    Zlib,
    /// The stream ends before its header and pixels, or the file ends
    /// before the stream does.
    #[error("its stream ends short of its pixels")]
    Short,
    /// The stream holds more than its header and pixels.
    #[error("its stream runs past its pixels")]
    Overrun,
    /// Bytes follow the stream's end.
    #[error("bytes follow its stream's end")]
    Trailing,
    /// The pixel format code is not one of 1 to 6.
    #[error("its pixel format code {0} is unknown")]
    Format(u32),
}

/// How far an inflation into a buffer went.
enum Fill {
    Full,
    /// The stream ended first.
    Ended,
    /// The input ran out first.
    Starved,
}

/// One stream's inflation over its encoded bytes.
struct Inflater<'a> {
    state: Box<InflateState>,
    input: &'a [u8],
    used: usize,
    /// Where the input the inflater may read ends: the header's prefix
    /// while the header is read, then the whole input.
    end: usize,
    ended: bool,
}

impl<'a> Inflater<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self {
            state: InflateState::new_boxed(DataFormat::Zlib),
            input,
            used: 0,
            end: input.len(),
            ended: false,
        }
    }

    /// The next input of at most [`INFLATE_STEP`] bytes, up to `end`.
    fn next_input(&self, end: usize) -> &'a [u8] {
        let stop = end.min(self.used.saturating_add(INFLATE_STEP));
        self.input.get(self.used..stop).unwrap_or_default()
    }

    /// Inflates into `out` until it is full, the stream ends or the input
    /// runs out, calling `ask` before each inflate call.
    fn fill<E: From<CimError>>(
        &mut self,
        out: &mut [u8],
        ask: &mut dyn FnMut() -> Result<(), E>,
    ) -> Result<Fill, E> {
        let mut written = 0;
        while written < out.len() {
            if self.ended {
                return Ok(Fill::Ended);
            }
            ask()?;
            let input = self.next_input(self.end);
            let output = out.get_mut(written..).unwrap_or_default();
            let r = inflate(&mut self.state, input, output, MZFlush::None);
            self.used = self.used.saturating_add(r.bytes_consumed);
            written = written.saturating_add(r.bytes_written);
            match r.status {
                Ok(MZStatus::StreamEnd) => self.ended = true,
                Ok(_) if r.bytes_consumed == 0 && r.bytes_written == 0 => {
                    return Ok(Fill::Starved);
                }
                Ok(_) => {}
                Err(MZError::Buf) => return Ok(Fill::Starved),
                Err(_) => return Err(CimError::Zlib.into()),
            }
        }
        Ok(Fill::Full)
    }

    /// The header, inflated into a fixed buffer from at most the first
    /// [`HEADER_BYTES`] of the input, and its format code checked. With
    /// `more`, the input is itself a prefix of the file. A header that
    /// needs more than that prefix is [`DecodeError::HeaderTooLarge`],
    /// whether admission or the atlas's reload reads it.
    fn header(&mut self, more: bool) -> Result<CimHeader, DecodeError> {
        let prefix = self
            .input
            .len()
            .min(usize::try_from(HEADER_BYTES).unwrap_or(usize::MAX));
        let more = more || self.input.len() > prefix;
        self.end = prefix;
        let mut raw = [0_u8; HEADER_LEN];
        let filled = self.fill(&mut raw, &mut || Ok::<(), DecodeError>(()))?;
        self.end = self.input.len();
        match filled {
            Fill::Full => {}
            Fill::Starved if more => return Err(DecodeError::HeaderTooLarge),
            Fill::Starved | Fill::Ended => return Err(DecodeError::Cim(CimError::Short)),
        }
        let (fields, _) = raw.as_chunks::<4>();
        let field = |i: usize| fields.get(i).map_or(0, |&b| u32::from_be_bytes(b));
        let code = field(2);
        let format = CimFormat::of_code(code).ok_or(DecodeError::Cim(CimError::Format(code)))?;
        Ok(CimHeader {
            dims: [field(0), field(1)],
            format,
        })
    }

    /// Checks that the stream ends where its content did and that nothing
    /// follows it: one more byte inflated is an overrun. `ask` is called
    /// before each inflate call.
    fn finish(&mut self, ask: &mut dyn FnMut() -> Result<(), Halt>) -> Result<(), Halt> {
        let mut probe = [0_u8; 1];
        while !self.ended {
            ask()?;
            let input = self.next_input(self.input.len());
            let r = inflate(&mut self.state, input, &mut probe, MZFlush::None);
            self.used = self.used.saturating_add(r.bytes_consumed);
            if r.bytes_written > 0 {
                return Err(CimError::Overrun.into());
            }
            match r.status {
                Ok(MZStatus::StreamEnd) => self.ended = true,
                Ok(_) if r.bytes_consumed == 0 => return Err(CimError::Short.into()),
                Ok(_) => {}
                Err(MZError::Buf) => return Err(CimError::Short.into()),
                Err(_) => return Err(CimError::Zlib.into()),
            }
        }
        if self.used < self.input.len() {
            return Err(CimError::Trailing.into());
        }
        Ok(())
    }
}

impl From<CimError> for DecodeError {
    fn from(e: CimError) -> Self {
        Self::Cim(e)
    }
}

impl From<CimError> for Halt {
    fn from(e: CimError) -> Self {
        Self::Failed(e.into())
    }
}

/// How a header of `dims` decodes: whole, or past [`MAX_IMAGE_TEXELS`]
/// not at all.
fn probe(header: CimHeader) -> Probe {
    let [w, h] = header.dims;
    let whole = u64::from(w) * u64::from(h) <= MAX_IMAGE_TEXELS;
    Probe {
        dims: header.dims,
        mode: if whole {
            Ok(Mode::Cim(header.format))
        } else {
            Err(Unbanded::Format)
        },
    }
}

/// The header of `file` (`len` bytes long), inflated from at most its
/// first [`HEADER_BYTES`], and how it decodes. The caller checks its
/// dimensions against the side and texel caps
/// ([`checked_header`](super::checked_header)) before any pixel memory.
pub(crate) fn header(file: &mut File, len: u64) -> Result<Probe, DecodeError> {
    let (bytes, more) =
        decode::read_capped(file, len, HEADER_BYTES, &|| false).map_err(decode::io_error)?;
    Inflater::new(&bytes).header(more).map(probe)
}

/// Decodes `bytes`, a `.cim` admitted with `expect`, into RGBA8 with
/// straight alpha: the header inflated and checked again, the pixels
/// inflated into a buffer of exactly their length and the stream checked
/// to end there with nothing after it, the encoded bytes freed, then the
/// pixels converted and their buffer freed. The pixel buffer and its RGBA8
/// copy are charged to [`DECODED_BYTES`] before each is allocated. Pixels
/// are zeroed up to one [`INFLATE_STEP`] ahead of those inflated; `cancel`
/// is asked before each inflate call, of at most that much input and
/// output, and before the conversion.
///
/// # Errors
///
/// [`Halt::Cancelled`] once `cancel` answers yes. [`DecodeError::Changed`]
/// for other dimensions and [`DecodeError::HeaderChanged`] for another
/// format, before any pixel memory; [`DecodeError::Refused`] for a charge
/// past the bound or a buffer the allocator refused; [`DecodeError::Cim`]
/// for the stream.
pub(crate) fn decode(
    bytes: Vec<u8>,
    expect: CimHeader,
    cancel: &dyn Fn() -> bool,
) -> Result<RgbaImage, Halt> {
    decode_within(bytes, expect, DECODED_BYTES, cancel)
}

/// [`decode`] with the decoded bytes bounded at `limit`.
fn decode_within(
    bytes: Vec<u8>,
    expect: CimHeader,
    limit: u64,
    cancel: &dyn Fn() -> bool,
) -> Result<RgbaImage, Halt> {
    let mut left = limit;
    let mut charge = |n: u64| {
        left = left.checked_sub(n).ok_or(DecodeError::Refused)?;
        Ok::<(), DecodeError>(())
    };
    let [w, h] = expect.dims;
    let texels = u64::from(w) * u64::from(h);
    let pixels = {
        let mut inflater = Inflater::new(&bytes);
        let now = inflater.header(false)?;
        if now.dims != expect.dims {
            return Err(DecodeError::Changed.into());
        }
        if now.format != expect.format {
            return Err(DecodeError::HeaderChanged.into());
        }
        if w > MAX_SIDE || h > MAX_SIDE || texels > MAX_IMAGE_TEXELS {
            return Err(DecodeError::Refused.into());
        }
        let step = u64::try_from(expect.format.bytes()).unwrap_or(u64::MAX);
        let native = texels * step;
        charge(native)?;
        let total = usize::try_from(native).map_err(|_| DecodeError::Refused)?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(total)
            .map_err(|_| DecodeError::Refused)?;
        let mut ask = || decode::checkpoint(cancel, Site::Band).map_err(|_| Halt::Cancelled);
        while pixels.len() < total {
            let from = pixels.len();
            pixels.resize(total.min(from.saturating_add(INFLATE_STEP)), 0);
            let step = pixels.get_mut(from..).unwrap_or_default();
            match inflater.fill(step, &mut ask)? {
                Fill::Full => {}
                Fill::Ended | Fill::Starved => return Err(CimError::Short.into()),
            }
        }
        inflater.finish(&mut ask)?;
        if expect.format != CimFormat::Rgba8888 {
            ask()?;
        }
        #[cfg(any(test, feature = "dev-tools"))]
        crate::dev::whole_decode();
        pixels
    };
    drop(bytes);
    if expect.format == CimFormat::Rgba8888 {
        return RgbaImage::from_raw(w, h, pixels).ok_or(DecodeError::Refused.into());
    }
    charge(texels * 4)?;
    let mut out = decode::zeroed(texels * 4)?;
    for (src, dst) in pixels
        .chunks_exact(expect.format.bytes())
        .zip(out.as_chunks_mut::<4>().0)
    {
        *dst = expect.format.rgba(src);
    }
    drop(pixels);
    RgbaImage::from_raw(w, h, out).ok_or(DecodeError::Refused.into())
}

#[cfg(test)]
mod tests;
