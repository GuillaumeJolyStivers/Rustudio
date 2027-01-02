// Rassemble les licences de tout ce que contiennent les paquets de Rustudio.
//   node packaging/licences.mjs           écrit packaging/LICENCES-TIERCES.txt
//   node packaging/licences.mjs --verifie échoue si une dépendance n'y est pas
// L'écriture demande la documentation de Rust (composant `rust-docs`).
import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const output = join(here, "LICENCES-TIERCES.txt");
const TARGETS = [
  "x86_64-pc-windows-gnu",
  "x86_64-unknown-linux-gnu",
  "aarch64-apple-darwin",
  "x86_64-apple-darwin",
];
// Dépendances de la bibliothèque standard, liées dans chaque programme Rust.
const STANDARD = ["adler2", "cfg-if", "foldhash", "gimli", "hashbrown", "libc", "libm", "memchr"];
STANDARD.push("miniz_oxide", "object", "rustc-demangle");

const run = (program, ...args) =>
  execFileSync(program, args, { cwd: join(here, ".."), maxBuffer: 1 << 30, encoding: "utf8" });
const read = (...path) => readFileSync(join(...path), "utf8").replaceAll("\r", "");

const targets = TARGETS.flatMap((target) => ["--target", target]);
const tree = run("cargo", "tree", "--locked", "-p", "daw-ui", "-p", "daw-agent", "-e", "normal", ...targets, "--prefix", "none", "-f", "{p}");
const used = new Set(tree.split("\n").map((line) => line.split(" ").slice(0, 2).join(" ")));
const metadata = JSON.parse(run("cargo", "metadata", "--locked", "--format-version", "1"));
const packages = metadata.packages
  .filter((entry) => entry.source && used.has(`${entry.name} v${entry.version}`))
  .sort((a, b) => (a.name + a.version < b.name + b.version ? -1 : 1));
const title = (entry) => `${entry.name} ${entry.version}`;

if (process.argv[2] === "--verifie") {
  const listed = new Set(read(output).split("\n").map((line) => line.trim().split(" — ")[0]));
  const missing = packages.map(title).filter((name) => !listed.has(name));
  if (missing.length > 0) {
    console.error(`Absents de LICENCES-TIERCES.txt : ${missing.join(", ")}`);
    console.error("Relancer : node packaging/licences.mjs");
    process.exit(1);
  }
  process.exit(0);
}

const docs = join(run("rustc", "--print", "sysroot").trim(), "share/doc/rust");
/** Textes déjà vus, sans tenir compte des espaces : texte et noms concernés. */
const texts = new Map();
function add(name, text) {
  const key = text.replace(/\s+/g, " ").trim();
  if (!texts.has(key)) texts.set(key, { text: text.trimEnd(), names: new Set() });
  texts.get(key).names.add(name);
}
/** Bibliothèques C que ces composants emportent, et le dossier de leur licence. */
const BUNDLED = {
  "mp3lame-sys": { LAME: "lame" },
  aotuv_lancer_vorbis_sys: { "libvorbis (aoTuV, Lancer)": "vorbis_vendor" },
  ogg_next_sys: { libogg: "ogg_vendor" },
};
const withoutEmail = (author) => author.replace(/\s*<.*>/, "");
function standardText(license, authors) {
  if (/\bMIT\b/.test(license)) {
    return read(docs, "licenses/MIT.txt").replace("<year> <copyright holders>", authors);
  }
  if (/Apache-2\.0/.test(license)) return read(docs, "licenses/Apache-2.0.txt");
  if (/BSD-3-Clause/.test(license)) {
    return read(here, "licences/bsd-3-clause.txt").replace("<copyright holders>", authors);
  }
  throw new Error(`Pas de texte pour ${license} (${authors})`);
}

for (const entry of packages) {
  const folder = dirname(entry.manifest_path);
  const files = readdirSync(folder, { withFileTypes: true })
    .filter((file) => file.isFile() && /licen[cs]e|copying|notice|copyright/i.test(file.name))
    .map((file) => join(folder, file.name));
  if (entry.name === "epaint_default_fonts") {
    const fonts = join(folder, "fonts");
    files.push(...readdirSync(fonts).filter((name) => name.endsWith(".txt")).map((name) => join(fonts, name)));
  }
  for (const file of files) add(title(entry), read(file));
  for (const [name, inside] of Object.entries(BUNDLED[entry.name] ?? {})) {
    add(`${name}, dans ${title(entry)}`, read(folder, inside, "COPYING"));
  }
  if (files.length === 0 || entry.name === "epaint_default_fonts") {
    const authors = entry.authors.map(withoutEmail).join(", ") || `les auteurs de ${entry.name}`;
    add(title(entry), standardText(entry.license, authors));
  }
}

const unescape = (html) =>
  html
    .replace(/<[^>]*>/g, "")
    .replace(/&#(\d+);/g, (_, code) => String.fromCodePoint(code))
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&quot;", '"')
    .replaceAll("&amp;", "&");
const standard = "Bibliothèque standard de Rust";
add(standard, standardText("MIT", "The Rust Project Developers (see https://thanks.rust-lang.org)"));
add(standard, read(docs, "licenses/Unicode-3.0.txt"));
const sections = read(docs, "COPYRIGHT-library.html").split("<h3>").slice(1);
for (const name of STANDARD) {
  const section = sections.filter((html) => html.replace(/^\P{L}*/u, "").startsWith(`${name}-`)).at(-1);
  if (!section) throw new Error(`${name} n'est plus dans la bibliothèque standard`);
  for (const [, text] of section.matchAll(/<pre>([^]*?)<\/pre>/g)) add(standard, unescape(text));
}
add("MinGW-w64 (paquet Windows)", read(here, "licences/mingw-w64.txt"));

const line = "=".repeat(80);
writeFileSync(
  output,
  `Rustudio est distribué sous la GNU GPL, version 3 ou ultérieure (fichier LICENSE).
Son code source : https://github.com/GuillaumeJolyStivers/Rustudio

Il contient les composants suivants, dont les licences sont reproduites plus bas.
La liste réunit tous les systèmes : chaque paquet n'en contient qu'une partie.

${packages.map((entry) => `  ${title(entry)} — ${entry.license}`).join("\n")}
  ${standard} — MIT OR Apache-2.0
  MinGW-w64 (paquet Windows) — ZPL-2.1 et autres

${[...texts.values()]
  .map(({ text, names }) => `${line}\n${[...names].join(", ")}\n${line}\n\n${text}\n`)
  .join("\n")}`,
);
console.log(`${packages.length} composants, ${texts.size} textes`);
