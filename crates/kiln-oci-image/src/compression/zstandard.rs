//! Decompression of zstd data.
//!
//! The data can consist of several frames, and of frames that a decoder must skip. The format
//! `zstd:chunked` uses both.
//!
//! The optional checksum of a frame is not verified, because the digest of the layer already covers
//! the data.

use std::io::{self, BufRead, Read};

use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};

use super::CompressionError;
use crate::limits::MAX_ZSTD_WINDOW;

/// The first bytes of a frame.
const FRAME_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// Returns whether the bytes are the start of a frame.
pub(super) fn is_frame(start: &[u8]) -> bool {
    match start.first_chunk() {
        Some(&FRAME_MAGIC) => true,
        // A frame that a decoder must skip.
        Some([kind, 0x2a, 0x4d, 0x18]) => kind & 0xf0 == 0x50,
        _ => false,
    }
}

/// A reader that decompresses zstd data.
pub(crate) struct ZstandardReader<R> {
    /// The compressed data.
    source: R,
    /// The decoder of the current frame. It has the state "finished" before the first frame.
    decoder: FrameDecoder,
}

impl<R: BufRead> ZstandardReader<R> {
    /// Returns a reader for data that starts with a frame.
    pub(crate) fn new(source: R) -> Self {
        let mut decoder = FrameDecoder::new();
        decoder.set_max_window_size(MAX_ZSTD_WINDOW);
        Self { source, decoder }
    }

    /// Returns the source.
    pub(crate) fn into_source(self) -> R {
        self.source
    }

    /// Reads the header of the next frame that has content. Returns false at the end of the data.
    fn start_frame(&mut self) -> io::Result<bool> {
        loop {
            if self.source.fill_buf()?.is_empty() {
                return Ok(false);
            }
            match self.decoder.reset(&mut self.source) {
                Ok(()) => return Ok(true),
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => {
                    let mut skipped = (&mut self.source).take(length.into());
                    if io::copy(&mut skipped, &mut io::sink())? != u64::from(length) {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                }
                Err(error) => return Err(invalid(&error)),
            }
        }
    }
}

/// Returns the error for data that the decoder refuses.
fn invalid(error: &FrameDecoderError) -> io::Error {
    CompressionError::Zstandard(error.to_string()).into()
}

impl<R: BufRead> Read for ZstandardReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        loop {
            if self.decoder.can_collect() > 0 {
                return self.decoder.read(bytes);
            }
            if self.decoder.is_finished() {
                if !self.start_frame()? {
                    return Ok(0);
                }
            } else {
                let one_block = BlockDecodingStrategy::UptoBlocks(1);
                self.decoder
                    .decode_blocks(&mut self.source, one_block)
                    .map_err(|error| invalid(&error))?;
            }
        }
    }
}
