# Ferro brand

**Name:** Ferro. It means iron, a nod to Rust.

**By:** Murtadha H.

**What it says:** Your image on your drive, every byte checked.

**Voice:** short and plain. Say what will happen before it happens, especially before erasing.

**Look:** red ink stamped on black, a little worn. The idea comes from [blood-lang.org](https://blood-lang.org/). Its logo, drop and font are not used here.

## Logo

Murtadha's "Ferro" wordmark, printed in red with worn edges.

| File | Use |
|---|---|
| `logo-white.svg` | The original, for other colours and backgrounds |
| `logo.svg` | Large sizes, print and web |
| `logo-small.svg` | Below about 40 px high, with clean edges |
| `icon.svg`, `icon-1024.png` | The F on a red stamp, for stores and social media |
| `icon-256.png`, `ferro.ico` | Window and Windows icon |
| `cover.png` | Top of the readme |
| `social.png` | The picture GitHub shows for shared links |
| `badges/` | The small signs under the cover, and the download button |
| `cards/` | The four pictures of what Ferro does, in the readme |
| `strip.png` | The band of dots between the parts of the readme |
| `screens/` | The window of Ferro with example drives. `ferro.png` moves |

Do not stretch it or give the letters different colours.
Run `node make-brand.js` to rebuild everything except `logo-white.svg`. It uses Microsoft Edge to draw the pictures. `node make-cover.js` does the same for the covers, the badges, the cards and the strip. The drawing itself is in `cover.js`, `badges.js` and `cards.js`. To change a number on a badge, change it in `make-cover.js` and run that again.

The covers, badges and cards are the only place with this look: a red sky and a hard drive, shaded with square dots, and the logo in white squares.

## The window

Small: 520 by 264, always black. Three steps: **pick image**, **select USB**, **finish**. Each step is one button.
Cloning has the same three: **copy from**, **copy to**, **finish**. So have a backup, **back up**, **save to**, **finish**, and putting it back, **pick backup**, **restore to**, **finish**. The words "image", "clone" and "backup" next to the logo switch between them.
On the Ferro USB the screen is black, with the logo above the same small window.

| Theme | What it looks like |
|---|---|
| Tape (the first choice) | Three rows. A strip of red tape slides to the next step and fills while it writes |
| Sentence | "write [image] to [USB]", with a bar below |
| Full sentence | "write [image] to [USB] and [finish]". The last word fills |
| Big stamp | One big button at a time |

The same rules hold in every theme:

- Red with black words can be clicked, or is done. Stripes mean not yet.
- Red fills the stripes while writing. White fills the red while checking.
- Finished is a stamp that comes down hard and stays tilted.
- Edges shiver only while something works or the mouse is over it. Otherwise nothing moves.
- When Windows is set to show no animations, everything stands still.

## Colours

| Role | Colour |
|---|---|
| Background, words on red | `#0A0A0A` |
| Red | `#DC1F3A` |
| Red under the mouse | `#EC3450` |
| Small red words on black | `#F0465E` |
| Text, and the fill while checking | `#F4F2F0` |
| Quiet text | `#9A9692` |
| Steps that cannot be used yet | `#7C7874` |
| Stripes | `#3A3735` |

## Type

Cascadia Mono, built into the app. Stamps are bold capitals. Everything else is small letters, except names and full sentences.
