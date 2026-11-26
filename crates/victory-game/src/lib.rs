//! Everything specific to the title: its container formats, build
//! identities, and the hooks we place in its code (located by per-build
//! offsets or byte-pattern signatures). What may and may not be stored here
//! is defined in docs/asset-policy.md.

pub mod sgd5;

/// A specific build of the title executable we know how to run.
#[derive(Debug, Clone, Copy)]
pub struct KnownBuild {
    /// Our own label, e.g. "1.0.0 retail".
    pub label: &'static str,
    /// BLAKE3 of the original executable, hex.
    pub blake3: &'static str,
<<<<<<< HEAD
    /// Changes to its code made before it is mapped.
    pub patches: &'static [CodePatch],
}

/// A change to title code: at `rva`, the bytes `expect` (a short signature
/// checked before anything is written) become `write`, our own code.
#[derive(Debug, Clone, Copy)]
pub struct CodePatch {
    /// Our name for it, as logged.
=======
    /// Changes to its code, made in the prepared copy before it is mapped
    /// (`victory_loader::PreparedImage::patch`; `VICTORY_TITLE_PATCHES=0`
    /// leaves them out).
    pub patches: &'static [CodePatch],
}

/// A change to title code: at `rva` the bytes `expect` (a short signature,
/// checked before anything is written) become `write`, our own code of the
/// same length.
#[derive(Debug, Clone, Copy)]
pub struct CodePatch {
    /// Our name for it, as the run logs it.
>>>>>>> nvidia-lowmem
    pub name: &'static str,
    pub rva: u32,
    pub expect: &'static [u8],
    pub write: &'static [u8],
}

<<<<<<< HEAD
/// `mov eax, 6; ret`: the upscaler a Series X uses.
const UPSCALER_6: &[u8] = &[0xb8, 0x06, 0x00, 0x00, 0x00, 0xc3];

/// Builds we support.
pub const KNOWN_BUILDS: &[KnownBuild] = &[KnownBuild {
    label: "Xbox Series master",
    blake3: "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93",
    // The title picks its upscaler by console: on a Series S with the
    // FidelityFX upscaler's capability, FSR 4 (type 7), else its own
    // (type 6, as on a Series X). FSR 4's output never reaches the screen
    // here (every world frame is black with `--console series-s`), and
    // without its DLL the title divides by zero. Both functions that make
    // the choice return 6, so a Series S runs its own render profile (about
    // 30% fewer milliseconds a frame than a Series X) with the upscaler that
    // works.
=======
/// `mov eax, 6; ret`: the title's own upscaler, the one a Series X uses.
const UPSCALER_OWN: &[u8] = &[0xb8, 0x06, 0x00, 0x00, 0x00, 0xc3];

/// Builds we support.
pub const KNOWN_BUILDS: &[KnownBuild] = &[KnownBuild {
    label: "1.0.2.1 (Xbox Series)",
    blake3: "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93",
    // The title picks its upscaler by the console it believes it is on: on
    // a Series S that reports the FidelityFX upscaler's capability, FSR 4
    // (type 7), in every other case its own (type 6, which a Series X
    // runs). FSR 4's output never reaches the screen under this runtime
    // (its pipelines do not deserialize; with `--console series-s` every
    // world frame was black), and without its DLL the title divides by zero
    // in its wrapper. Both functions that make the choice, the chooser and
    // the copy of it inlined into the per-frame size query, return 6, so a
    // Series S keeps its own lighter render profile with the upscaler that
    // works. Found and measured by Kyle S (fxceless/victory-fork#798): on
    // an RTX 3090 Ti, Series S 6.1-6.4 fps (72-74 ms on the card) against
    // Series X 4.7-4.8 fps (~125 ms), the prologue lit in both. A Series X
    // already takes type 6 there, so it runs as before.
>>>>>>> nvidia-lowmem
    patches: &[
        CodePatch {
            name: "upscaler choice",
            rva: 0x7e_93f0,
<<<<<<< HEAD
            expect: &[0x48, 0x83, 0xec, 0x28, 0x80, 0x3d],
            write: UPSCALER_6,
=======
            // sub rsp, 0x28; cmp byte ptr [rip + ...]
            expect: &[0x48, 0x83, 0xec, 0x28, 0x80, 0x3d],
            write: UPSCALER_OWN,
>>>>>>> nvidia-lowmem
        },
        CodePatch {
            name: "upscaler choice (the per-frame copy)",
            rva: 0x540_0190,
<<<<<<< HEAD
            expect: &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b],
            write: UPSCALER_6,
=======
            // sub rsp, 0x28; mov r64, ...
            expect: &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b],
            write: UPSCALER_OWN,
>>>>>>> nvidia-lowmem
        },
    ],
}];

/// Looks up a build by the BLAKE3 hash of its executable.
pub fn identify(blake3_hex: &str) -> Option<&'static KnownBuild> {
    KNOWN_BUILDS
        .iter()
        .find(|b| b.blake3.eq_ignore_ascii_case(blake3_hex))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_builds_are_well_formed() {
        for build in KNOWN_BUILDS {
            assert_eq!(build.blake3.len(), 64);
            assert!(build.blake3.bytes().all(|b| b.is_ascii_hexdigit()));
            assert_eq!(
                identify(&build.blake3.to_uppercase()).map(|b| b.label),
                Some(build.label)
            );
<<<<<<< HEAD
            for patch in build.patches {
                assert!(!patch.write.is_empty(), "{}", patch.name);
                assert_eq!(patch.expect.len(), patch.write.len(), "{}", patch.name);
=======
            for (i, patch) in build.patches.iter().enumerate() {
                assert!(!patch.write.is_empty(), "{}", patch.name);
                assert_eq!(patch.expect.len(), patch.write.len(), "{}", patch.name);
                assert_ne!(patch.expect, patch.write, "{}", patch.name);
                // No two patches of a build overlap: each one checks bytes
                // that no other one writes.
                for other in &build.patches[i + 1..] {
                    let end = |p: &CodePatch| p.rva + p.write.len() as u32;
                    let disjoint = end(patch) <= other.rva || end(other) <= patch.rva;
                    assert!(disjoint, "{} and {} overlap", patch.name, other.name);
                }
>>>>>>> nvidia-lowmem
            }
        }
        assert!(identify("00").is_none());
    }
}
