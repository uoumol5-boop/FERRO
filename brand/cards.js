// The four cards of the readme and the strip between its parts, with the dots and the light of cover.js.
const BLACK = '#0d0608';

// ---- The things on the cards. y points out of the front, or up for the laptop.

function compactDisc(x, y, z) {
  const r = hypot(x, z);
  hit = r < 0.5 ? CASE : PLATTER;
  let d = max(flat(r - 1.45, y, 0.03), 0.2 - r) - 0.006;
  const ring = max(abs(r - 0.5) - 0.02, abs(y) - 0.045);
  if (ring < d) { d = ring; hit = METAL; }
  return d;
}
compactDisc.disc = { at: [0, 0], inner: 0.52, outer: 1.44 };

function safe(x, y, z) {
  let best = flat(box2(x, z, 1.2, 1.2, 0.12), y, 0.8) - 0.03;
  // A groove runs around the door.
  best = max(best, -max(abs(box2(x, z, 0.98, 0.98, 0.08)) - 0.035, 0.72 - y));
  hit = CASE;
  const add = (d, what) => { if (d < best) { best = d; hit = what; } };
  for (const s of [-1, 1]) {
    add(flat(box2(x - s * 0.85, z - 1.3, 0.2, 0.12, 0.03), y, 0.6), METAL);
    add(max(hypot(x + 1.02, y - 0.86) - 0.085, abs(z - s * 0.55) - 0.2), METAL);
  }
  const [dx, dz] = [x - 0.12, z], r = hypot(dx, dz), up = y - 0.98;
  add(flat(r - 0.16, y - 0.95, 0.16) - 0.02, METAL);
  add(hypot(r - 0.52, up) - 0.06, METAL);
  for (let k = 0; k < 3; k++) {
    const a = k * PI / 3 + 0.25, along = dx * cos(a) + dz * sin(a), side = -dx * sin(a) + dz * cos(a);
    add(max(hypot(side, up) - 0.045, abs(along) - 0.72), METAL);
    add(hypot(abs(along) - 0.72, side, up) - 0.085, METAL);
  }
  return best;
}

let picture;
function laptop(x, y, z) {
  let best = flat(box2(x, z - 0.95, 1.5, 0.95, 0.1), y, 0.06) - 0.012;
  hit = CASE;
  const add = (d, what) => { if (d < best) { best = d; hit = what; } };
  // A field for the keys with four rows, and a touchpad.
  best = max(best, -max(box2(x, z - 0.72, 1.28, 0.46, 0.04), 0.02 - y));
  for (let k = 0; k < 4; k++) add(flat(box2(x, z - 0.375 - k * 0.23, 1.2, 0.075, 0.02), y, 0.055), METAL);
  best = max(best, -max(abs(box2(x, z - 1.53, 0.42, 0.22, 0.04)) - 0.02, 0.03 - y));
  // The lid leans back a little.
  const a = 0.24, ly = y - 0.06, v = ly * cos(a) - z * sin(a), n = z * cos(a) + ly * sin(a);
  add(flat(box2(x, v - 0.95, 1.5, 0.95, 0.1), n + 0.02, 0.045) - 0.012, CASE);
  if (abs(x) < 1.38 && v > 0.14 && v < 1.79 && n > 0.02 && hit === CASE) hit = GLASS;
  return best;
}
// The logo on the screen.
laptop.glass = ([x, y, z]) => {
  const u = (x + 1.38) / 2.76, v = 1 - ((y - 0.06) * cos(0.24) - z * sin(0.24) - 0.14) / 1.65;
  const at = (Math.floor(clamp(v, 0, 0.999) * picture.height) * picture.width + Math.floor(clamp(u, 0, 0.999) * picture.width)) * 4 + 3;
  return picture.data[at] > 127 ? 1 : 0.04;
};

// ---- The cards

function stage(g, put, columns, rows) {
  g.fillStyle = BLACK; g.fillRect(0, 0, columns * CELL, rows * CELL);
  for (let y = 0; y < rows; y++) for (let x = 0; x < columns; x++) {
    const far = hypot((x - columns / 2) / columns * 1.9, (y - rows * 0.52) / rows * 1.35);
    const wave = rows * (0.105 + 0.035 * sin(x / 17 + 1) + 0.022 * sin(x / 7.3));
    const glow = 1.02 - far * 1.05, floor = clamp((y - rows + wave * 1.7) / (rows * 0.16), 0, 1.1);
    if (lit(x, y, max(glow, 0))) put(x, y, DARK);
    if (lit(x, y, max(glow * 1.5 - 0.75, 0))) put(x, y, RED);
    if (lit(x, y, floor)) put(x, y, LIGHT);
  }
}

function arrow(put, x, y) {
  for (let j = -7; j <= 7; j++) for (let i = -12; i <= 12; i++) {
    if (i < 4 ? abs(j) <= 2 : abs(j) <= 12 - i) put(x + i, y + j, WHITE);
  }
}

const SCENES = {
  image: put => drive(put, { model: compactDisc, x: 500, y: 236, size: 128, pose: [-0.34, 0.93, 0.6], sun: [-0.62, 0.9, 0.75] }),
  clone: put => {
    drive(put, { x: 268, y: 238, size: 108, pose: [-0.16, 1.05, -0.12], sun: [-0.62, 0.9, 0.75] });
    drive(put, { x: 732, y: 238, size: 108, pose: [-0.16, 1.05, -0.12], sun: [-0.62, 0.9, 0.75] });
    arrow(put, 100, 48);
  },
  backup: put => drive(put, { model: safe, x: 500, y: 226, size: 122, pose: [1.3, 1.02, -1.3], sun: [-0.8, 0.85, 0.62] }),
  usb: put => drive(put, { model: laptop, x: 500, y: 306, size: 124, pose: [0, 0.5, 0.26], sun: [-0.5, 0.75, 0.75] }),
};

function card(letters, name) {
  const [width, height] = [1000, 500], [columns, rows] = [width / CELL, height / CELL];
  const canvas = Object.assign(document.createElement('canvas'), { width, height }), g = canvas.getContext('2d');
  const put = (x, y, color) => { if (x >= 0 && y >= 0 && x < columns && y < rows) { g.fillStyle = color; g.fillRect(x * CELL, y * CELL, CELL, CELL); } };
  if (!picture) {
    const small = new OffscreenCanvas(552, 330), s = small.getContext('2d');
    s.translate(66, 98); s.scale(0.405, 0.405);
    for (const d of letters) s.fill(new Path2D(d), 'evenodd');
    picture = s.getImageData(0, 0, 552, 330);
  }
  stage(g, put, columns, rows);
  sparks(put, width, height, [[90, 80, 2], [915, 120, 3], [70, 350, 3], [860, 380, 2]], [180, 0, 820, 500]);
  SCENES[name](put);
  // Corners in small steps, like the badges.
  for (const [n, cut] of [[0, 3], [1, 2], [2, 1]]) for (const y of [n, rows - 1 - n]) {
    g.clearRect(0, y * CELL, cut * CELL, CELL); g.clearRect(width - cut * CELL, y * CELL, cut * CELL, CELL);
  }
  return canvas;
}

// A band of dots that gets thinner to both sides.
function strip() {
  const [columns, rows] = [400, 12], canvas = Object.assign(document.createElement('canvas'), { width: columns * CELL, height: rows * CELL }), g = canvas.getContext('2d');
  for (let y = 0; y < rows; y++) for (let x = 0; x < columns; x++) {
    const middle = rows / 2 - 0.5 + 1.6 * sin(x / 21 + 0.6) + 0.9 * sin(x / 8.3), side = 1 - abs(x - columns / 2) / (columns / 2);
    if (!lit(x, y, clamp(1.15 - abs(y - middle) / 3.4) * smooth(0, 0.75, side))) continue;
    g.fillStyle = LIGHT; g.fillRect(x * CELL, y * CELL, CELL, CELL);
  }
  return canvas;
}
