// Dessine l'icône de Rustudio et l'écrit aux formats de chaque système.
//   node packaging/icone.mjs
import { mkdirSync, writeFileSync } from "node:fs";
import { deflateSync } from "node:zlib";
import { fileURLToPath } from "node:url";
import { join } from "node:path";

const folder = fileURLToPath(new URL("../crates/daw-ui/assets/", import.meta.url));

// Rectangles arrondis sur une grille de 256 : x, y, largeur, hauteur, rayon, couleur.
const SHAPES = [
  [12, 12, 232, 232, 50, 0x1e2530], // fond
  [44, 58, 104, 36, 10, 0x5aa9e6], // trois pistes
  [92, 110, 120, 36, 10, 0x4cc38a],
  [44, 162, 80, 36, 10, 0xf2a65a],
  [136, 162, 60, 36, 10, 0xf2a65a],
  [159, 40, 8, 176, 4, 0xff5a5f], // tête de lecture
];

/** Distance du point au bord du rectangle, négative à l'intérieur. */
function distance([x, y, width, height, radius], px, py) {
  const dx = Math.abs(px - x - width / 2) - width / 2 + radius;
  const dy = Math.abs(py - y - height / 2) - height / 2 + radius;
  return Math.hypot(Math.max(dx, 0), Math.max(dy, 0)) + Math.min(Math.max(dx, dy), 0) - radius;
}

/** Image RVBA de `size` pixels de côté. */
function draw(size) {
  const pixels = Buffer.alloc(size * size * 4);
  const scale = 256 / size;
  for (let row = 0; row < size; row++) {
    for (let column = 0; column < size; column++) {
      let color = [0, 0, 0];
      let alpha = 0;
      for (const shape of SHAPES) {
        const edge = distance(shape, (column + 0.5) * scale, (row + 0.5) * scale) / scale;
        const cover = Math.min(Math.max(0.5 - edge, 0), 1);
        const total = cover + alpha * (1 - cover);
        if (total > 0) {
          color = color.map((old, channel) => {
            const new_ = (shape[5] >> (16 - 8 * channel)) & 255;
            return (new_ * cover + old * alpha * (1 - cover)) / total;
          });
        }
        alpha = total;
      }
      pixels.set([...color, alpha * 255].map(Math.round), (row * size + column) * 4);
    }
  }
  return pixels;
}

function crc(bytes) {
  let value = ~0;
  for (const byte of bytes) {
    value ^= byte;
    for (let bit = 0; bit < 8; bit++) value = (value >>> 1) ^ (value & 1 ? 0xedb88320 : 0);
  }
  return ~value >>> 0;
}

function png(size) {
  const chunk = (name, data) => {
    const body = Buffer.concat([Buffer.from(name), data]);
    const out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length, 0);
    body.copy(out, 4);
    out.writeUInt32BE(crc(body), body.length + 4);
    return out;
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size, 0);
  header.writeUInt32BE(size, 4);
  header.set([8, 6], 8); // 8 bits, RVBA
  const pixels = draw(size);
  const rows = [];
  for (let row = 0; row < size; row++) {
    rows.push(Buffer.of(0), pixels.subarray(row * size * 4, (row + 1) * size * 4));
  }
  return Buffer.concat([
    Buffer.from("\x89PNG\r\n\x1a\n", "latin1"),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(Buffer.concat(rows), { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

function ico(sizes) {
  const images = sizes.map(png);
  const header = Buffer.alloc(6 + 16 * sizes.length);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(sizes.length, 4);
  let offset = header.length;
  images.forEach((image, index) => {
    const entry = 6 + 16 * index;
    header.set([sizes[index] % 256, sizes[index] % 256], entry); // 0 veut dire 256
    header.writeUInt16LE(1, entry + 4);
    header.writeUInt16LE(32, entry + 6);
    header.writeUInt32LE(image.length, entry + 8);
    header.writeUInt32LE(offset, entry + 12);
    offset += image.length;
  });
  return Buffer.concat([header, ...images]);
}

function icns(kinds) {
  const parts = Object.entries(kinds).map(([kind, size]) => {
    const image = png(size);
    const header = Buffer.alloc(8);
    header.write(kind, "latin1");
    header.writeUInt32BE(image.length + 8, 4);
    return Buffer.concat([header, image]);
  });
  const header = Buffer.alloc(8);
  header.write("icns", "latin1");
  header.writeUInt32BE(8 + parts.reduce((sum, part) => sum + part.length, 0), 4);
  return Buffer.concat([header, ...parts]);
}

const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
${SHAPES.map(
  ([x, y, width, height, radius, color]) =>
    `  <rect x="${x}" y="${y}" width="${width}" height="${height}" rx="${radius}" fill="#${color.toString(16).padStart(6, "0")}"/>`,
).join("\n")}
</svg>
`;

mkdirSync(folder, { recursive: true });
writeFileSync(join(folder, "rustudio.svg"), svg);
writeFileSync(join(folder, "rustudio.png"), png(256));
writeFileSync(join(folder, "rustudio.ico"), ico([16, 20, 24, 32, 40, 48, 64, 128, 256]));
writeFileSync(
  join(folder, "rustudio.icns"),
  icns({ ic11: 32, ic12: 64, ic07: 128, ic13: 256, ic08: 256, ic14: 512, ic09: 512, ic10: 1024 }),
);
