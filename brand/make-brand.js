// Makes the red ink logo and the app icon from logo-white.svg.
// Needs Node and Microsoft Edge: node make-brand.js
const fs = require('fs'), os = require('os'), path = require('path'), { execFileSync } = require('child_process');
const here = f => path.join(__dirname, f);
const RED = '#dc1f3a', INK = '#0a0a0a';

// Smooth noise from -1 to 1. Always the same for the same place.
const spot = (x, y, s) => { const v = Math.sin(x * 127.1 + y * 311.7 + s * 74.7) * 43758.5453; return (v - Math.floor(v)) * 2 - 1; };
const noise = (x, y, s) => {
  const [i, j] = [Math.floor(x), Math.floor(y)], ease = t => t * t * (3 - 2 * t), [u, v] = [ease(x - i), ease(y - j)];
  const mix = (a, b, t) => a + (b - a) * t;
  return mix(mix(spot(i, j, s), spot(i + 1, j, s), u), mix(spot(i, j + 1, s), spot(i + 1, j + 1, s), u), v);
};

// Turns a path of M, L, C and Z into closed lines with a point every `step`.
function outline(d, step) {
  const parts = d.match(/[MLCZ]|-?[\d.]+/g), loops = [];
  let line, at, i = 0, op;
  const next = () => [+parts[i++], +parts[i++]];
  const to = (f, length) => { const n = Math.max(1, Math.round(length / step)); for (let k = 1; k <= n; k++) line.push(f(k / n)); };
  const gap = (a, b) => Math.hypot(a[0] - b[0], a[1] - b[1]);
  const straight = b => { const a = at; to(t => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t], gap(a, b)); at = b; };
  while (i < parts.length) {
    if (/[A-Z]/.test(parts[i])) op = parts[i++];
    if (op === 'M') { at = next(); line = [at]; loops.push(line); op = 'L'; }
    else if (op === 'L') straight(next());
    else if (op === 'C') {
      const [a, b, c, e] = [at, next(), next(), next()];
      to(t => [0, 1].map(k => (1 - t) ** 3 * a[k] + 3 * (1 - t) ** 2 * t * b[k] + 3 * (1 - t) * t * t * c[k] + t ** 3 * e[k]), (gap(a, b) + gap(b, c) + gap(c, e) + gap(a, e)) / 2);
      at = e;
    } else if (op === 'Z') { straight(line[0]); line.pop(); op = null; }
  }
  return loops;
}

// Worn printing: the edge shivers a little, and small chips are missing here and there.
const rough = (d, step, size, seed) => outline(d, step).map((line, hole) => {
  const area = line.reduce((sum, [x, y], k) => { const [a, b] = line[(k + 1) % line.length]; return sum + x * b - a * y; }, 0);
  const side = (area > 0) === (hole > 0) ? -1 : 1;
  return 'M' + line.map(([x, y], k) => {
    const [a, b] = [line[(k + line.length - 1) % line.length], line[(k + 1) % line.length]], long = Math.hypot(b[0] - a[0], b[1] - a[1]) || 1;
    const chip = side * size * 5 * Math.max(0, noise(x / 11, y / 9, seed + 7) - 0.42);
    const shiver = n => size * (0.35 * noise(x / 30, y / 22, seed + n) + 0.5 * noise(x / 7, y / 5, seed + n + 1));
    return [x + shiver(0) - chip * (b[1] - a[1]) / long, y + shiver(2) + chip * (b[0] - a[0]) / long].map(v => v.toFixed(1)).join(' ');
  }).join('L') + 'Z';
}).join('');

const source = fs.readFileSync(here('logo-white.svg'), 'utf8');
const letters = [...source.matchAll(/<path id="(\w+)" d="([^"]+)"/g)].map(m => m[2]);
const logo = (size, step) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="-6 -6 1046 344" role="img" aria-label="Ferro" fill="${RED}" fill-rule="evenodd">\n${letters.map((d, i) => `  <path d="${rough(d, step, size, 5 + i * 10)}"/>`).join('\n')}\n</svg>\n`;
fs.writeFileSync(here('logo.svg'), logo(4.2, 3.5));
// Small sizes would only look blurred with rough edges.
fs.writeFileSync(here('logo-small.svg'), logo(0, 8));

const icon = edge => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" role="img" aria-label="Ferro">
  <path fill="${RED}" d="${rough('M8 10L247 8L248 246L9 248Z', 3, edge, 40)}"/>
  <g fill="${INK}" transform="translate(45 27) scale(.61)"><path d="${rough(letters[0], 4, edge * 1.2, 60)}"/></g>
</svg>
`;
fs.writeFileSync(here('icon.svg'), icon(3.4));

const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'ferro-'));
const edge = ['C:/Program Files (x86)', 'C:/Program Files'].map(p => p + '/Microsoft/Edge/Application/msedge.exe').find(fs.existsSync);
// One large picture, then smaller ones cut from a page that shows every size.
const sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256, 1024];
const draw = size => {
  const page = path.join(temp, size + '.html'), out = path.join(temp, size + '.png');
  // Edge will not open a window smaller than this, so small icons are drawn in its corner and cut out by the canvas.
  const svg = Buffer.from(icon(size < 48 ? 0 : 3.4)).toString('base64');
  fs.writeFileSync(page, `<body style="margin:0"><canvas id="c" width="${size}" height="${size}"></canvas><script>const i=new Image;i.onload=()=>{const x=c.getContext('2d');x.imageSmoothingQuality='high';x.drawImage(i,0,0,${size},${size});document.title=c.toDataURL();document.body.textContent=c.toDataURL()};i.src='data:image/svg+xml;base64,${svg}'</script>`);
  const text = execFileSync(edge, ['--headless=new', '--disable-gpu', '--no-first-run', '--virtual-time-budget=2000', `--user-data-dir=${path.join(temp, 'edge')}`, '--dump-dom', 'file:///' + page.replace(/\\/g, '/')], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], maxBuffer: 1 << 26 });
  return Buffer.from(text.match(/data:image\/png;base64,([\w+/=]+)/)[1], 'base64');
};
const pictures = new Map(sizes.map(s => [s, draw(s)]));
fs.writeFileSync(here('icon-256.png'), pictures.get(256));
fs.writeFileSync(here('icon-1024.png'), pictures.get(1024));

const inside = sizes.filter(s => s <= 256), head = Buffer.alloc(6 + 16 * inside.length);
head.writeUInt16LE(1, 2); head.writeUInt16LE(inside.length, 4);
let offset = head.length;
inside.forEach((s, i) => {
  const at = 6 + 16 * i, bytes = pictures.get(s).length;
  head[at] = head[at + 1] = s % 256;
  head.writeUInt16LE(1, at + 4); head.writeUInt16LE(32, at + 6);
  head.writeUInt32LE(bytes, at + 8); head.writeUInt32LE(offset, at + 12);
  offset += bytes;
});
fs.writeFileSync(here('ferro.ico'), Buffer.concat([head, ...inside.map(s => pictures.get(s))]));
fs.rmSync(temp, { recursive: true, force: true });
