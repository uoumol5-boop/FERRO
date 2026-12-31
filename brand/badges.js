// Draws the badges of the readme with the dots of cover.js. They are shown at a quarter of this size.
const DOT = 8, ROWS = 16, SIZE = 60, GREY = ['#77716e', '#4b4644', '#1d1a19'], REDS = [CORAL, LIGHT, '#7a0618'];

// Signs, in a square from 0 to 24.
const SIGNS = {
  gear(g) {
    for (let k = 0; k < 16; k++) { g.save(); g.translate(12, 12); g.rotate(k * PI / 8); g.fillRect(-1.3, -12, 2.6, 4); g.restore(); }
    g.lineWidth = 2.4; g.beginPath(); g.arc(12, 12, 8.8, 0, 2 * PI); g.stroke();
    g.font = '700 14.5px Mono'; g.textAlign = 'center'; g.fillText('R', 12.1, 17);
  },
  slint(g) {
    g.translate(-19.4, -10.9); g.scale(0.594, 0.594); g.translate(0, 2.9);
    for (const d of ['M44.116 54.8572L65.6681 39.826C65.6681 39.826 66.6407 39.2638 66.6407 38.3765C66.6407 37.1949 65.4108 36.8106 65.4108 36.8106L53.5542 32.0886C53.1311 31.9217 52.5489 32.3895 53.094 32.9825L57.0193 36.9358C57.0193 36.9358 58.1097 38.0141 58.1097 38.7213C58.1097 39.4285 57.4402 40.0588 57.4402 40.0588L43.1565 53.948C42.6484 54.4421 43.3353 55.3382 44.116 54.8572Z', 'M61.5247 16.75L39.9726 31.779C39.9726 31.779 39 32.3412 39 33.2285C39 34.4101 40.2299 34.7944 40.2299 34.7944L52.0865 39.5186C52.5096 39.6833 53.094 39.2155 52.5467 38.6247L48.6214 34.6583C48.6214 34.6583 47.531 33.5821 47.531 32.8727C47.531 32.1633 48.2005 31.5352 48.2005 31.5352L62.4755 17.657C62.9924 17.1629 62.3076 16.2668 61.5247 16.75Z']) { const p = new Path2D(d); g.fill(p); }
  },
  down(g) { g.fill(new Path2D('M8.6 1.5H15.4V10H21.5L12 18.5L2.5 10H8.6ZM3 20.3H21V23H3Z')); },
  windows(g) { for (const [x, y] of [[2, 2], [12.6, 2], [2, 12.6], [12.6, 12.6]]) g.fillRect(x, y, 9.4, 9.4); },
  scales(g) {
    g.lineWidth = 2; g.lineCap = g.lineJoin = 'round';
    g.stroke(new Path2D('M12 2.5V21M7 21.5H17M3.5 6.5H20.5M5.5 7L2 15M5.5 7L9 15M18.5 7L15 15M18.5 7L22 15'));
    g.fill(new Path2D('M1 14.6H10C10 17.4 8 18.6 5.5 18.6S1 17.4 1 14.6ZM14 14.6H23C23 17.4 21 18.6 18.5 18.6S14 17.4 14 14.6Z'));
  },
};

function badge(sign, name, value) {
  const font = `700 ${SIZE}px Mono`, measure = new OffscreenCanvas(1, 1).getContext('2d');
  measure.font = font;
  const width = text => measure.measureText(text).width, up = v => Math.ceil(v / DOT);
  const icon = 76, left = up(28 + icon + 20 + width(name) + 26), right = up(26 + width(value) + 30), columns = left + right;
  const canvas = Object.assign(document.createElement('canvas'), { width: columns * DOT, height: ROWS * DOT }), g = canvas.getContext('2d');

  // Light from the upper left, dark in the lower right, on both parts.
  for (let y = 0; y < ROWS; y++) for (let x = 0; x < columns; x++) {
    const corner = min(x, columns - 1 - x) + min(y, ROWS - 1 - y);
    if (corner < 1) continue;
    const [at, wide, inks] = x < left ? [x, left, GREY] : [x - left, right, REDS];
    const wave = 0.9 * sin(x / 5.2 + 1) + 0.6 * sin(x / 2.3);
    const shine = 0.72 - (y + wave) / 5.5 - 0.45 * at / wide, shadow = (y - 7.5 + wave) / 8.5 + 0.35 * (at / wide - 0.6);
    const cell = (color, gap) => { g.fillStyle = color; g.fillRect(x * DOT + gap, y * DOT + gap, DOT - 2 * gap, DOT - 2 * gap); };
    cell(inks[1], 0);
    if (lit(x, y, shine)) cell(inks[0], 0.75);
    else if (lit(x, y, shadow)) cell(inks[2], shadow > 0.97 ? 0 : 0.75);
  }

  // The dots keep a little distance from the letters, so these stay easy to read.
  const write = (text, x, color) => {
    g.font = font; g.lineJoin = 'round'; g.lineWidth = 20; g.strokeStyle = color; g.strokeText(text, x, 85);
    g.fillStyle = WHITE; g.fillText(text, x, 85);
  };
  write(name, 28 + icon + 20, GREY[1]);
  write(value, left * DOT + 26, REDS[1]);
  const small = new OffscreenCanvas(icon + 24, icon + 24), s = small.getContext('2d');
  s.translate(12, 12); s.scale(icon / 24, icon / 24); s.fillStyle = s.strokeStyle = WHITE;
  SIGNS[sign](s);
  const halo = new OffscreenCanvas(small.width, small.height), h = halo.getContext('2d');
  for (let k = 0; k < 24; k++) h.drawImage(small, 9 * cos(k * PI / 12), 9 * sin(k * PI / 12));
  h.globalCompositeOperation = 'source-in'; h.fillStyle = GREY[1]; h.fillRect(0, 0, halo.width, halo.height);
  g.drawImage(halo, 16, 14); g.drawImage(small, 16, 14);
  return canvas;
}
