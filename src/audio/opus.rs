//! 16 kHz mono speech as Ogg Opus at 24 kbps: about 3 KB per second instead of WAV's 32 KB, so a slow
//! connection doesn't hold up cloud transcription. The same code runs on Mac and Windows.

use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use unsafe_libopus::{
    opus_decode_float, opus_decoder_create, opus_decoder_destroy, opus_encode_float, opus_encoder_create, opus_encoder_ctl, opus_encoder_destroy,
    OpusEncoder, OPUS_APPLICATION_VOIP, OPUS_SET_BITRATE_REQUEST,
};
use std::io::{Read, Seek, Write};

const FRAME: usize = 320; // 20 ms at 16 kHz
const SERIAL: u32 = 0x4D52;

/// Compresses audio as it arrives, so a two-hour meeting never has to fit in memory.
pub struct Encoder<W: Write> {
    raw: *mut OpusEncoder,
    out: PacketWriter<'static, W>,
    waiting: Vec<f32>,
    frames: u64,
}

fn failed(e: std::io::Error) -> String {
    format!("Couldn't compress the recording: {e}")
}

impl<W: Write> Encoder<W> {
    pub fn new(w: W) -> Result<Self, String> {
        let mut out = PacketWriter::new(w);
        let mut head = b"OpusHead\x01\x01\x00\x00".to_vec();
        head.extend_from_slice(&16_000u32.to_le_bytes());
        head.extend_from_slice(&[0, 0, 0]);
        out.write_packet(head, SERIAL, PacketWriteEndInfo::EndPage, 0).map_err(failed)?;
        out.write_packet(b"OpusTags\x06\x00\x00\x00murmur\x00\x00\x00\x00".to_vec(), SERIAL, PacketWriteEndInfo::EndPage, 0).map_err(failed)?;
        let mut status = 0;
        let raw = unsafe { opus_encoder_create(16_000, 1, OPUS_APPLICATION_VOIP, &mut status) };
        if raw.is_null() || status != 0 {
            return Err("Couldn't start the audio encoder.".into());
        }
        unsafe { opus_encoder_ctl!(raw, OPUS_SET_BITRATE_REQUEST, 24_000) };
        Ok(Encoder { raw, out, waiting: vec![], frames: 0 })
    }

    pub fn push(&mut self, samples: &[f32]) -> Result<(), String> {
        self.waiting.extend_from_slice(samples);
        // The last frame has to be marked as the end, so one is always held back.
        let ready = self.waiting.len().saturating_sub(1) / FRAME;
        for i in 0..ready {
            let frame: [f32; FRAME] = self.waiting[i * FRAME..(i + 1) * FRAME].try_into().unwrap();
            self.write(&frame, PacketWriteEndInfo::NormalPacket)?;
        }
        self.waiting.drain(..ready * FRAME);
        Ok(())
    }

    fn write(&mut self, frame: &[f32; FRAME], end: PacketWriteEndInfo) -> Result<(), String> {
        let mut out = vec![0u8; 1275];
        let n = unsafe { opus_encode_float(self.raw, frame.as_ptr(), FRAME as i32, out.as_mut_ptr(), out.len() as i32) };
        if n < 0 {
            return Err(format!("Couldn't compress the recording (error {n})."));
        }
        out.truncate(n as usize);
        self.frames += 1;
        // Ogg Opus counts time in 48 kHz samples whatever the input rate.
        self.out.write_packet(out, SERIAL, end, self.frames * FRAME as u64 * 3).map_err(failed)
    }

    pub fn finish(mut self) -> Result<(), String> {
        let mut frame = [0f32; FRAME];
        frame[..self.waiting.len()].copy_from_slice(&self.waiting);
        self.write(&frame, PacketWriteEndInfo::EndStream)?;
        self.out.inner_mut().flush().map_err(failed)
    }
}

impl<W: Write> Drop for Encoder<W> {
    fn drop(&mut self) {
        unsafe { opus_encoder_destroy(self.raw) };
    }
}

pub fn encode(samples: &[f32]) -> Result<Vec<u8>, String> {
    let mut bytes = vec![];
    let mut e = Encoder::new(&mut bytes)?;
    e.push(samples)?;
    e.finish()?;
    Ok(bytes)
}

/// Decodes mono or stereo Ogg Opus (Murmur's own recordings, voice notes) to 16 kHz mono.
pub fn decode(data: impl Read + Seek) -> Result<Vec<f32>, String> {
    decode_part(data, 0, usize::MAX)
}

/// Up to `most` samples, starting near sample `from`, so playing a long meeting doesn't unpack all of it.
pub fn decode_part(data: impl Read + Seek, from: usize, most: usize) -> Result<Vec<f32>, String> {
    let mut r = ogg::PacketReader::new(data);
    let mut next = || r.read_packet().map_err(|e| format!("Damaged Opus file: {e}"));
    let head = next()?.filter(|p| p.data.starts_with(b"OpusHead")).ok_or("Not an Opus file")?;
    let pre_skip = head.data.get(10..12).map_or(0, |b| u16::from_le_bytes([b[0], b[1]])) as usize / 3;
    next()?;
    let mut status = 0;
    let dec = unsafe { opus_decoder_create(16_000, 1, &mut status) };
    if dec.is_null() || status != 0 {
        return Err("Couldn't start the audio decoder.".into());
    }
    let mut out = vec![];
    let mut frame = vec![0f32; 1_920]; // the longest packet, 120 ms
    while let Ok(Some(p)) = next() {
        // `absgp_page` is where this packet's page ends, in 48 kHz samples.
        if (p.absgp_page() as usize / 3) < from {
            continue;
        }
        if out.len() >= most {
            break;
        }
        let n = unsafe { opus_decode_float(dec, p.data.as_ptr(), p.data.len() as i32, frame.as_mut_ptr(), frame.len() as i32, 0) };
        if n > 0 {
            out.extend_from_slice(&frame[..n as usize]);
        }
    }
    unsafe { opus_decoder_destroy(dec) };
    Ok(out.split_off(pre_skip.min(out.len())))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    #[test]
    fn plays_from_the_middle() {
        // Ten seconds of quiet, then ten of tone.
        let x: Vec<f32> = (0..320_000).map(|i| if i < 160_000 { 0.0 } else { (i as f32 * 0.08).sin() * 0.4 }).collect();
        let file = super::encode(&x).unwrap();
        let y = super::decode_part(Cursor::new(&file), 240_000, 32_000).unwrap();
        assert!((32_000..34_000).contains(&y.len()), "{}", y.len());
        assert!(crate::audio::peak(&y[8_000..]) > 0.3);
    }

    #[test]
    fn round_trip() {
        let x: Vec<f32> = (0..16_000).map(|i| (i as f32 * 0.08).sin() * 0.4).collect();
        let y = super::decode(Cursor::new(super::encode(&x).unwrap())).unwrap();
        assert_eq!(y.len(), x.len());
        let peak = crate::audio::peak(&y[8_000..12_000]);
        assert!((0.3..0.5).contains(&peak), "{peak}");
        assert!(super::decode(Cursor::new(b"nope")).is_err());
    }

    #[test]
    fn encodes_small_valid_ogg() {
        let x: Vec<f32> = (0..32_000).map(|i| (i as f32 * 0.08).sin() * 0.4).collect();
        let b = super::encode(&x).unwrap();
        assert!(b.starts_with(b"OggS") && b.len() < 12_000, "{} bytes for 2 s", b.len());
        let mut r = ogg::PacketReader::new(std::io::Cursor::new(&b));
        let mut n = 0;
        let mut last = 0;
        while let Some(p) = r.read_packet().unwrap() {
            n += 1;
            last = p.absgp_page();
        }
        assert_eq!((n, last), (102, 96_000));
        assert!(super::encode(&[]).is_ok());
    }
}
