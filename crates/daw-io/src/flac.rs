//! Écriture de fichiers FLAC stéréo : prédicteurs fixes et codage de Rice. Un peu
//! moins compact que l'encodeur de référence, mais relu à l'identique partout.

use std::io::{self, Seek, SeekFrom, Write};

const BLOCK_FRAMES: usize = 4_096;
const MAX_ORDER: usize = 4;
const MAX_PARTITION_ORDER: u32 = 6;
/// Place du contenu de STREAMINFO dans le fichier.
const INFO_START: u64 = 8;

pub(crate) struct FlacWriter<W: Write + Seek> {
    file: W,
    sample_rate: u32,
    bits: u32,
    /// Gauche et droite du bloc en cours.
    block: [Vec<i64>; 2],
    blocks: u64,
    frames: u64,
}

impl<W: Write + Seek> FlacWriter<W> {
    /// `bits` : 16 ou 24.
    pub fn new(mut file: W, sample_rate: u32, bits: u32) -> io::Result<Self> {
        file.write_all(b"fLaC")?;
        // Dernier bloc de métadonnées, de type STREAMINFO, 34 octets.
        file.write_all(&[0x80, 0, 0, 34])?;
        file.write_all(&info(sample_rate, bits, 0))?;
        Ok(Self {
            file,
            sample_rate,
            bits,
            block: [Vec::new(), Vec::new()],
            blocks: 0,
            frames: 0,
        })
    }

    pub fn push(&mut self, left: i32, right: i32) -> io::Result<()> {
        self.block[0].push(left.into());
        self.block[1].push(right.into());
        if self.block[0].len() == BLOCK_FRAMES {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        let bytes = self.encode_block();
        self.file.write_all(&bytes)?;
        self.frames += self.block[0].len() as u64;
        self.blocks += 1;
        self.block.iter_mut().for_each(Vec::clear);
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        if !self.block[0].is_empty() {
            self.flush()?;
        }
        self.file.seek(SeekFrom::Start(INFO_START))?;
        let info = info(self.sample_rate, self.bits, self.frames);
        self.file.write_all(&info)?;
        self.file.flush()
    }

    fn encode_block(&self) -> Vec<u8> {
        let [left, right] = &self.block;
        let count = left.len();
        let pairs = || left.iter().zip(right);
        let side: Vec<i64> = pairs().map(|(left, right)| left - right).collect();
        let middle: Vec<i64> = pairs().map(|(left, right)| (left + right) >> 1).collect();
        let bits = self.bits;
        let left = Subframe::best(left, bits);
        let right = Subframe::best(right, bits);
        let side = Subframe::best(&side, bits + 1);
        let middle = Subframe::best(&middle, bits);
        // Code de la norme, et ce qui est écrit dans l'ordre.
        let choices = [
            (0b0001, [&left, &right]),
            (0b1000, [&left, &side]),
            (0b1001, [&side, &right]),
            (0b1010, [&middle, &side]),
        ];
        let size = |(_, pair): &(u64, [&Subframe; 2])| pair[0].size + pair[1].size;
        let mut best = &choices[0];
        for choice in &choices[1..] {
            if size(choice) < size(best) {
                best = choice;
            }
        }
        let (assignment, subframes) = best;

        let mut out = BitWriter::default();
        out.write(0b1111_1111_1111_1000, 16);
        out.write(
            if count == BLOCK_FRAMES {
                0b1100
            } else {
                0b0111
            },
            4,
        );
        out.write(rate_code(self.sample_rate), 4);
        out.write(*assignment, 4);
        out.write(if bits == 16 { 0b100 } else { 0b110 }, 3);
        out.write(0, 1);
        out.write_number(self.blocks);
        if count != BLOCK_FRAMES {
            out.write(count as u64 - 1, 16);
        }
        let check = crc(&out.bytes, 8, 0x07);
        out.write(check, 8);
        for subframe in subframes {
            subframe.write(&mut out);
        }
        out.align();
        let check = crc(&out.bytes, 16, 0x8005);
        out.write(check, 16);
        out.bytes
    }
}

/// Contenu de STREAMINFO. Les tailles de trame et l'empreinte MD5 sont facultatives.
fn info(sample_rate: u32, bits: u32, frames: u64) -> Vec<u8> {
    let mut out = BitWriter::default();
    out.write(BLOCK_FRAMES as u64, 16);
    out.write(BLOCK_FRAMES as u64, 16);
    out.write(0, 48);
    out.write(sample_rate.into(), 20);
    out.write(2 - 1, 3);
    out.write(u64::from(bits) - 1, 5);
    // 0 : inconnu, pour un fichier de plus de 2^36 échantillons.
    out.write(if frames >> 36 == 0 { frames } else { 0 }, 36);
    out.bytes.resize(34, 0);
    out.bytes
}

fn rate_code(sample_rate: u32) -> u64 {
    match sample_rate {
        88_200 => 1,
        176_400 => 2,
        192_000 => 3,
        8_000 => 4,
        16_000 => 5,
        22_050 => 6,
        24_000 => 7,
        32_000 => 8,
        44_100 => 9,
        48_000 => 10,
        96_000 => 11,
        // Donné par STREAMINFO.
        _ => 0,
    }
}

enum Coding {
    Constant,
    /// Prédiction par le polynôme passant par les derniers échantillons.
    Fixed {
        residual: Vec<i64>,
        partition_order: u32,
        /// Paramètre de Rice de chaque partition.
        rice: Vec<u32>,
    },
    Verbatim,
}

/// Un canal d'un bloc, sous sa forme la plus courte.
struct Subframe<'a> {
    samples: &'a [i64],
    bits: u32,
    coding: Coding,
    size: u64,
}

impl<'a> Subframe<'a> {
    fn best(samples: &'a [i64], bits: u32) -> Self {
        let frame = |coding, size| Self {
            samples,
            bits,
            coding,
            size,
        };
        if samples.iter().all(|sample| *sample == samples[0]) {
            return frame(Coding::Constant, 8 + u64::from(bits));
        }
        let mut best = frame(Coding::Verbatim, 8 + u64::from(bits) * samples.len() as u64);
        let mut order = 0;
        let mut residual = samples.to_vec();
        let mut smallest = u64::MAX;
        for next in 0..=MAX_ORDER.min(samples.len() - 1) {
            if next > 0 {
                residual = residual.windows(2).map(|pair| pair[1] - pair[0]).collect();
            }
            // Comparés sur la même partie du bloc.
            let shared = residual.iter().skip(MAX_ORDER - next);
            let sum = shared.map(|value| value.unsigned_abs()).sum();
            if sum < smallest {
                (smallest, order) = (sum, next);
            }
        }
        let mut residual = samples.to_vec();
        for _ in 0..order {
            residual = residual.windows(2).map(|pair| pair[1] - pair[0]).collect();
        }
        let header = 8 + 6 + u64::from(bits) * order as u64;
        for partition_order in 0..=MAX_PARTITION_ORDER {
            let count = samples.len() >> partition_order;
            if count << partition_order != samples.len() || count <= order {
                break;
            }
            let parts = partitions(&residual, count, order);
            let (rice, sizes): (Vec<u32>, Vec<u64>) = parts.map(best_rice).unzip();
            let size = header + sizes.iter().sum::<u64>();
            if size < best.size {
                best = frame(
                    Coding::Fixed {
                        residual: Vec::new(),
                        partition_order,
                        rice,
                    },
                    size,
                );
            }
        }
        if let Coding::Fixed { residual: kept, .. } = &mut best.coding {
            *kept = residual;
        }
        best
    }

    fn write(&self, out: &mut BitWriter) {
        let kind = match &self.coding {
            Coding::Constant => 0,
            Coding::Verbatim => 1,
            Coding::Fixed { residual, .. } => 8 + (self.samples.len() - residual.len()) as u64,
        };
        // Bit nul, nature, puis aucun bit de poids faible ignoré.
        out.write(kind << 1, 8);
        match &self.coding {
            Coding::Constant => out.write_signed(self.samples[0], self.bits),
            Coding::Verbatim => {
                for sample in self.samples {
                    out.write_signed(*sample, self.bits);
                }
            }
            Coding::Fixed {
                residual,
                partition_order,
                rice,
            } => {
                let order = self.samples.len() - residual.len();
                for sample in &self.samples[..order] {
                    out.write_signed(*sample, self.bits);
                }
                // Paramètres de Rice sur 5 bits.
                out.write(1, 2);
                out.write(u64::from(*partition_order), 4);
                let count = self.samples.len() >> partition_order;
                for (part, rice) in partitions(residual, count, order).zip(rice) {
                    out.write(u64::from(*rice), 5);
                    for value in part {
                        let value = zigzag(*value);
                        out.write_zeros(value >> rice);
                        out.write(1, 1);
                        out.write(value & ((1 << rice) - 1), *rice);
                    }
                }
            }
        }
    }
}

/// La première partition est plus courte : les `order` premiers échantillons du bloc
/// n'ont pas d'écart.
fn partitions(residual: &[i64], count: usize, order: usize) -> impl Iterator<Item = &[i64]> {
    let (first, rest) = residual.split_at(count - order);
    std::iter::once(first).chain(rest.chunks(count))
}

/// Meilleur paramètre, et taille de la partition codée avec lui.
fn best_rice(part: &[i64]) -> (u32, u64) {
    let sum: u64 = part.iter().map(|value| zigzag(*value)).sum();
    let mean = sum / part.len().max(1) as u64;
    let guess = mean.max(1).ilog2();
    let size = |rice: u32| {
        let values = part.iter().map(|value| zigzag(*value) >> rice);
        5 + values.sum::<u64>() + part.len() as u64 * u64::from(rice + 1)
    };
    // 31 est réservé.
    let tries = guess.saturating_sub(1)..=(guess + 1).min(30);
    let sizes = tries.map(|rice| (rice, size(rice)));
    sizes.min_by_key(|(_, size)| *size).unwrap_or((0, u64::MAX))
}

fn zigzag(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

/// Contrôle de redondance, poids fort en tête.
fn crc(bytes: &[u8], width: u32, polynomial: u32) -> u64 {
    let top = 1 << (width - 1);
    let mask = (top << 1) - 1;
    let value = bytes.iter().fold(0_u32, |mut value, byte| {
        value ^= u32::from(*byte) << (width - 8);
        for _ in 0..8 {
            let carry = value & top != 0;
            value = (value << 1) & mask;
            if carry {
                value ^= polynomial;
            }
        }
        value
    });
    value.into()
}

/// Bits rangés poids fort en tête.
#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    /// Bits en attente, moins de 8 entre deux écritures.
    pending: u64,
    held: u32,
}

impl BitWriter {
    /// Les `bits` bits de poids faible de `value`, 56 au plus.
    fn write(&mut self, value: u64, bits: u32) {
        self.pending = self.pending << bits | value & ((1 << bits) - 1);
        self.held += bits;
        while self.held >= 8 {
            self.held -= 8;
            self.bytes.push((self.pending >> self.held) as u8);
        }
        self.pending &= (1 << self.held) - 1;
    }

    fn write_signed(&mut self, value: i64, bits: u32) {
        self.write(value as u64, bits);
    }

    fn write_zeros(&mut self, mut count: u64) {
        while count > 0 {
            let now = count.min(32);
            self.write(0, now as u32);
            count -= now;
        }
    }

    fn align(&mut self) {
        if self.held > 0 {
            self.write(0, 8 - self.held);
        }
    }

    /// Entier de longueur variable, à la façon d'UTF-8, 36 bits au plus.
    fn write_number(&mut self, value: u64) {
        if value < 0x80 {
            self.write(value, 8);
            return;
        }
        let length = 64 - value.leading_zeros();
        // Octets suivants, de 6 bits chacun ; le premier porte le reste.
        let following = (1..=6)
            .find(|following| length <= 6 * following + (6 - following))
            .unwrap_or(6);
        let head = 0xff_u64 << (7 - following) & 0xff;
        self.write(head | value >> (6 * following), 8);
        for index in (0..following).rev() {
            self.write(0x80 | value >> (6 * index) & 0x3f, 8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_checks_follow_the_standard() {
        let number = |value| {
            let mut out = BitWriter::default();
            out.write_number(value);
            out.bytes
        };
        assert_eq!(number(0x7f), [0x7f]);
        for value in ['é', '€', '𝄞'] {
            let mut utf8 = [0; 4];
            let utf8 = value.encode_utf8(&mut utf8).as_bytes();
            assert_eq!(number(value as u64), utf8);
        }
        assert_eq!(number(1 << 30), [0xfc | 1, 0x80, 0x80, 0x80, 0x80, 0x80]);
        // Valeurs publiées pour CRC-8 et CRC-16/UMTS.
        assert_eq!(crc(b"123456789", 8, 0x07), 0xf4);
        assert_eq!(crc(b"123456789", 16, 0x8005), 0xfee8);
    }
}
