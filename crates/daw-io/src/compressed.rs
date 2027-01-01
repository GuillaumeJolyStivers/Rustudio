//! Fichiers compressés avec perte. Chacun est décodé après coup : un encodeur déplace les
//! crêtes, et seul le son rendu compte.

use daw_core::tr;
use std::fmt::Display;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Seek, SeekFrom, Write};
use std::num::{NonZeroU8, NonZeroU32};
use std::path::{Path, PathBuf};

use daw_core::TruePeakMeter;
use mp3lame_encoder::{Bitrate, DualPcm, FlushGap, Mode, Quality, max_required_buffer_size};
use opus_pure::ogg::{OggOpusWriter, OpusHead};
use opus_pure::{Application, OpusDecoder, OpusEncoder};
use rusty_aac::{AacDecoder, AacEncoder, AacEncoderConfig, audio_specific_config_bytes};
use vorbis_rs::{
    VorbisBitrateManagementStrategy, VorbisDecoder, VorbisEncoder, VorbisEncoderBuilder,
};

use crate::loader::decode;
use crate::m4a::M4aWriter;

const OPUS_RATE: u32 = 48_000;
/// 20 ms.
const OPUS_FRAME: usize = 960;
/// Place que LAME demande pour vider ses tampons.
const MP3_FLUSH: usize = 7_200;

/// Reçoit le son et en fait un fichier.
pub(crate) trait Compressor {
    fn write(&mut self, left: &[f32], right: &[f32]) -> io::Result<()>;
    /// Termine le fichier. Renvoie la crête vraie du son une fois décodé.
    fn finish(self: Box<Self>) -> io::Result<f32>;
}

fn failed(error: impl Display) -> io::Error {
    io::Error::other(error.to_string())
}

fn create(path: &Path) -> io::Result<BufWriter<File>> {
    Ok(BufWriter::new(File::create(path)?))
}

/// Taux que tous ces formats, et leurs lecteurs, acceptent.
pub(crate) fn usual_rate(sample_rate: u32) -> u32 {
    match sample_rate {
        32_000 | 44_100 | 48_000 => sample_rate,
        rate if rate.is_multiple_of(44_100) => 44_100,
        _ => 48_000,
    }
}

pub(crate) struct Mp3 {
    encoder: mp3lame_encoder::Encoder,
    file: BufWriter<File>,
    path: PathBuf,
    ready: Vec<u8>,
}

impl Mp3 {
    pub fn new(path: &Path, sample_rate: u32, kbps: u32) -> io::Result<Self> {
        let bitrate = match kbps {
            0..=96 => Bitrate::Kbps96,
            97..=128 => Bitrate::Kbps128,
            129..=160 => Bitrate::Kbps160,
            161..=192 => Bitrate::Kbps192,
            193..=256 => Bitrate::Kbps256,
            _ => Bitrate::Kbps320,
        };
        let build = || {
            mp3lame_encoder::Builder::new()
                .ok_or(mp3lame_encoder::BuildError::NoMem)?
                .with_sample_rate(sample_rate)?
                .with_num_channels(2)?
                .with_brate(bitrate)?
                .with_mode(Mode::JointStereo)?
                .with_quality(Quality::NearBest)?
                // Donne la longueur exacte aux lecteurs.
                .with_to_write_vbr_tag(true)?
                .build()
        };
        Ok(Self {
            encoder: build().map_err(failed)?,
            file: create(path)?,
            path: path.to_owned(),
            ready: Vec::new(),
        })
    }
}

impl Compressor for Mp3 {
    fn write(&mut self, left: &[f32], right: &[f32]) -> io::Result<()> {
        self.ready.clear();
        self.ready.reserve(max_required_buffer_size(left.len()));
        self.encoder
            .encode_to_vec(DualPcm { left, right }, &mut self.ready)
            .map_err(failed)?;
        self.file.write_all(&self.ready)
    }

    fn finish(mut self: Box<Self>) -> io::Result<f32> {
        self.ready.clear();
        self.ready.reserve(MP3_FLUSH);
        self.encoder
            // L'autre vidange de LAME garderait pour elle les derniers sons.
            .flush_to_vec::<FlushGap>(&mut self.ready)
            .map_err(failed)?;
        self.file.write_all(&self.ready)?;
        // La première trame attendait ces informations.
        self.ready.clear();
        self.ready.reserve(self.encoder.lame_tag_size());
        if self
            .encoder
            .lame_tag_encode_to_vec(&mut self.ready)
            .is_some()
        {
            self.file.seek(SeekFrom::Start(0))?;
            self.file.write_all(&self.ready)?;
        }
        self.file.flush()?;
        let mut meter = TruePeakMeter::default();
        decode(&self.path, |channels, _| {
            if let (Some(left), Some(right)) = (channels.first(), channels.last()) {
                meter.push(left, right);
            }
            Ok(())
        })
        .map_err(failed)?;
        Ok(meter.finish())
    }
}

pub(crate) struct Vorbis {
    encoder: VorbisEncoder<BufWriter<File>>,
    path: PathBuf,
}

impl Vorbis {
    pub fn new(path: &Path, sample_rate: u32, kbps: u32) -> io::Result<Self> {
        let (Some(rate), Some(target_bitrate)) =
            (NonZeroU32::new(sample_rate), NonZeroU32::new(kbps * 1_000))
        else {
            return Err(failed(tr!(
                "taux ou débit nul",
                "sample rate or bitrate is zero"
            )));
        };
        let stereo = NonZeroU8::MIN.saturating_add(1);
        let encoder = VorbisEncoderBuilder::new_with_serial(rate, stereo, create(path)?, 1)
            .bitrate_management_strategy(VorbisBitrateManagementStrategy::Vbr { target_bitrate })
            .build()
            .map_err(failed)?;
        Ok(Self {
            encoder,
            path: path.to_owned(),
        })
    }
}

impl Compressor for Vorbis {
    fn write(&mut self, left: &[f32], right: &[f32]) -> io::Result<()> {
        if left.is_empty() {
            // Un bloc vide voudrait dire la fin.
            return Ok(());
        }
        let block = [left, right];
        self.encoder.encode_audio_block(block).map_err(failed)
    }

    fn finish(self: Box<Self>) -> io::Result<f32> {
        self.encoder.finish().map_err(failed)?.flush()?;
        let file = BufReader::new(File::open(&self.path)?);
        let mut decoder = VorbisDecoder::<BufReader<File>>::new(file).map_err(failed)?;
        let mut meter = TruePeakMeter::default();
        while let Some(block) = decoder.decode_audio_block().map_err(failed)? {
            if let [left, right] = block.samples() {
                meter.push(left, right);
            }
        }
        Ok(meter.finish())
    }
}

pub(crate) struct Opus {
    encoder: OpusEncoder,
    /// Rejoue chaque paquet.
    decoder: OpusDecoder,
    writer: OggOpusWriter<BufWriter<File>>,
    /// Échantillons entrelacés, moins d'une trame après chaque écriture.
    pending: Vec<f32>,
    packet: Vec<u8>,
    decoded: Vec<f32>,
    frames: usize,
    written: usize,
    meter: TruePeakMeter,
}

impl Opus {
    pub fn new(path: &Path, kbps: u32) -> io::Result<Self> {
        let mut encoder =
            OpusEncoder::new(OPUS_RATE as i32, 2, Application::Audio).map_err(failed)?;
        encoder.bitrate_bps = kbps as i32 * 1_000;
        let head = OpusHead::for_encoder(&encoder, OPUS_RATE);
        Ok(Self {
            decoder: OpusDecoder::new(OPUS_RATE as i32, 2).map_err(failed)?,
            writer: OggOpusWriter::new(create(path)?, head).map_err(failed)?,
            encoder,
            pending: Vec::new(),
            packet: vec![0; opus_pure::MAX_PACKET_BYTES],
            decoded: vec![0.0; 2 * OPUS_FRAME],
            frames: 0,
            written: 0,
            meter: TruePeakMeter::default(),
        })
    }

    /// Encode une trame, dont `kept` échantillons comptent.
    fn encode(&mut self, start: usize, kept: usize) -> io::Result<()> {
        let frame = &self.pending[start..start + 2 * OPUS_FRAME];
        let length = self
            .encoder
            .encode(frame, OPUS_FRAME, &mut self.packet)
            .map_err(failed)?;
        let packet = &self.packet[..length];
        self.writer
            .write_packet_with_duration(packet, kept as u32)
            .map_err(failed)?;
        self.written += kept;
        let count = self
            .decoder
            .decode(packet, OPUS_FRAME, &mut self.decoded)
            .map_err(failed)?;
        let sound = &self.decoded[..2 * count];
        let side = |rank| sound.iter().skip(rank).step_by(2).copied().collect();
        let (left, right): (Vec<f32>, Vec<f32>) = (side(0), side(1));
        self.meter.push(&left, &right);
        Ok(())
    }
}

impl Compressor for Opus {
    fn write(&mut self, left: &[f32], right: &[f32]) -> io::Result<()> {
        self.frames += left.len();
        let pairs = left.iter().zip(right);
        self.pending.extend(pairs.flat_map(|(l, r)| [*l, *r]));
        let mut start = 0;
        while self.pending.len() - start >= 2 * OPUS_FRAME {
            self.encode(start, OPUS_FRAME)?;
            start += 2 * OPUS_FRAME;
        }
        self.pending.drain(..start);
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> io::Result<f32> {
        // Du silence pousse dehors ce que l'encodeur retient.
        let total = self.frames + self.encoder.lookahead();
        while self.written < total {
            self.pending.resize(2 * OPUS_FRAME, 0.0);
            self.encode(0, OPUS_FRAME.min(total - self.written))?;
            self.pending.clear();
        }
        self.writer.finish().map_err(failed)?.flush()?;
        Ok(self.meter.finish())
    }
}

pub(crate) struct Aac {
    encoder: AacEncoder,
    /// Rejoue chaque paquet.
    decoder: AacDecoder,
    writer: M4aWriter<BufWriter<File>>,
    sample_rate: u32,
    frames: u64,
    meter: TruePeakMeter,
}

impl Aac {
    pub fn new(path: &Path, sample_rate: u32, kbps: u32) -> io::Result<Self> {
        let mut encoder = AacEncoder::new(AacEncoderConfig {
            bitrate_bps: kbps * 1_000,
            ..AacEncoderConfig::default()
        });
        encoder.set_streaming(true);
        let config = audio_specific_config_bytes(sample_rate, 2);
        Ok(Self {
            decoder: AacDecoder::with_config_bytes(&config).map_err(failed)?,
            writer: M4aWriter::new(create(path)?, sample_rate, config)?,
            encoder,
            sample_rate,
            frames: 0,
            meter: TruePeakMeter::default(),
        })
    }

    fn drain(&mut self) -> io::Result<()> {
        while let Ok(packet) = self.encoder.next_packet() {
            self.writer.write(&packet.data)?;
            let sound = self.decoder.decode(&packet.data, None).map_err(failed)?;
            let side = |rank| sound.samples.iter().skip(rank).step_by(2).copied();
            let (left, right): (Vec<f32>, Vec<f32>) = (side(0).collect(), side(1).collect());
            self.meter.push(&left, &right);
        }
        Ok(())
    }
}

impl Compressor for Aac {
    fn write(&mut self, left: &[f32], right: &[f32]) -> io::Result<()> {
        if left.is_empty() {
            return Ok(());
        }
        self.frames += left.len() as u64;
        self.encoder
            .push_pcm_planar(&[left, right], self.sample_rate)
            .map_err(failed)?;
        self.drain()
    }

    fn finish(mut self: Box<Self>) -> io::Result<f32> {
        self.encoder.finish();
        self.drain()?;
        self.writer
            .finish(self.frames, self.encoder.priming_samples())?;
        Ok(self.meter.finish())
    }
}
