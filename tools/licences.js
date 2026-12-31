// Writes the licences of all Rust libraries inside Ferro to one file: node tools/licences.js THIRD-PARTY.txt
const fs = require('fs'), path = require('path'), { execFileSync } = require('child_process');
const { packages } = JSON.parse(execFileSync('cargo', ['metadata', '--format-version=1', '--locked', '--filter-platform=x86_64-pc-windows-msvc'], { encoding: 'utf8', maxBuffer: 1 << 28 }));

const texts = new Map(), without = [];
for (const p of packages.filter(p => p.source).sort((a, b) => a.name.localeCompare(b.name))) {
  const folder = path.dirname(p.manifest_path), name = `${p.name} ${p.version} (${p.license ?? 'own licence'})`;
  const files = fs.readdirSync(folder).filter(f => /^(licen[cs]e|copying|notice|unlicense)/i.test(f) && fs.statSync(path.join(folder, f)).isFile());
  if (!files.length) without.push(`${name}  ${p.repository ?? ''}  ${p.authors.map(a => a.replace(/ *<.*>/, '')).join(', ')}`);
  for (const f of files) {
    const text = fs.readFileSync(path.join(folder, f), 'utf8').replace(/\r/g, '').trim();
    texts.set(text, [...(texts.get(text) ?? []), name]);
  }
}
const line = '='.repeat(80);
const parts = [...texts].map(([text, names]) => `${line}\n${[...new Set(names)].join('\n')}\n${line}\n\n${text}\n`);
if (without.length) parts.push(`${line}\nThese name their licence but come without its text\n${line}\n\n${without.join('\n')}\n`);
fs.writeFileSync(process.argv[2], `Ferro is built with these libraries. Thank you to everyone who made them.\nSlint is used under its Royalty-free licence: https://slint.dev/terms-and-conditions\n\n${parts.join('\n')}`);
console.log(`${packages.length} parts, ${texts.size} texts, ${without.length} without a text`);
