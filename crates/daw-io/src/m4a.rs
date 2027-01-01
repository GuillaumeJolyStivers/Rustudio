//! Fichier M4A : de l'AAC dans un conteneur MP4 (ISO/IEC 14496-12 et 14496-14).

use daw_core::tr;
use std::io::{self, Seek, SeekFrom, Write};

/// Trames par morceau : environ une demi-seconde, pour les lecteurs qui avancent par bloc.
const CHUNK_PACKETS: usize = 24;
const FRAME: u32 = 1_024;
/// Place de la longueur des données : après `ftyp` et l'en-tête de `mdat`.
const FTYP: &[u8] = b"\0\0\0\x18ftypM4A \0\0\0\0M4A isom";

pub(crate) struct M4aWriter<W> {
    sink: W,
    sample_rate: u32,
    /// AudioSpecificConfig du flux.
    config: Vec<u8>,
    /// Longueur de chaque trame.
    sizes: Vec<u32>,
    chunks: Vec<u32>,
    at: u64,
}

fn too_long() -> io::Error {
    io::Error::other(tr!("fichier M4A trop long", "M4A file too long"))
}

/// Une boîte : longueur, nom, contenu.
fn boxed(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let length: usize = parts.iter().map(|part| part.len()).sum();
    let mut out = Vec::with_capacity(length + 8);
    out.extend(((length + 8) as u32).to_be_bytes());
    out.extend(name);
    parts.iter().for_each(|part| out.extend(*part));
    out
}

fn numbers(values: impl IntoIterator<Item = u32>) -> Vec<u8> {
    values.into_iter().flat_map(u32::to_be_bytes).collect()
}

/// Descripteur MPEG-4, d'au plus 127 octets.
fn descriptor(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag, content.len() as u8];
    out.extend(content);
    out
}

impl<W: Write + Seek> M4aWriter<W> {
    pub fn new(mut sink: W, sample_rate: u32, config: Vec<u8>) -> io::Result<Self> {
        sink.write_all(FTYP)?;
        // Longueur sur 64 bits, écrite à la fin.
        sink.write_all(b"\0\0\0\x01mdat\0\0\0\0\0\0\0\0")?;
        Ok(Self {
            sink,
            sample_rate,
            config,
            sizes: Vec::new(),
            chunks: Vec::new(),
            at: FTYP.len() as u64 + 16,
        })
    }

    pub fn write(&mut self, packet: &[u8]) -> io::Result<()> {
        if self.sizes.len().is_multiple_of(CHUNK_PACKETS) {
            let at = u32::try_from(self.at).map_err(|_| too_long())?;
            self.chunks.push(at);
        }
        self.sink.write_all(packet)?;
        self.sizes.push(packet.len() as u32);
        self.at += packet.len() as u64;
        Ok(())
    }

    /// `frames` : longueur du son ; `priming` : échantillons à jeter au début.
    pub fn finish(mut self, frames: u64, priming: u32) -> io::Result<()> {
        let frames = u32::try_from(frames).map_err(|_| too_long())?;
        let index = self.index(frames, priming);
        self.sink.write_all(&index)?;
        self.sink.seek(SeekFrom::Start(FTYP.len() as u64 + 8))?;
        let length = self.at - FTYP.len() as u64;
        self.sink.write_all(&length.to_be_bytes())?;
        self.sink.flush()
    }

    fn index(&self, frames: u32, priming: u32) -> Vec<u8> {
        let rate = self.sample_rate;
        let count = self.sizes.len() as u32;
        // Matrice sans transformation.
        let matrix = numbers([0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000]);
        let mvhd = boxed(
            b"mvhd",
            &[
                &numbers([0, 0, 0, rate, frames, 0x1_0000]),
                &[1, 0],
                &[0; 10],
                &matrix,
                &[0; 24],
                &numbers([2]),
            ],
        );
        let tkhd = boxed(
            b"tkhd",
            &[
                &numbers([7, 0, 0, 1, 0, frames, 0, 0]),
                &[0, 0, 0, 0, 1, 0, 0, 0],
                &matrix,
                &numbers([0, 0]),
            ],
        );
        let elst = boxed(b"elst", &[&numbers([0, 1, frames, priming, 0x1_0000])]);
        let mdhd = boxed(
            b"mdhd",
            // Langue indéterminée.
            &[&numbers([0, 0, 0, rate, count * FRAME, 0x55C4_0000])],
        );
        let hdlr = boxed(
            b"hdlr",
            &[&numbers([0, 0]), b"soun", &[0; 12], b"Rustudio\0"],
        );
        let url = boxed(b"url ", &[&numbers([1])]);
        let dinf = boxed(b"dinf", &[&boxed(b"dref", &[&numbers([0, 1]), &url])]);
        let stbl = boxed(
            b"stbl",
            &[
                &boxed(b"stsd", &[&numbers([0, 1]), &self.description()]),
                &boxed(b"stts", &[&numbers([0, 1, count, FRAME])]),
                &boxed(b"stsc", &[&self.chunk_lengths()]),
                &boxed(
                    b"stsz",
                    &[
                        &numbers([0, 0, count]),
                        &numbers(self.sizes.iter().copied()),
                    ],
                ),
                &boxed(
                    b"stco",
                    &[
                        &numbers([0, self.chunks.len() as u32]),
                        &numbers(self.chunks.iter().copied()),
                    ],
                ),
            ],
        );
        let smhd = boxed(b"smhd", &[&[0; 8]]);
        let minf = boxed(b"minf", &[&smhd, &dinf, &stbl]);
        let mdia = boxed(b"mdia", &[&mdhd, &hdlr, &minf]);
        let edts = boxed(b"edts", &[&elst]);
        let trak = boxed(b"trak", &[&tkhd, &edts, &mdia]);
        boxed(b"moov", &[&mvhd, &trak])
    }

    fn description(&self) -> Vec<u8> {
        let bytes: u64 = self.sizes.iter().map(|size| u64::from(*size)).sum();
        let seconds = self.sizes.len() as f64 * f64::from(FRAME) / f64::from(self.sample_rate);
        let average = (bytes as f64 * 8.0 / seconds.max(1.0e-3)) as u32;
        let largest = self.sizes.iter().copied().max().unwrap_or(0);
        let peak = (u64::from(largest) * 8 * u64::from(self.sample_rate) / u64::from(FRAME)) as u32;
        // AAC, flux audio, puis la place d'une trame sur 24 bits.
        let mut decoder = vec![0x40, 0x15];
        decoder.extend(&largest.to_be_bytes()[1..]);
        decoder.extend(numbers([peak, average]));
        decoder.extend(descriptor(5, &self.config));
        let mut stream = vec![0, 1, 0];
        stream.extend(descriptor(4, &decoder));
        stream.extend(descriptor(6, &[2]));
        let esds = boxed(b"esds", &[&numbers([0]), &descriptor(3, &stream)]);
        boxed(
            b"mp4a",
            &[
                &[0, 0, 0, 0, 0, 0, 0, 1],
                &[0; 8],
                // Deux canaux, 16 bits.
                &[0, 2, 0, 16, 0, 0, 0, 0],
                &numbers([self.sample_rate << 16]),
                &esds,
            ],
        )
    }

    /// Tous les morceaux ont la même longueur, sauf peut-être le dernier.
    fn chunk_lengths(&self) -> Vec<u8> {
        let last = (self.sizes.len() % CHUNK_PACKETS) as u32;
        let chunks = self.chunks.len() as u32;
        let full = CHUNK_PACKETS as u32;
        match (last, chunks) {
            (0, _) => numbers([0, 1, 1, full, 1]),
            (_, 1) => numbers([0, 1, 1, last, 1]),
            _ => numbers([0, 2, 1, full, 1, chunks, last, 1]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Contenu de la boîte au bout de ce chemin.
    fn find<'a>(mut data: &'a [u8], path: &[&[u8; 4]]) -> &'a [u8] {
        for name in path {
            loop {
                let short = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
                let (head, length) = match short {
                    1 => (
                        16,
                        u64::from_be_bytes(data[8..16].try_into().unwrap()) as usize,
                    ),
                    length => (8, length),
                };
                if data[4..8] == name[..] {
                    data = &data[head..length];
                    break;
                }
                data = &data[length..];
            }
        }
        data
    }

    #[test]
    fn the_index_points_to_every_packet() {
        for count in [1, 24, 25, 60] {
            let mut file = Cursor::new(Vec::new());
            let mut writer = M4aWriter::new(&mut file, 44_100, vec![0x12, 0x10]).unwrap();
            for index in 0..count {
                writer.write(&vec![index as u8; index + 1]).unwrap();
            }
            writer.finish(count as u64 * 1_000, 1_024).unwrap();
            let file = file.into_inner();
            let table = |name| {
                let content = find(&file, &[b"moov", b"trak", b"mdia", b"minf", b"stbl", name]);
                let words = content.chunks(4);
                let words = words.map(|word| u32::from_be_bytes(word.try_into().unwrap()));
                words.collect::<Vec<_>>()
            };
            let (sizes, chunks, lengths) = (table(b"stsz"), table(b"stco"), table(b"stsc"));
            assert_eq!(sizes[2] as usize, count);
            let mut packet = 0;
            for (chunk, offset) in chunks[2..].iter().enumerate() {
                let mut rules = lengths[2..].chunks(3);
                let rule = rules.rfind(|rule| rule[0] as usize <= chunk + 1).unwrap();
                let mut at = *offset as usize;
                for _ in 0..rule[1] {
                    let size = sizes[3 + packet] as usize;
                    assert_eq!(file[at..at + size], vec![packet as u8; packet + 1]);
                    at += size;
                    packet += 1;
                }
            }
            assert_eq!(packet, count);
            assert_eq!(find(&file, &[b"mdat"]).len(), count * (count + 1) / 2);
        }
    }
}
