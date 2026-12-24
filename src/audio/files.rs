//! Reads audio files to 16 kHz mono: Murmur's own Opus recordings, and anything you drop in to transcribe.

use std::path::Path;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error;
use symphonia::core::formats::{probe::Hint, TrackType};
use symphonia::core::io::MediaSourceStream;

pub const EXTENSIONS: [&str; 9] = ["wav", "mp3", "m4a", "mp4", "mov", "aac", "flac", "ogg", "opus"];

/// For playing: fifteen minutes from `seconds`, so an hour-long meeting never fills the memory.
pub fn read_part(path: &Path, seconds: usize) -> Result<Vec<f32>, String> {
    let rate = super::RATE as usize;
    if path.extension().is_some_and(|e| e == "opus") {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        return super::opus::decode_part(std::io::BufReader::new(file), seconds * rate, 900 * rate);
    }
    let mut all = read(path)?;
    all.drain(..(seconds * rate).min(all.len()));
    all.truncate(900 * rate);
    Ok(all)
}

pub fn read(path: &Path) -> Result<Vec<f32>, String> {
    let head = {
        use std::io::Read;
        let mut b = Vec::new();
        std::fs::File::open(path).and_then(|f| f.take(64).read_to_end(&mut b)).map_err(|e| format!("Couldn't open {}: {e}", path.display()))?;
        b
    };
    if head.windows(8).any(|w| w == b"OpusHead") {
        return super::opus::decode(std::io::BufReader::new(std::fs::File::open(path).map_err(|e| e.to_string())?));
    }
    let bad = |e: Error| format!("Couldn't read {}: {e}", path.file_name().unwrap_or_default().to_string_lossy());
    let source = MediaSourceStream::new(Box::new(std::fs::File::open(path).map_err(|e| e.to_string())?), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe().probe(&hint, source, Default::default(), Default::default()).map_err(bad)?;
    let track = format.default_track(TrackType::Audio).ok_or("That file has no audio.")?;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("That file's audio format isn't supported.")?;
    let mut decoder = symphonia::default::get_codecs().make_audio_decoder(params, &AudioDecoderOptions::default()).map_err(bad)?;
    let id = track.id;
    let (mut mono, mut rate, mut buf) = (Vec::new(), super::RATE, Vec::<f32>::new());
    while let Ok(Some(packet)) = format.next_packet() {
        if packet.track_id != id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(d) => {
                rate = d.spec().rate();
                let channels = d.spec().channels().count().max(1);
                d.copy_to_vec_interleaved(&mut buf);
                mono.extend(buf.chunks_exact(channels).map(|c| c.iter().sum::<f32>() / channels as f32));
            }
            Err(Error::IoError(_) | Error::DecodeError(_)) => {} // skip a damaged packet
            Err(e) => return Err(bad(e)),
        }
    }
    Ok(super::resample(&mono, rate))
}
