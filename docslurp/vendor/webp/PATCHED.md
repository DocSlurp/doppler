# webp 0.3.1 with a lossy YUV import (DocSlurp patch)

Upstream: https://github.com/jaredforth/webp (crates.io `webp` 0.3.1, MIT OR Apache-2.0). Files other than the two below
are unchanged, minus the examples, assets and the dev-dependency on `image`.

`new_picture` sets `picture.use_argb = 1` for every encode, so a lossy encode imports the RGB crop into a 4-byte ARGB plane
and `WebPEncode` converts that to YUV420. With `use_argb = 0` for lossy encodes, `WebPPictureImportRGB` writes the YUV planes
directly and the ARGB copy is never allocated (pdftomarkdown peak RSS -18 to -36% on image-heavy pages, unchanged on text-heavy ones; CPU unchanged within
noise). The lossless
encoder needs ARGB and keeps it, as does the animation encoder. The output is byte for byte the same: `WebPEncode` runs the
same `ImportYUVAFromRGBA` (dithering 0) on an ARGB picture when `preprocessing == 0` and `use_sharp_yuv == 0`, both defaults
and both what doppler-md sets. `doppler-md/tests/webp_yuv_import.rs` pins the encoded bytes.

- `src/encoder.rs`: `new_picture(.., lossless: bool)`, `picture.use_argb = i32::from(lossless)`.
- `src/animation_encoder.rs`: passes `true` (ARGB, as before).

Wired in by `[patch.crates-io]` in `docslurp/doppler-md/Cargo.toml`. Drop the patch when upstream makes the same change.
