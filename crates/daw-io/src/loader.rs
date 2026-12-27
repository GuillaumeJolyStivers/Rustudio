//! Décodage complet d'un fichier en mémoire. Bloquant et gourmand en
//! allocations : à appeler depuis un thread de travail, jamais depuis l'audio.

use std::fmt;
use std::fs::File;
use std::io::ErrorKind as IoErrorKind;
use std::path::Path;

use daw_core::AudioClip;
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::audioadapter_buffers::owned::SequentialOwned;
use rubato::{Fft, FixedSync, Resampler};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

const RESAMPLER_CHUNK: usize = 1024;

#[derive(Debug)]
pub enum LoadError {
    Open(std::io::Error),
    Decode(SymphoniaError),
    NoAudio,
    /// Le taux d'échantillonnage change en cours de fichier.
    VariableRate,
    Resample(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open(error) => write!(f, "ouverture impossible : {error}"),
            Self::Decode(error) => write!(f, "décodage impossible : {error}"),
            Self::NoAudio => f.write_str("le fichier ne contient aucun audio exploitable"),
            Self::VariableRate => {
                f.write_str("le taux d'échantillonnage change en cours de fichier")
            }
            Self::Resample(error) => write!(f, "rééchantillonnage impossible : {error}"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<SymphoniaError> for LoadError {
    fn from(error: SymphoniaError) -> Self {
        Self::Decode(error)
    }
}

struct Decoded {
    /// Un ou deux canaux de même longueur.
    channels: Vec<Vec<f32>>,
    sample_rate: u32,
}

/// Décode `path` et le convertit au taux du moteur.
///
/// Au-delà de deux canaux, seuls les deux premiers (avant gauche et avant droit)
/// sont conservés.
pub fn load_clip(path: &Path, target_rate: u32) -> Result<AudioClip, LoadError> {
    let decoded = decode(path)?;
    let mut channels = if decoded.sample_rate == target_rate {
        decoded.channels
    } else {
        resample(&decoded, target_rate)?
    }
    .into_iter();
    match (channels.next(), channels.next()) {
        (Some(left), Some(right)) => Ok(AudioClip::stereo(left, right)),
        (Some(mono), None) => Ok(AudioClip::mono(mono)),
        _ => Err(LoadError::NoAudio),
    }
}

fn decode(path: &Path) -> Result<Decoded, LoadError> {
    let file = File::open(path).map_err(LoadError::Open)?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }

    let mut format = symphonia::default::get_probe().probe(
        &hint,
        stream,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or(LoadError::NoAudio)?;
    let track_id = track.id;
    let parameters = track
        .codec_params
        .as_ref()
        .and_then(|parameters| parameters.audio())
        .ok_or(LoadError::NoAudio)?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(parameters, &AudioDecoderOptions::default())?;

    let mut channels: Vec<Vec<f32>> = Vec::new();
    let mut sample_rate = 0;
    let mut planes: Vec<Vec<f32>> = Vec::new();

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            // Fichier tronqué : on garde ce qui a été décodé.
            Err(SymphoniaError::IoError(error)) if error.kind() == IoErrorKind::UnexpectedEof => {
                break;
            }
            Err(error) => return Err(error.into()),
        };
        if packet.track_id != track_id {
            continue;
        }
        let buffer = match decoder.decode(&packet) {
            Ok(buffer) => buffer,
            // Paquet corrompu : le suivant peut être sain.
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        if buffer.frames() == 0 {
            continue;
        }

        buffer.copy_to_vecs_planar(&mut planes);
        let Some(first) = planes.first() else {
            continue;
        };
        if channels.is_empty() {
            sample_rate = buffer.spec().rate();
            channels = vec![Vec::new(); planes.len().min(2)];
        } else if sample_rate != buffer.spec().rate() {
            return Err(LoadError::VariableRate);
        }
        for (index, channel) in channels.iter_mut().enumerate() {
            // Un MP3 peut contenir des trames mono dans un flux stéréo.
            channel.extend_from_slice(planes.get(index).unwrap_or(first));
        }
    }

    if channels.is_empty() || sample_rate == 0 {
        return Err(LoadError::NoAudio);
    }
    Ok(Decoded {
        channels,
        sample_rate,
    })
}

fn resample(decoded: &Decoded, target_rate: u32) -> Result<Vec<Vec<f32>>, LoadError> {
    fn failed(error: impl fmt::Display) -> LoadError {
        LoadError::Resample(error.to_string())
    }

    let channel_count = decoded.channels.len();
    let frames = decoded.channels[0].len();
    let mut resampler = Fft::<f32>::new(
        decoded.sample_rate as usize,
        target_rate as usize,
        RESAMPLER_CHUNK,
        channel_count,
        FixedSync::Input,
    )
    .map_err(failed)?;

    let capacity = resampler.process_all_needed_output_len(frames);
    let input =
        SequentialSliceOfVecs::new(&decoded.channels, channel_count, frames).map_err(failed)?;
    let mut output = SequentialOwned::new(0.0_f32, channel_count, capacity);
    // Compense aussi le retard du filtre : l'attaque du son reste à sa place.
    let (_, written) = resampler
        .process_all_into_buffer(&input, &mut output, frames, None)
        .map_err(failed)?;

    Ok(output
        .take_data()
        .chunks_exact(capacity)
        .map(|channel| channel[..written].to_vec())
        .collect())
}
