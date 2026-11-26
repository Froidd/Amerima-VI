//! Turns a title's image into something the Windows loader maps but does
//! not run. Pure byte manipulation, so it is testable on any host.

use victory_pe::layout::{self, dir, dll_flags, file_flags};
use victory_pe::{ImageInfo, PeError};

#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    #[error(transparent)]
    Pe(#[from] PeError),
    #[error("cannot patch image: {0}")]
    Patch(&'static str),
}

/// A patched copy of an image plus everything we need from the original.
#[derive(Debug, Clone)]
pub struct PreparedImage {
    /// Parsed from the *original* bytes: imports, TLS callbacks and entry
    /// point as the title expects them.
    pub info: ImageInfo,
    /// The patched bytes to hand to the Windows loader.
    pub bytes: Vec<u8>,
    /// BLAKE3 of the original bytes: identifies the exact build.
    pub original_hash: blake3::Hash,
    /// BLAKE3 of the title-code patches applied ([`PreparedImage::patch`]),
<<<<<<< HEAD
    /// if any: part of the copy's file name, so a patched copy and the
    /// plain one never stand in for each other.
=======
    /// if any. Part of the copy's file name, so a copy with patches and the
    /// plain one never stand in for each other in the images folder.
>>>>>>> nvidia-lowmem
    pub patched: Option<blake3::Hash>,
}

impl PreparedImage {
<<<<<<< HEAD
    /// File name for the patched copy, unique per original build (and per
    /// set of title-code patches).
    pub fn file_name(&self) -> String {
        match &self.patched {
            None => format!("victory-image-{}.dll", &self.original_hash.to_hex()[..16]),
            Some(p) => format!(
                "victory-image-{}-p{}.dll",
                &self.original_hash.to_hex()[..16],
                &p.to_hex()[..8]
            ),
        }
    }

    /// Changes title code: each patch is (RVA, the bytes expected there,
    /// the bytes to write). Every expected run is checked before anything
    /// is written, so a patch made for another build of the title changes
    /// nothing and is an error.
    pub fn patch(&mut self, patches: &[(u32, Vec<u8>, Vec<u8>)]) -> Result<(), PrepareError> {
        let mut at = Vec::with_capacity(patches.len());
=======
    /// File name for the prepared copy, unique per original build and per
    /// set of title-code patches.
    pub fn file_name(&self) -> String {
        let build = &self.original_hash.to_hex()[..16];
        match &self.patched {
            None => format!("victory-image-{build}.dll"),
            Some(p) => format!("victory-image-{build}-p{}.dll", &p.to_hex()[..8]),
        }
    }

    /// Changes title code in the copy: each patch is (RVA, the bytes that
    /// must be there, the bytes to write in their place). Every expected
    /// run is checked before anything is written, so a set made for another
    /// build of the title changes nothing and is an error. A run must lie
    /// within one section's file-backed bytes, and old and new must have the
    /// same, non-zero length. Patches of one set must not overlap (each is
    /// checked against the original bytes).
    pub fn patch(&mut self, patches: &[(u32, Vec<u8>, Vec<u8>)]) -> Result<(), PrepareError> {
        let mut at: Vec<(usize, usize)> = Vec::with_capacity(patches.len());
>>>>>>> nvidia-lowmem
        for (rva, old, new) in patches {
            if old.len() != new.len() || new.is_empty() {
                return Err(PrepareError::Patch(
                    "a title patch's old and new bytes differ in length",
                ));
            }
<<<<<<< HEAD
=======
            let len = new.len();
>>>>>>> nvidia-lowmem
            let offset = self
                .info
                .rva_to_file_offset(*rva)
                .ok_or(PrepareError::Patch(
                    "a title patch's RVA is not file-backed",
                ))? as usize;
<<<<<<< HEAD
            if self.bytes.get(offset..offset + old.len()) != Some(old.as_slice()) {
=======
            // The whole run within the file-backed bytes of its section.
            let inside = self.info.sections.iter().any(|s| {
                let backed = match s.virtual_size {
                    0 => s.file_size,
                    vs => vs.min(s.file_size),
                };
                *rva >= s.rva
                    && u64::from(*rva) + len as u64 <= u64::from(s.rva) + u64::from(backed)
            });
            if !inside {
                return Err(PrepareError::Patch(
                    "a title patch runs past its section's file-backed bytes",
                ));
            }
            if self.bytes.get(offset..offset + len) != Some(old.as_slice()) {
>>>>>>> nvidia-lowmem
                return Err(PrepareError::Patch(
                    "a title patch's expected bytes are not there (another build?)",
                ));
            }
<<<<<<< HEAD
            at.push(offset);
        }
        let mut id = blake3::Hasher::new();
        for ((rva, old, new), offset) in patches.iter().zip(at) {
            self.bytes[offset..offset + new.len()].copy_from_slice(new);
=======
            if at.iter().any(|&(o, l)| offset < o + l && o < offset + len) {
                return Err(PrepareError::Patch("two title patches overlap"));
            }
            at.push((offset, len));
        }
        // A base relocation inside a patch would add the load delta to our
        // code when the copy is mapped away from its preferred base.
        if !patches.is_empty() {
            let relocated = dir64_relocations(&self.bytes, &self.info);
            for (rva, _, new) in patches {
                let end = u64::from(*rva) + new.len() as u64;
                if relocated.iter().any(|&(_, target)| {
                    u64::from(target) < end && u64::from(*rva) < u64::from(target) + 8
                }) {
                    return Err(PrepareError::Patch(
                        "a title patch covers bytes the loader relocates",
                    ));
                }
            }
        }
        let mut id = blake3::Hasher::new();
        if let Some(before) = &self.patched {
            id.update(before.as_bytes());
        }
        for ((rva, old, new), (offset, len)) in patches.iter().zip(at) {
            self.bytes[offset..offset + len].copy_from_slice(new);
>>>>>>> nvidia-lowmem
            id.update(&rva.to_le_bytes());
            id.update(old);
            id.update(new);
        }
<<<<<<< HEAD
        self.patched = Some(id.finalize());
=======
        if !patches.is_empty() {
            self.patched = Some(id.finalize());
        }
>>>>>>> nvidia-lowmem
        Ok(())
    }
}

/// Produces the patched copy. The changes are:
///
/// * `IMAGE_FILE_DLL` set, entry point cleared: the OS maps it like a DLL
///   and calls nothing;
/// * import directory points to its empty terminator and the bound-import
///   directory is cleared: we bind the original slots using `info.imports`;
/// * TLS callback pointer cleared: the OS still allocates static TLS for
///   the image, but callbacks only run when we call them (after binding);
///   its base relocation is made a no-op so the 0 survives a rebase;
/// * `FORCE_INTEGRITY` cleared, checksum zeroed: the copy is unsigned.
pub fn prepare(original: &[u8]) -> Result<PreparedImage, PrepareError> {
    let info = ImageInfo::parse(original)?;
    let mut bytes = original.to_vec();

    let fh = layout::file_header_offset(&bytes).ok_or(PrepareError::Patch("no file header"))?;
    let opt =
        layout::optional_header_offset(&bytes).ok_or(PrepareError::Patch("no optional header"))?;

    let characteristics = info.characteristics | file_flags::DLL;
    write_u16(
        &mut bytes,
        fh + layout::FILE_HEADER_CHARACTERISTICS,
        characteristics,
    )?;
    write_u32(&mut bytes, opt + layout::OPT_ADDRESS_OF_ENTRY_POINT, 0)?;
    write_u32(&mut bytes, opt + layout::OPT_CHECKSUM, 0)?;
    let dll_characteristics = info.dll_characteristics & !dll_flags::FORCE_INTEGRITY;
    write_u16(
        &mut bytes,
        opt + layout::OPT_DLL_CHARACTERISTICS,
        dll_characteristics,
    )?;

    // Windows 10 assigns static TLS to the prepared DLL when its empty
    // import table is present. The parser has already walked one descriptor
    // per module up to the null terminator, regardless of the recorded Size.
    if let Some(at) = layout::data_directory_offset(&bytes, dir::IMPORT) {
        let rva = layout::read_u32(&bytes, at).ok_or(PrepareError::Patch("no import RVA"))?;
        if rva != 0 {
            let terminator = u32::try_from(info.imports.len())
                .ok()
                .and_then(|count| count.checked_mul(IMPORT_DESCRIPTOR_SIZE))
                .and_then(|offset| rva.checked_add(offset))
                .ok_or(PrepareError::Patch("import terminator RVA overflow"))?;
            write_u32(&mut bytes, at, terminator)?;
            write_u32(&mut bytes, at + 4, IMPORT_DESCRIPTOR_SIZE)?;
        }
    }
    if let Some(at) = layout::data_directory_offset(&bytes, dir::BOUND_IMPORT) {
        write(&mut bytes, at, &[0; layout::DATA_DIRECTORY_SIZE])?;
    }

    if let Some(tls) = &info.tls
        && tls.callbacks_va != 0
    {
        let at = info
            .rva_to_file_offset(tls.directory_rva)
            .ok_or(PrepareError::Patch("TLS directory is not file-backed"))?;
        write_u64(
            &mut bytes,
            at as usize + layout::TLS64_ADDRESS_OF_CALLBACKS,
            0,
        )?;
        // The field's base relocation would turn the 0 into `delta` whenever
        // the loader maps the copy away from its preferred base (Wine always
        // does for DYNAMIC_BASE images), and the loader then reads callbacks
        // from there. Make that entry a no-op.
        let field_rva = tls.directory_rva + layout::TLS64_ADDRESS_OF_CALLBACKS as u32;
        for (entry, target) in dir64_relocations(&bytes, &info) {
            if target == field_rva {
                write_u16(&mut bytes, entry, 0)?; // IMAGE_REL_BASED_ABSOLUTE
            }
        }
    }

    Ok(PreparedImage {
        info,
        bytes,
        original_hash: blake3::hash(original),
        patched: None,
    })
}

/// Size of an IMAGE_IMPORT_DESCRIPTOR in the PE file.
const IMPORT_DESCRIPTOR_SIZE: u32 = 20;

/// Every `IMAGE_REL_BASED_DIR64` base relocation: (file offset of its entry,
/// RVA it patches). Empty if the image has no readable relocation table.
fn dir64_relocations(bytes: &[u8], info: &ImageInfo) -> Vec<(usize, u32)> {
    const DIR64: u16 = 10;
    let mut out = Vec::new();
    let Some(d) = layout::data_directory_offset(bytes, dir::BASERELOC) else {
        return out;
    };
    let (Some(rva), Some(size)) = (layout::read_u32(bytes, d), layout::read_u32(bytes, d + 4))
    else {
        return out;
    };
    let Some(start) = info.rva_to_file_offset(rva).filter(|_| size != 0) else {
        return out;
    };
    let (mut at, end) = (start as usize, start as usize + size as usize);
    while at + 8 <= end {
        let (Some(page), Some(block)) =
            (layout::read_u32(bytes, at), layout::read_u32(bytes, at + 4))
        else {
            break;
        };
        let block = block as usize;
        if block < 8 || at + block > end {
            break;
        }
        for entry in (at + 8..at + block).step_by(2) {
            let Some(e) = bytes.get(entry..entry + 2) else {
                break;
            };
            let e = u16::from_le_bytes([e[0], e[1]]);
            if e >> 12 == DIR64 {
                out.push((entry, page + u32::from(e & 0xFFF)));
            }
        }
        at += block;
    }
    out
}

fn write_u16(bytes: &mut [u8], at: usize, v: u16) -> Result<(), PrepareError> {
    write(bytes, at, &v.to_le_bytes())
}
fn write_u32(bytes: &mut [u8], at: usize, v: u32) -> Result<(), PrepareError> {
    write(bytes, at, &v.to_le_bytes())
}
fn write_u64(bytes: &mut [u8], at: usize, v: u64) -> Result<(), PrepareError> {
    write(bytes, at, &v.to_le_bytes())
}
fn write(bytes: &mut [u8], at: usize, v: &[u8]) -> Result<(), PrepareError> {
    bytes
        .get_mut(at..at + v.len())
        .ok_or(PrepareError::Patch("header field outside of file"))?
        .copy_from_slice(v);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_own_test_binary() {
        let original = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let prepared = prepare(&original).unwrap();
        assert!(!prepared.info.is_dll(), "info describes the original");
        assert!(prepared.info.import_count() > 0);

        let patched = ImageInfo::parse(&prepared.bytes).unwrap();
        assert!(patched.is_dll());
        assert_eq!(patched.entry_rva, 0);
        assert!(patched.imports.is_empty());
        assert_eq!(patched.dll_characteristics & dll_flags::FORCE_INTEGRITY, 0);
        if let Some(tls) = &patched.tls {
            assert_eq!(tls.callbacks_va, 0);
            let field = tls.directory_rva + layout::TLS64_ADDRESS_OF_CALLBACKS as u32;
            assert!(
                dir64_relocations(&prepared.bytes, &patched)
                    .iter()
                    .all(|&(_, target)| target != field),
                "the cleared callback pointer must not be relocated"
            );
        }
        // Nothing else moved: same sections, same size.
        assert_eq!(patched.sections.len(), prepared.info.sections.len());
        assert_eq!(prepared.bytes.len(), original.len());
    }

    #[test]
    fn keeps_iat_slots_when_import_size_excludes_the_terminator() {
        let mut original = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let info = ImageInfo::parse(&original).unwrap();
        let directory = layout::data_directory_offset(&original, dir::IMPORT).unwrap();
        // This linker layout counts the descriptors for real modules only.
        let descriptor_bytes = u32::try_from(info.imports.len()).unwrap() * IMPORT_DESCRIPTOR_SIZE;
        write_u32(&mut original, directory + 4, descriptor_bytes).unwrap();
        let prepared = prepare(&original).unwrap();
        let empty = layout::read_u32(&prepared.bytes, directory).unwrap();
        assert_eq!(
            empty,
            layout::read_u32(&original, directory).unwrap() + descriptor_bytes
        );
        assert_eq!(
            layout::read_u32(&prepared.bytes, directory + 4),
            Some(IMPORT_DESCRIPTOR_SIZE)
        );
        let at = info.rva_to_file_offset(empty).unwrap() as usize;
        assert_eq!(
            &prepared.bytes[at..at + IMPORT_DESCRIPTOR_SIZE as usize],
            &[0; 20]
        );
        let iat = layout::data_directory_offset(&original, dir::IAT).unwrap();
        assert_eq!(
            &prepared.bytes[iat..iat + layout::DATA_DIRECTORY_SIZE],
            &original[iat..iat + layout::DATA_DIRECTORY_SIZE]
        );
        assert_eq!(prepared.info.import_count(), info.import_count());
        for module in &prepared.info.imports {
            for entry in &module.entries {
                let at = info.rva_to_file_offset(entry.iat_slot_rva).unwrap() as usize;
                assert_eq!(&prepared.bytes[at..at + 8], &original[at..at + 8]);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_assigns_static_tls_to_a_prepared_dll() {
        // Model a title DLL using our own linked image. Loading a DLL leaves
        // its assigned index intact; the executable-specific redirect resets it.
        let mut original = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let flags =
            layout::file_header_offset(&original).unwrap() + layout::FILE_HEADER_CHARACTERISTICS;
        let characteristics =
            ImageInfo::parse(&original).unwrap().characteristics | file_flags::DLL;
        write_u16(&mut original, flags, characteristics).unwrap();
        let prepared = prepare(&original).unwrap();
        let info = &prepared.info;
        let tls = info.tls.as_ref().expect("the test binary uses static TLS");
        let directory = info.rva_to_file_offset(tls.directory_rva).unwrap() as usize;
        let index_va = layout::read_u64(&original, directory + 16).unwrap();
        let index_rva = index_va.checked_sub(info.image_base).unwrap();
        assert!(index_rva + 4 <= u64::from(info.size_of_image));

        let folder = tempfile::tempdir().unwrap();
        let image = crate::load(&prepared, folder.path()).unwrap();
        // SAFETY: the mapped test image contains the checked DWORD above.
        let assigned =
            unsafe { ((image.base() + index_rva as usize) as *const u32).read_unaligned() };
        // SAFETY: the prepared DLL has never been attached or given to a caller.
        unsafe { image.unload() };
        assert_ne!(
            assigned, 0,
            "the process executable already owns TLS slot zero"
        );
    }

    #[test]
    fn file_name_is_stable_per_build() {
        let original = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let a = prepare(&original).unwrap();
        let b = prepare(&original).unwrap();
        assert_eq!(a.file_name(), b.file_name());
    }

<<<<<<< HEAD
=======
    /// After fxceless/victory-fork#798's test of the same name, with the
    /// checks this tree adds (section ends, overlaps, relocations).
>>>>>>> nvidia-lowmem
    #[test]
    fn title_patches_check_before_they_write() {
        let original = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let mut prepared = prepare(&original).unwrap();
        let plain = prepared.file_name();
<<<<<<< HEAD
        let section = prepared.info.sections[0].clone();
        let rva = section.rva + 16;
        let at = prepared.info.rva_to_file_offset(rva).unwrap() as usize;
        let old = prepared.bytes[at..at + 4].to_vec();
        let new: Vec<u8> = old.iter().map(|b| !b).collect();

        // Wrong expected bytes (another build): an error, nothing written.
        let before = prepared.bytes.clone();
        let wrong = (rva, new.clone(), old.clone());
=======
        let relocated = dir64_relocations(&prepared.bytes, &prepared.info);
        let free = |rva: u32| !relocated.iter().any(|&(_, t)| t < rva + 4 && rva < t + 8);
        let section = prepared.info.sections[0].clone();
        let rva = (section.rva + 16..section.rva + 4096)
            .find(|&r| free(r) && free(r + 8))
            .expect("four bytes no relocation touches");
        let at = prepared.info.rva_to_file_offset(rva).unwrap() as usize;
        let old = prepared.bytes[at..at + 4].to_vec();
        let new: Vec<u8> = old.iter().map(|b| !b).collect();
        let before = prepared.bytes.clone();

        // Wrong expected bytes in the second patch (another build): an
        // error, and the first, correct one is not written either.
        let wrong = (rva + 8, new.clone(), old.clone());
>>>>>>> nvidia-lowmem
        assert!(
            prepared
                .patch(&[(rva, old.clone(), new.clone()), wrong])
                .is_err()
        );
        assert_eq!(prepared.bytes, before);
        assert_eq!(prepared.file_name(), plain);
<<<<<<< HEAD
        assert!(prepared.patch(&[(rva, old.clone(), vec![0])]).is_err());
=======
        // Lengths that differ, an empty patch, two that overlap, one that
        // leaves its section, one over a relocated pointer: all refused.
        assert!(prepared.patch(&[(rva, old.clone(), vec![0])]).is_err());
        assert!(prepared.patch(&[(rva, vec![], vec![])]).is_err());
        let two = (rva + 2, old[2..].to_vec(), new[2..].to_vec());
        assert!(
            prepared
                .patch(&[(rva, old.clone(), new.clone()), two])
                .is_err()
        );
        let backed = section.virtual_size.min(section.file_size);
        let end = section.rva + backed - 2;
        let tail = prepared.info.rva_to_file_offset(end).unwrap() as usize;
        let tail = prepared.bytes[tail..tail + 2].to_vec();
        let past = [tail.clone(), vec![0, 0]].concat();
        assert!(
            prepared
                .patch(&[(end, past.clone(), past.iter().map(|b| !b).collect())])
                .is_err()
        );
        if let Some(&(_, target)) = relocated.first() {
            let o = prepared.info.rva_to_file_offset(target).unwrap() as usize;
            let old = prepared.bytes[o..o + 8].to_vec();
            let new = old.iter().map(|b| !b).collect();
            assert!(prepared.patch(&[(target, old, new)]).is_err());
        }
        assert_eq!(prepared.bytes, before);
        assert_eq!(prepared.file_name(), plain);
>>>>>>> nvidia-lowmem

        prepared.patch(&[(rva, old.clone(), new.clone())]).unwrap();
        assert_eq!(&prepared.bytes[at..at + 4], new.as_slice());
        let patched = prepared.file_name();
        assert_ne!(patched, plain, "a patched copy has a file name of its own");
        assert!(patched.starts_with(plain.trim_end_matches(".dll")));
<<<<<<< HEAD
=======
        // The same patches on another copy give the same name; others not.
        let mut again = prepare(&original).unwrap();
        again.patch(&[(rva, old.clone(), new.clone())]).unwrap();
        assert_eq!(again.file_name(), patched);
        let mut other = prepare(&original).unwrap();
        let half = [new[0], new[1], old[2], old[3]].to_vec();
        other.patch(&[(rva, old, half)]).unwrap();
        assert_ne!(other.file_name(), patched);
        assert_ne!(other.file_name(), plain);
>>>>>>> nvidia-lowmem
    }
}
