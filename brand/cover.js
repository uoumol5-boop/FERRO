// Draws the cover inside a page. make-cover.js opens it and saves the pictures.
// Everything lies on a grid of small squares, and every shade is made of dots of a few colours.
const CELL = 5;
const DARK = '#6d0414', RED = '#b01027', LIGHT = '#dc1f3a';
const INK = '#2b0209', CORAL = '#ff5a5f', PINK = '#ffb3b0', WHITE = '#ffffff';

// The order in which the squares of a 4 by 4 field light up.
const ORDER = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
const lit = (x, y, shade) => shade > (ORDER[(y & 3) * 4 + (x & 3)] + 0.5) / 16;

const mix = (a, b, t) => a + (b - a) * t, clamp = (v, a = 0, b = 1) => Math.min(b, Math.max(a, v));
const smooth = (a, b, v) => { const t = clamp((v - a) / (b - a)); return t * t * (3 - 2 * t); };
const chance = seed => () => { seed = Math.imul(seed ^ (seed >>> 15), 2246822519) + 0x9e3779b9 | 0; const n = Math.imul(seed ^ (seed >>> 13), 3266489917); return ((n ^ (n >>> 16)) >>> 0) / 2 ** 32; };

// ---- The hard drive: a small 3D scene. y points out of its open top.

const { hypot, abs, max, min, sin, cos, PI } = Math;
const flat = (d, y, h) => { const e = abs(y) - h; return min(max(d, e), 0) + hypot(max(d, 0), max(e, 0)); };
const box2 = (x, z, w, l, r) => { const a = abs(x) - w + r, b = abs(z) - l + r; return hypot(max(a, 0), max(b, 0)) + min(max(a, b), 0) - r; };
const SPIN = [0, -0.46], PIVOT = [0.56, 0.78], TIP = [0.12, -0.02];
const HOLES = [[-0.88, -1.33], [0.88, -1.33], [-0.88, 1.33], [0.88, 1.33], [-0.9, 0.36], [0.9, 0.36]];
const CASE = 0, PLATTER = 1, METAL = 2, FLOOR = 3, GLASS = 4;
let hit = CASE, model;
const scene = (x, y, z) => model(x, y, z);

function hardDrive(x, y, z) {
  const dx = x - SPIN[0], dz = z - SPIN[1], r = hypot(dx, dz);
  let shell = flat(box2(x, z, 1, 1.45, 0.12), y, 0.2) - 0.012;
  const room = min(r - 0.94, box2(x, z - 0.86, 0.84, 0.47, 0.1));
  shell = max(shell, -max(room, -0.02 - y));
  for (const [a, b] of HOLES) shell = max(shell, -max(hypot(x - a, z - b) - 0.05, 0.12 - y));
  let best = shell;
  hit = room < 0.004 && y < 0.02 ? FLOOR : CASE;
  const add = (d, what) => { if (d < best) { best = d; hit = what; } };

  add(flat(r - 0.88, y - 0.09, 0.012), PLATTER);
  let hub = flat(r - 0.27, y - 0.13, 0.05) - 0.008;
  for (let k = 0; k < 6; k++) { const a = k * PI / 3 + 0.3; hub = max(hub, -max(hypot(dx - 0.18 * cos(a), dz - 0.18 * sin(a)) - 0.032, 0.14 - y)); }
  hub = max(hub, -max(r - 0.075, 0.1 - y));
  add(hub, METAL);

  // The arm gets thinner towards its tip.
  const ax = TIP[0] - PIVOT[0], az = TIP[1] - PIVOT[1], px = x - PIVOT[0], pz = z - PIVOT[1];
  const t = clamp((px * ax + pz * az) / (ax * ax + az * az));
  let arm = hypot(px - ax * t, pz - az * t) - mix(0.15, 0.045, t);
  const u = clamp(t, 0.3, 0.62);
  arm = max(arm, 0.045 - hypot(px - ax * u, pz - az * u));
  add(flat(arm, y - 0.165, 0.016) - 0.006, METAL);
  add(flat(hypot(px, pz) - 0.17, y - 0.12, 0.1) - 0.008, METAL);
  add(flat(hypot(px, pz) - 0.07, y - 0.15, 0.1) - 0.008, METAL);
  add(flat(max(hypot(px, pz) - 0.5, -(hypot(px, pz) - 0.24), 0.02 - pz * 0.8 + px * 0.35), y - 0.1, 0.06) - 0.01, METAL);
  add(flat(box2(x + 0.5, z - 0.98, 0.24, 0.2, 0.03), y - 0.03, 0.05) - 0.008, METAL);
  return best;
}
hardDrive.disc = { at: SPIN, inner: 0.28, outer: 0.88 };

const unit = v => { const l = hypot(...v); return v.map(n => n / l); };
const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];

// Rolls, tips and turns the drive. Works on directions and places, from the picture to the drive.
function turner(roll, tip, turn) {
  const [a, b, c, d, e, f] = [cos(roll), sin(roll), cos(tip), sin(tip), cos(turn), sin(turn)];
  return ([x, y, z]) => {
    [x, y] = [a * x + b * y, -b * x + a * y];
    [y, z] = [c * y + d * z, -d * y + c * z];
    return [e * x - f * z, y, f * x + e * z];
  };
}

// How bright one point of the picture is, or null beside the drive.
function look(x, y, turn, light) {
  const from = turn([0, 0, 7]), to = unit(turn([x * 0.155, y * 0.155, -1]));
  let far = 4.2;
  let p;
  for (let k = 0; ; k++) {
    p = [0, 1, 2].map(i => from[i] + to[i] * far);
    const d = scene(...p);
    if (d < 0.0012) break;
    far += d * 0.85;
    if (far > 10 || k > 160) return null;
  }
  scene(...p);
  const what = hit, e = 0.002;
  const n = unit([scene(p[0] + e, p[1], p[2]) - scene(p[0] - e, p[1], p[2]), scene(p[0], p[1] + e, p[2]) - scene(p[0], p[1] - e, p[2]), scene(p[0], p[1], p[2] + e) - scene(p[0], p[1], p[2] - e)]);
  // Things in the way of the light, softer when they are far off.
  let sun = 1;
  for (let s = 0.03; s < 1.6;) { const d = scene(...p.map((v, i) => v + n[i] * 0.006 + light[i] * s)); sun = min(sun, 14 * d / s); if (sun < 0.01) { sun = 0; break; } s += clamp(d, 0.015, 0.12); }
  sun = max(sun, 0);
  let open = 0;
  for (const s of [0.05, 0.12, 0.25]) open += clamp(scene(...p.map((v, i) => v + n[i] * s)) / s) / 3;
  const day = max(0, dot(n, light)), half = unit(light.map((v, i) => v - to[i]));
  if (what === GLASS) return model.glass(p);
  if (what === PLATTER) {
    const { at, inner, outer } = model.disc, [dx, dz] = [p[0] - at[0], p[2] - at[1]], r = hypot(dx, dz);
    if (n[1] < 0.5) return 0.35;
    // Fine grooves run around a platter, so it shines in two fans.
    const along = [-dz / r, 0, dx / r], fan = (h, sharp) => max(0, 1 - dot(along, h) ** 2) ** sharp;
    const second = unit([half[0] - 0.75, half[1], half[2] + 0.1]);
    const edge = smooth(outer, outer - 0.025, r) * smooth(inner, inner + 0.03, r);
    const shine = fan(half, 11) * 0.92 + fan(second, 60) * 0.4;
    return clamp((0.13 + shine * (0.35 + 0.65 * sun)) * mix(0.55, 1, open) + (1 - edge) * 0.35 * sun + 0.05 * sin(r * 62));
  }
  const gleam = max(0, dot(n, half)) ** 40;
  const base = { [CASE]: 0.72, [METAL]: 0.92, [FLOOR]: 0.3 }[what];
  // The light is close, so the far side gets less of it.
  const near = clamp(1.12 + 0.3 * dot(p, light) * (what === FLOOR ? 0 : 1), 0.45, 1.5);
  return clamp((0.1 + 0.9 * day * sun) * base * near * mix(0.35, 1, open) + gleam * sun * 0.5);
}

function drive(put, { model: shape = hardDrive, x: cx, y: cy, size, pose, sun }) {
  model = shape;
  const turn = turner(...pose), light = unit(turn(unit(sun)));
  const reach = Math.ceil(size * 1.8 / CELL), [ox, oy] = [Math.round(cx / CELL), Math.round(cy / CELL)];
  for (let j = -reach; j <= reach; j++) for (let i = -reach; i <= reach; i++) {
    let sum = 0, count = 0;
    for (const [a, b] of [[0.25, 0.25], [0.75, 0.25], [0.25, 0.75], [0.75, 0.75]]) {
      const shade = look((i + a) * CELL / size, -(j + b) * CELL / size, turn, light);
      if (shade !== null) { sum += shade; count++; }
    }
    if (count < 2) continue;
    const shade = sum / count, [x, y] = [ox + i, oy + j];
    put(x, y, shade < 0.45 ? (lit(x, y, shade / 0.45) ? CORAL : INK) : lit(x, y, (shade - 0.45) / 0.5) ? WHITE : CORAL);
  }
}

// ---- Everything around it

function sky(g, width, height) {
  g.fillStyle = RED; g.fillRect(0, 0, width, height);
  const wave = (x, seed) => 0.5 + 0.28 * sin(x / 23 + seed) + 0.17 * sin(x / 9.5 + seed * 2.3) + 0.12 * sin(x / 41 + seed * 5);
  const [columns, rows] = [Math.ceil(width / CELL), Math.ceil(height / CELL)];
  const dots = (color, shade) => {
    g.fillStyle = color;
    for (let y = 0; y < rows; y++) for (let x = 0; x < columns; x++) {
      const s = shade(x, y);
      if (s >= 0.97) g.fillRect(x * CELL, y * CELL, CELL, CELL);
      else if (lit(x, y, s)) g.fillRect(x * CELL + 0.5, y * CELL + 0.5, CELL - 1, CELL - 1);
    }
  };
  dots(DARK, (x, y) => clamp(1.15 - (y - rows * 0.24 * wave(x, 1.2)) / (rows * 0.17)));
  dots(LIGHT, (x, y) => clamp(1.1 - (rows - y - rows * 0.3 * wave(x, 4.1) * (0.45 + 0.75 * x / columns)) / (rows * 0.2)));
}

function sparks(put, width, height, places, [left, top, right, bottom]) {
  const next = chance(77), [columns, rows] = [width / CELL, height / CELL];
  for (let k = 0; k < width * height / 19000; k++) {
    const [x, y] = [Math.floor(next() * columns), Math.floor(next() * rows)];
    if (x * CELL < left || x * CELL > right || y * CELL < top || y * CELL > bottom) put(x, y, k % 3 ? PINK : WHITE);
  }
  for (const [px, py, arm] of places) {
    const [x, y] = [Math.round(px / CELL), Math.round(py / CELL)];
    for (let k = -arm; k <= arm; k++) { put(x + k, y, WHITE); put(x, y + k, WHITE); }
    if (arm > 2) for (const [a, b] of [[-1, -1], [1, -1], [-1, 1], [1, 1]]) put(x + a, y + b, WHITE);
  }
}

// The logo in squares. Every square asks how much of it is covered.
function logo(g, letters, x, y, cell, rows) {
  const scale = rows / 332, columns = Math.ceil(1034 * scale), fine = 8;
  const small = new OffscreenCanvas(columns * fine, rows * fine), s = small.getContext('2d');
  s.scale(scale * fine, scale * fine);
  for (const d of letters) s.fill(new Path2D(d), 'evenodd');
  const { data } = s.getImageData(0, 0, small.width, small.height);
  g.fillStyle = WHITE;
  for (let j = 0; j < rows; j++) for (let i = 0; i < columns; i++) {
    let sum = 0;
    for (let v = 0; v < fine; v++) for (let u = 0; u < fine; u++) sum += data[((j * fine + v) * small.width + i * fine + u) * 4 + 3];
    if (sum / 255 / fine / fine > 0.48) g.fillRect(x + i * cell, y + j * cell, cell - 1.5, cell - 1.5);
  }
}

function cover(letters, { width, height, hero, stars, quiet, title, lines }) {
  const canvas = Object.assign(document.createElement('canvas'), { width, height }), g = canvas.getContext('2d');
  const put = (x, y, color) => { g.fillStyle = color; g.fillRect(x * CELL, y * CELL, CELL, CELL); };
  sky(g, width, height);
  sparks(put, width, height, stars, quiet);
  drive(put, hero);
  logo(g, letters, ...title);
  for (const [x, y, size, weight, text] of lines) {
    g.font = `${weight} ${size}px Mono`; g.fillStyle = WHITE; g.fillText(text, x, y);
  }
  return canvas;
}
