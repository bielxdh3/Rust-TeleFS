#![allow(dead_code)] // pure rules reused by the future transfer layer
//! Pure rules from https://core.telegram.org/api/files (checked against the page, Dec 2026).

pub const KIB: u64 = 1024;
pub const MIB: u64 = 1024 * KIB;
/// Largest (and recommended) upload part: 512 KiB. Parts must divide 512 KiB and be a multiple of 1 KiB.
pub const PART_SIZE: u64 = 512 * KIB;
/// `upload_max_fileparts_default` / `_premium` from help.getAppConfig (4000 / 8000 as documented).
pub const MAX_PARTS_DEFAULT: u64 = 4000;
pub const MAX_PARTS_PREMIUM: u64 = 8000;
/// Above this size saveBigFilePart/inputFileBig must be used instead of saveFilePart/inputFile.
pub const BIG_FILE: u64 = 10 * MIB;

#[derive(Debug, PartialEq, Eq)]
pub enum PlanError { Empty, TooManyParts { parts: u64, max: u64 } }

/// (part_size, total_parts). Max file = 4000*512KiB = 2_097_152_000 B (~1.95 GiB) / 8000 parts premium (~3.9 GiB).
pub fn upload_plan(size: u64, premium: bool) -> Result<(u64, u64), PlanError> {
    if size == 0 { return Err(PlanError::Empty); }
    let parts = size.div_ceil(PART_SIZE);
    let max = if premium { MAX_PARTS_PREMIUM } else { MAX_PARTS_DEFAULT };
    if parts > max { return Err(PlanError::TooManyParts { parts, max }); }
    Ok((PART_SIZE, parts))
}

/// Validity of one upload.getFile request (docs: files, "Downloading files").
pub fn valid_get_file(offset: u64, limit: u64, precise: bool) -> bool {
    if limit == 0 { return false; }
    let one_mib_chunk = offset / MIB == (offset + limit - 1) / MIB;
    if precise {
        offset % KIB == 0 && limit % KIB == 0 && limit <= MIB && one_mib_chunk
    } else {
        offset % (4 * KIB) == 0 && limit % (4 * KIB) == 0 && MIB % limit == 0 && one_mib_chunk
    }
}

/// One planned request plus how many leading bytes to drop and how many to keep.
#[derive(Debug, PartialEq, Eq)]
pub struct Fetch { pub offset: u64, pub limit: u64, pub skip: usize, pub take: usize }

/// Split a byte range [offset, offset+len) of a file into non-precise requests on a fixed 512 KiB grid.
/// 512 KiB cells satisfy every rule at once (4 KiB multiple, divide 1 MiB, never cross a 1 MiB boundary),
/// so no `precise` flag is needed, and an aligned cell cache is natural for the read-ahead layer.
pub fn plan_fetches(offset: u64, len: u64, file_size: u64) -> Vec<Fetch> {
    let end = (offset + len).min(file_size);
    let mut out = Vec::new();
    let mut pos = offset;
    while pos < end {
        let cell = pos / PART_SIZE * PART_SIZE;
        let skip = (pos - cell) as usize;
        let take = ((cell + PART_SIZE).min(end) - pos) as usize;
        out.push(Fetch { offset: cell, limit: PART_SIZE, skip, take });
        pos += take as u64;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_limits() {
        assert_eq!(upload_plan(1, false), Ok((PART_SIZE, 1)));
        assert_eq!(upload_plan(MAX_PARTS_DEFAULT * PART_SIZE, false), Ok((PART_SIZE, 4000)));
        assert!(matches!(upload_plan(MAX_PARTS_DEFAULT * PART_SIZE + 1, false), Err(PlanError::TooManyParts { .. })));
        assert_eq!(upload_plan(MAX_PARTS_DEFAULT * PART_SIZE + 1, true), Ok((PART_SIZE, 4001)));
        assert_eq!(upload_plan(0, false), Err(PlanError::Empty));
        assert_eq!(MAX_PARTS_DEFAULT * PART_SIZE, 2_097_152_000);
    }

    #[test]
    fn get_file_rules() {
        assert!(valid_get_file(0, 512 * KIB, false));
        assert!(valid_get_file(MIB, MIB, false));
        assert!(!valid_get_file(0, 3 * 4 * KIB, false)); // 1 MiB not divisible by limit
        assert!(!valid_get_file(KIB, 4 * KIB, false)); // offset not 4 KiB aligned
        assert!(!valid_get_file(MIB - 4 * KIB, 8 * KIB, false)); // crosses 1 MiB boundary
        assert!(valid_get_file(KIB, 3 * KIB, true)); // precise: 1 KiB granularity
        assert!(!valid_get_file(0, MIB + KIB, true)); // precise: limit <= 1 MiB
        assert!(!valid_get_file(MIB - KIB, 2 * KIB, true));
    }

    #[test]
    fn plan_is_always_valid_and_covers_range() {
        let size = 5 * MIB + 123;
        for &(off, len) in &[(0, 1), (0, size), (511 * KIB + 7, 3), (MIB - 1, 2), (5 * MIB, 500), (3 * MIB + 17, 2 * MIB), (size, 10)] {
            let plan = plan_fetches(off, len, size);
            let want = (off + len).min(size).saturating_sub(off);
            assert_eq!(plan.iter().map(|f| f.take as u64).sum::<u64>(), want, "{off}+{len}");
            for f in &plan {
                assert!(valid_get_file(f.offset, f.limit, false), "{f:?}");
                assert!(f.skip as u64 + f.take as u64 <= f.limit);
            }
        }
    }
}
