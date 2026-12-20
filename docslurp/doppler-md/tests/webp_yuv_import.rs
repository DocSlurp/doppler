//! Pins the bytes of lossy and lossless WebP crops: the encoder imports RGB straight into YUV for lossy files (the vendored
//! `webp` crate, docslurp/vendor/webp/PATCHED.md) and must write the same file as the RGB -> ARGB -> YUV path it replaced.
//! The digests were taken from the unpatched crate. A change of libwebp or of its settings changes them on purpose: rerun
//! with `WEBP_GOLDEN_PRINT=1 cargo test --test webp_yuv_import -- --nocapture` and review the new digests.

use doppler_md::extract::encode::{Effort, Raster, encode_with};
use sha2::{Digest, Sha256};

/// A deterministic picture: smooth gradients under a block pattern, with noise of a given strength.
fn picture(width: u32, height: u32, noise: u32, grey: bool) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64 ^ u64::from(width) << 32 ^ u64::from(height);
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut out = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            let base = ((x * 255 / width.max(1)) + (y * 255 / height.max(1))) / 2;
            let block = if (x / 8 + y / 8) % 2 == 0 { 24 } else { 0 };
            let n = if noise == 0 { 0 } else { (next() % u64::from(noise)) as u32 };
            let v = (base + block + n).min(255) as u8;
            if grey {
                out.extend_from_slice(&[v, v, v]);
            } else {
                out.extend_from_slice(&[v, (255 - v) / 2 + (x % 7) as u8, ((x ^ y) % 251) as u8]);
            }
        }
    }
    out
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn cases() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let shapes: [(u32, u32, u32, bool); 6] = [
        (1, 1, 0, false),
        (33, 17, 9, false),
        (255, 129, 30, true),
        (320, 200, 0, true),
        (301, 297, 60, false),
        (640, 480, 12, true),
    ];
    for (w, h, noise, grey) in shapes {
        let rgb = picture(w, h, noise, grey);
        let modes: [(&str, Raster, Effort); 5] = [
            ("lossy q25 m4", Raster::WebpLossy(25), Effort::default()),
            ("lossy q75 m4", Raster::WebpLossy(75), Effort::default()),
            ("lossy q90 m2", Raster::WebpLossy(90), Effort { lossy_method: 2, ..Effort::default() }),
            ("lossy q90 m6", Raster::WebpLossy(90), Effort { lossy_method: 6, ..Effort::default() }),
            ("lossless", Raster::WebpLossless, Effort::default()),
        ];
        for (name, raster, effort) in modes {
            let bytes = encode_with(&rgb, w, h, raster, effort).expect("encode");
            out.push((format!("{w}x{h} n{noise} {} {name}", if grey { "grey" } else { "rgb" }), digest(&bytes)));
        }
    }
    out
}

const GOLDEN: &[&str] = &[
    "0806c6c209d850926041cde07d445c013ef9172f31757bffce464a77e8e71c35", // 1x1 n0 rgb lossy q25 m4
    "d9b99c90e1f5bfa2229e6eaf600dc15f1e28316f64667eaa1021f780c5895284", // 1x1 n0 rgb lossy q75 m4
    "4645bd4e6142ef2bda9455e97f2fc8c9e2a5782aa5a99ed8bba9dc484dd01618", // 1x1 n0 rgb lossy q90 m2
    "edebe2d87ee9265820764119e7f971313cb7465d92927e54d3e4568b423bf999", // 1x1 n0 rgb lossy q90 m6
    "93510cd0ac353d2d089837a57ad6fcc5bb8b5316a334c98e612e16e0ac3a335a", // 1x1 n0 rgb lossless
    "1f2aedbc5a0d3484714e142510b8ad6c6da43793f5a73d1306a494876ac983be", // 33x17 n9 rgb lossy q25 m4
    "b1f707b264b19826f587dbf495715ac62faf1bdffdb084d10377b9f53a5489d5", // 33x17 n9 rgb lossy q75 m4
    "c3533dd0acb937cfb9ca69331ba9e77fff6c794227d6296e2989617438695e37", // 33x17 n9 rgb lossy q90 m2
    "4d93e0bfe5ea9597b4e9968c9bb436d1c3e56bf66538f497b845aca454551b66", // 33x17 n9 rgb lossy q90 m6
    "d2dda9e0a29349d044fcc039439db7575572f9dcb38b3dfe7c2d054fccb3a7c4", // 33x17 n9 rgb lossless
    "3417b4b17668f516587d8a219677428958f118d8ad27459a5e5901b73f1d8df2", // 255x129 n30 grey lossy q25 m4
    "d30e2266676b1722409532669b4b35bb0de5e7709620f595c9ff5c6564778bd5", // 255x129 n30 grey lossy q75 m4
    "d7918af461b7b1cdad84cbcd26704bac090a133b073611b6ee5659a425fde5b2", // 255x129 n30 grey lossy q90 m2
    "2c833ba59ea182dcb76eeaf90679cb39cf4576828282c9916bd879127409cf26", // 255x129 n30 grey lossy q90 m6
    "1226758c7acd2d265f91b074252eb736983ce4afd7002f97f998c4fbb19268c3", // 255x129 n30 grey lossless
    "640ec974112f1051a0a61f3e609a3a15e589707c04572805027b9f06aacf6b2c", // 320x200 n0 grey lossy q25 m4
    "9a4185d0babea336658da2a2c5ba45911da45c03e2006b7808aae1706e12ea47", // 320x200 n0 grey lossy q75 m4
    "ee93c3c5cb42bbb64fde0bae07f28395144f762c2e1a731b1ec72a6dbb2cdef6", // 320x200 n0 grey lossy q90 m2
    "7ecf25dfa01bebc71378d548325079042dbe566f3add8e2477c65106c7e921aa", // 320x200 n0 grey lossy q90 m6
    "b82d61f4ab10a1e1f7da58dc9aa764def0e8cd17af79b3b5bb27a6cef80e90b4", // 320x200 n0 grey lossless
    "82e67343109f13b3d7acd4ce6218dfee7c92035bdc57dca962f4eb03630d6f8c", // 301x297 n60 rgb lossy q25 m4
    "d699e3d616e85d5b98eb3f55d316a91c11bb96a260b8b66e17ca7256c471b508", // 301x297 n60 rgb lossy q75 m4
    "60a31eabb8e0112fd5db5cb3020a2b4617e0386efc93a6238828f6e8af9e8dae", // 301x297 n60 rgb lossy q90 m2
    "a2611124e695646d0d1d2f2ded9880a54922c11ffb971badc402eed26d798531", // 301x297 n60 rgb lossy q90 m6
    "e8d7674ab931ea0229c1028974b3ee2ae093596052a3478ba4b99c61bf66ad05", // 301x297 n60 rgb lossless
    "2056b5588cd9743183404d776ed3e6ece78dca5c074a5c9183747a1870c91e80", // 640x480 n12 grey lossy q25 m4
    "42883121c44b0301db069540499e877dbdd5012fe16fd7c2b5bf89af3f04152b", // 640x480 n12 grey lossy q75 m4
    "68542b22c23d613b081cc75a1b968fa2d5953390dd52c6c123ed748ae825c0f5", // 640x480 n12 grey lossy q90 m2
    "8dc257e6006a427089ffb83b6d40ce326d8713dc55cfa6e229e0d1a2a37d3117", // 640x480 n12 grey lossy q90 m6
    "bc22cc53a20cd9d89804f745e593ece1a515815c2cf10dd92a9afc8c34609ea5", // 640x480 n12 grey lossless
];

#[test]
fn webp_bytes_are_unchanged() {
    let cases = cases();
    if std::env::var_os("WEBP_GOLDEN_PRINT").is_some() {
        for (name, d) in &cases {
            println!("    \"{d}\", // {name}");
        }
        return;
    }
    assert_eq!(cases.len(), GOLDEN.len(), "golden table out of date");
    for ((name, got), want) in cases.iter().zip(GOLDEN) {
        assert_eq!(got, want, "{name}");
    }
}
