# edom's logo

𐤀𐤃𐤌, edom in Phoenician letters (alf, delt, mem), read right to left: the 𐤀 at the
right is read first. Each letter has its own colour.

| | 𐤀 alf | 𐤃 delt | 𐤌 mem | ground |
|---|---|---|---|---|
| sunset (the default) | `#FF5D5D` | `#FFB238` | `#3DD6C6` | `#1E1B2E` |
| purple | `#E8A400` | `#FF5DA2` | `#7B6CFF` | `#FFF7EC` |

- `edom-icon-*.svg`: the app icon, the letters on two lines (𐤀𐤃, then 𐤌), on Apple's icon
  grid: an 824 px squircle (superellipse corners) centred in 1024, with a soft shadow.
- `edom-icon-small-*.svg`: the 𐤀 alone, for 16 and 32 px, where three letters cannot be
  read.
- `edom-wordmark-*.svg`: the word on one line, transparent; `-on-background`: on its
  ground.
- `edom-*.icns`: the macOS icon (the 𐤀 alone at 16 and 32 px, the square icon from 64 px).
  `scripts/make-app.sh` puts `edom-sunset.icns` in the bundle.

The letters are the outlines of Noto Sans Phoenician (Google, SIL Open Font License 1.1)
with a round stroke of 60 font units added, drawn as SVG paths. The OFL covers the font
itself, not artwork made with it (OFL FAQ, "documents and artwork"), so these files are
edom's own, under the project's licence; no font file is included.
