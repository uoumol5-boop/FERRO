// Makes the pictures of the readme (cover, badges, cards, strip) and social.png for shared links.
// Needs Node and Microsoft Edge: node make-cover.js
const fs = require('fs'), os = require('os'), path = require('path'), { execFileSync } = require('child_process');
const here = f => path.join(__dirname, f);

const pictures = {
  'cover.png': {
    width: 2000, height: 525,
    hero: { x: 1540, y: 262, size: 208, pose: [-0.3, 1, -1], sun: [-0.62, 0.9, 0.75] },
    stars: [[70, 60, 2], [905, 70, 2], [1150, 85, 3], [1105, 250, 4], [1915, 430, 4], [1445, 45, 2], [1935, 130, 3], [740, 485, 2], [1075, 440, 2]],
    quiet: [90, 80, 960, 475],
    title: [110, 96, 9, 27],
    lines: [[110, 408, 32, 700, 'Write images. Clone drives. Back up Windows.'], [110, 455, 24, 400, 'a small app for Windows']],
  },
  'social.png': {
    width: 2000, height: 1000,
    hero: { x: 1480, y: 500, size: 310, pose: [-0.42, 0.98, 0.5], sun: [-0.62, 0.9, 0.75] },
    stars: [[150, 110, 3], [700, 90, 2], [985, 150, 4], [1890, 790, 4], [1915, 130, 2], [800, 905, 3], [1100, 890, 2]],
    quiet: [90, 210, 1060, 900],
    title: [110, 235, 11, 27],
    lines: [[110, 660, 42, 700, 'Write images.'], [110, 722, 42, 700, 'Clone drives.'], [110, 784, 42, 700, 'Back up Windows.'], [110, 860, 30, 400, 'a small app for Windows']],
  },
};

const badges = {
  'badges/rust.png': ['gear', 'Rust', '1.100'],
  'badges/slint.png': ['slint', 'Slint', '1.19'],
  'badges/windows.png': ['windows', 'Windows', '10 | 11'],
  'badges/license.png': ['scales', 'License', 'MIT'],
  'badges/download.png': ['down', 'Download', 'Ferro.exe'],
};

const cards = ['image', 'clone', 'backup', 'usb'];

const letters = [...fs.readFileSync(here('logo-white.svg'), 'utf8').matchAll(/<path id="\w+" d="([^"]+)"/g)].map(m => m[1]);
const font = fs.readFileSync(here('../crates/app/ui/fonts/CascadiaMono.ttf')).toString('base64');
const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'ferro-'));
const edge = ['C:/Program Files (x86)', 'C:/Program Files'].map(p => p + '/Microsoft/Edge/Application/msedge.exe').find(fs.existsSync);
const page = path.join(temp, 'cover.html');
fs.writeFileSync(page, `<meta charset="utf-8"><body><script>${fs.readFileSync(here('cover.js'), 'utf8')}
${fs.readFileSync(here('badges.js'), 'utf8')}
${fs.readFileSync(here('cards.js'), 'utf8')}
(async () => {
  try {
    document.fonts.add(await new FontFace('Mono', 'url(data:font/ttf;base64,${font})', { weight: '200 700' }).load());
    const done = [];
    for (const [name, picture] of Object.entries(${JSON.stringify(pictures)}))
      done.push(name + '=' + cover(${JSON.stringify(letters)}, picture).toDataURL().split(',')[1]);
    for (const [name, words] of Object.entries(${JSON.stringify(badges)}))
      done.push(name + '=' + badge(...words).toDataURL().split(',')[1]);
    for (const name of ${JSON.stringify(cards)})
      done.push('cards/' + name + '.png=' + card(${JSON.stringify(letters)}, name).toDataURL().split(',')[1]);
    done.push('strip.png=' + strip().toDataURL().split(',')[1]);
    document.body.innerHTML = '<pre>' + done.map(d => '[' + d + ']').join('') + '</pre>';
  } catch (error) { document.body.textContent = 'failed: ' + error.stack; }
})();
</script>`);
const text = execFileSync(edge, ['--headless=new', '--disable-gpu', '--no-first-run', '--virtual-time-budget=60000', `--user-data-dir=${path.join(temp, 'edge')}`, '--dump-dom', 'file:///' + page.replace(/\\/g, '/')], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], maxBuffer: 1 << 28 });
const found = [...text.matchAll(/\[([\w/]+\.png)=([\w+/=]+)\]/g)];
if (!found.length) throw new Error(text.match(/failed: [^<]*/)?.[0] ?? 'Edge drew nothing');
for (const [, name, data] of found) fs.writeFileSync(here(name), Buffer.from(data, 'base64'));
fs.rmSync(temp, { recursive: true, force: true });
