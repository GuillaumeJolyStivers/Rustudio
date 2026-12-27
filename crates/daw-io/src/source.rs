//! Sources lisibles à n'importe quelle position : un WAV utilisé tel quel, ou un
//! fichier temporaire qui contient l'audio décodé.

use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use daw_core::SampleSource;

/// Lit sans déplacer de curseur partagé : plusieurs threads peuvent lire à la fois.
fn read_exact_at(file: &File, mut bytes: &mut [u8], mut offset: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        #[cfg(windows)]
        let result = std::os::windows::fs::FileExt::seek_read(file, bytes, offset);
        #[cfg(unix)]
        let result = std::os::unix::fs::FileExt::read_at(file, bytes, offset);
        match result {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => {
                bytes = &mut bytes[count..];
                offset += count as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Encoding {
    Int16,
    Int24,
    Int32,
    Float32,
}

impl Encoding {
    fn bytes(self) -> usize {
        match self {
            Self::Int16 => 2,
            Self::Int24 => 3,
            Self::Int32 | Self::Float32 => 4,
        }
    }

    fn decode(self, bytes: &[u8]) -> f32 {
        match (self, bytes) {
            (Self::Int16, &[a, b]) => f32::from(i16::from_le_bytes([a, b])) / 32_768.0,
            (Self::Int24, &[a, b, c]) => {
                (i32::from_le_bytes([0, a, b, c]) >> 8) as f32 / 8_388_608.0
            }
            (Self::Int32, &[a, b, c, d]) => {
                (f64::from(i32::from_le_bytes([a, b, c, d])) / 2_147_483_648.0) as f32
            }
            (Self::Float32, &[a, b, c, d]) => f32::from_le_bytes([a, b, c, d]),
            _ => 0.0,
        }
    }
}

/// WAV non compressé, lu directement dans le fichier de l'utilisateur.
pub(crate) struct WavSource {
    file: File,
    encoding: Encoding,
    /// Position du premier échantillon dans le fichier.
    data: u64,
    /// Octets par échantillon, tous canaux compris.
    stride: usize,
    pub sample_rate: u32,
    pub frames: usize,
    /// Canaux conservés : un ou deux.
    pub channels: usize,
}

impl WavSource {
    /// `None` si ce n'est pas un WAV simple : il faut alors le décoder.
    pub fn open(path: &Path) -> io::Result<Option<Self>> {
        match Self::parse(File::open(path)?) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
            result => result,
        }
    }

    fn parse(file: File) -> io::Result<Option<Self>> {
        let size = file.metadata()?.len();
        let mut reader = BufReader::new(file);
        let mut riff = [0; 12];
        reader.read_exact(&mut riff)?;
        if &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
            return Ok(None);
        }
        let mut format = None;
        loop {
            let mut header = [0; 8];
            reader.read_exact(&mut header)?;
            let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
            let start = reader.stream_position()?;
            if &header[..4] == b"fmt " && length >= 16 {
                let mut bytes = vec![0; length.min(40) as usize];
                reader.read_exact(&mut bytes)?;
                format = Some(bytes);
            } else if &header[..4] == b"data" {
                let Some(bytes) = format else {
                    return Ok(None);
                };
                // Un enregistrement interrompu annonce une longueur fausse.
                let length = u64::from(length).min(size.saturating_sub(start));
                return Ok(Self::describe(reader.into_inner(), &bytes, start, length));
            }
            // Les blocs sont alignés sur deux octets.
            let next = start + u64::from(length) + u64::from(length % 2);
            reader.seek(SeekFrom::Start(next))?;
        }
    }

    fn describe(file: File, format: &[u8], data: u64, length: u64) -> Option<Self> {
        let short = |at: usize| Some(u16::from_le_bytes([*format.get(at)?, *format.get(at + 1)?]));
        let mut tag = short(0)?;
        if tag == 0xFFFE {
            // Format étendu : le vrai code commence le GUID.
            tag = short(24)?;
        }
        let channels = usize::from(short(2)?);
        let sample_rate = u32::from(short(4)?) | u32::from(short(6)?) << 16;
        let stride = usize::from(short(12)?);
        let bits = short(14)?;
        let encoding = match (tag, bits) {
            (1, 16) => Encoding::Int16,
            (1, 24) => Encoding::Int24,
            (1, 32) => Encoding::Int32,
            (3, 32) => Encoding::Float32,
            _ => return None,
        };
        if channels == 0 || sample_rate == 0 || stride != channels * encoding.bytes() {
            return None;
        }
        Some(Self {
            file,
            encoding,
            data,
            stride,
            sample_rate,
            frames: usize::try_from(length / stride as u64).ok()?,
            channels: channels.min(2),
        })
    }
}

impl SampleSource for WavSource {
    fn read(&self, frame: u64, samples: &mut [f32]) -> io::Result<()> {
        let frames = samples.len() / self.channels;
        let mut bytes = vec![0; frames * self.stride];
        let offset = self.data + frame * self.stride as u64;
        read_exact_at(&self.file, &mut bytes, offset)?;
        let width = self.encoding.bytes();
        let decoded = bytes.chunks_exact(self.stride).flat_map(|frame| {
            frame
                .chunks_exact(width)
                .take(self.channels)
                .map(|sample| self.encoding.decode(sample))
        });
        for (target, sample) in samples.iter_mut().zip(decoded) {
            *target = sample;
        }
        Ok(())
    }
}

/// Audio décodé, au taux du moteur, dans un fichier que le système supprime dès
/// qu'il n'est plus ouvert, même après un plantage.
struct CacheSource {
    file: File,
    channels: usize,
}

pub(crate) struct CacheWriter(BufWriter<File>);

impl CacheWriter {
    pub fn create() -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let folder = cache_folder();
        std::fs::create_dir_all(&folder)?;
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("rustudio-{}-{number}.cache", std::process::id());
        let path = folder.join(name);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(true);
        #[cfg(windows)]
        {
            const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
            std::os::windows::fs::OpenOptionsExt::custom_flags(
                &mut options,
                FILE_FLAG_DELETE_ON_CLOSE,
            );
        }
        let file = options.open(&path)?;
        // Sous Unix, un fichier effacé reste lisible tant qu'il est ouvert.
        #[cfg(unix)]
        std::fs::remove_file(&path)?;
        Ok(Self(BufWriter::with_capacity(1 << 20, file)))
    }

    /// Ajoute des canaux de même longueur, entrelacés.
    pub fn write(&mut self, channels: &[&[f32]]) -> io::Result<()> {
        for frame in 0..channels.first().map_or(0, |channel| channel.len()) {
            for channel in channels {
                self.0.write_all(&channel[frame].to_le_bytes())?;
            }
        }
        Ok(())
    }

    /// `channels` : nombre de canaux entrelacés.
    pub fn finish(self, channels: usize) -> io::Result<impl SampleSource + use<>> {
        let file = self.0.into_inner().map_err(|error| error.into_error())?;
        Ok(CacheSource { file, channels })
    }
}

impl SampleSource for CacheSource {
    fn read(&self, frame: u64, samples: &mut [f32]) -> io::Result<()> {
        let mut bytes = vec![0; samples.len() * 4];
        let offset = frame * self.channels as u64 * 4;
        read_exact_at(&self.file, &mut bytes, offset)?;
        for (target, sample) in samples.iter_mut().zip(bytes.as_chunks::<4>().0) {
            *target = Encoding::Float32.decode(sample);
        }
        Ok(())
    }
}

/// Sous Linux, `/tmp` est souvent en mémoire vive : on l'évite.
fn cache_folder() -> PathBuf {
    let variable = |name| std::env::var_os(name).map(PathBuf::from);
    let folder = if cfg!(windows) {
        None
    } else if cfg!(target_os = "macos") {
        variable("HOME").map(|home| home.join("Library/Caches"))
    } else {
        variable("XDG_CACHE_HOME").or_else(|| variable("HOME").map(|home| home.join(".cache")))
    };
    folder.map_or_else(std::env::temp_dir, |folder| folder.join("rustudio"))
}
