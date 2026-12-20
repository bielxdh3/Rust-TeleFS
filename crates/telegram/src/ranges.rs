//! Pure rules from core.telegram.org/api/files for uploading and downloading by range.

pub const KIB: u64 = 1024;
pub const MIB: u64 = 1024 * KIB;
/// Upload part size and the fixed download grid: 512 KiB divides 1 MiB, is a multiple of 4 KiB
/// and never crosses a 1 MiB boundary, so one rule set fits every request.
pub const PART_SIZE: u64 = 512 * KIB;
/// `upload_max_fileparts_default` / `_premium`.
pub const MAX_PARTS_DEFAULT: u64 = 4000;
pub const MAX_PARTS_PREMIUM: u64 = 8000;
/// Above this size `saveBigFilePart`/`inputFileBig` must be used.
pub const BIG_FILE: u64 = 10 * MIB;

pub fn max_parts(premium: bool) -> u64 {
    if premium {
        MAX_PARTS_PREMIUM
    } else {
        MAX_PARTS_DEFAULT
    }
}

/// Largest file one message can carry (2,097,152,000 bytes, or 4,194,304,000 premium).
pub fn max_file_size(premium: bool) -> u64 {
    max_parts(premium) * PART_SIZE
}

/// Number of 512 KiB upload parts for `size` bytes, or `None` when empty or over the limit.
pub fn upload_parts(size: u64, premium: bool) -> Option<u32> {
    let parts = size.div_ceil(PART_SIZE);
    (size > 0 && parts <= max_parts(premium)).then_some(parts as u32)
}

/// Validity of one non-precise `upload.getFile` request.
pub fn valid_get_file(offset: u64, limit: u64) -> bool {
    limit > 0
        && offset.is_multiple_of(4 * KIB)
        && limit.is_multiple_of(4 * KIB)
        && MIB.is_multiple_of(limit)
        && offset / MIB == (offset + limit - 1) / MIB
}

/// One request on the grid plus the slice of its answer that is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fetch {
    pub offset: u64,
    pub limit: u64,
    pub skip: usize,
    pub take: usize,
}

/// Cover `[offset, offset + len)` (clamped to `file_size`) with grid-aligned requests.
pub fn plan_fetches(offset: u64, len: u64, file_size: u64) -> Vec<Fetch> {
    let end = offset.saturating_add(len).min(file_size);
    let mut out = Vec::new();
    let mut pos = offset;
    while pos < end {
        let cell = pos / PART_SIZE * PART_SIZE;
        let take = (cell + PART_SIZE).min(end) - pos;
        out.push(Fetch {
            offset: cell,
            limit: PART_SIZE,
            skip: (pos - cell) as usize,
            take: take as usize,
        });
        pos += take;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn upload_limits_match_the_documentation() {
        assert_eq!(max_file_size(false), 2_097_152_000);
        assert_eq!(max_file_size(true), 4_194_304_000);
        assert_eq!(upload_parts(1, false), Some(1));
        assert_eq!(upload_parts(PART_SIZE, false), Some(1));
        assert_eq!(upload_parts(PART_SIZE + 1, false), Some(2));
        assert_eq!(upload_parts(2_097_152_000, false), Some(4000));
        assert_eq!(upload_parts(2_097_152_001, false), None);
        assert_eq!(upload_parts(2_097_152_001, true), Some(4001));
        assert_eq!(upload_parts(0, false), None);
    }

    #[test]
    fn get_file_rules() {
        assert!(valid_get_file(0, 512 * KIB));
        assert!(valid_get_file(MIB, MIB));
        assert!(
            !valid_get_file(0, 12 * KIB),
            "1 MiB is not divisible by the limit"
        );
        assert!(!valid_get_file(KIB, 4 * KIB), "offset not 4 KiB aligned");
        assert!(
            !valid_get_file(MIB - 4 * KIB, 8 * KIB),
            "crosses a 1 MiB boundary"
        );
        assert!(!valid_get_file(0, 0));
    }

    #[test]
    fn plan_handles_edges() {
        assert!(plan_fetches(10, 0, 100).is_empty());
        assert!(plan_fetches(100, 5, 100).is_empty());
        let p = plan_fetches(PART_SIZE - 1, 2, 10 * MIB);
        assert_eq!(p.len(), 2);
        assert_eq!(
            (p[0].skip, p[0].take, p[1].skip, p[1].take),
            (PART_SIZE as usize - 1, 1, 0, 1)
        );
    }

    proptest! {
        #[test]
        fn any_range_is_covered_exactly_by_valid_aligned_requests(
            size in 0u64..(20 * MIB),
            offset in 0u64..(25 * MIB),
            len in 0u64..(8 * MIB),
        ) {
            let plan = plan_fetches(offset, len, size);
            let want = offset.saturating_add(len).min(size).saturating_sub(offset);
            prop_assert_eq!(plan.iter().map(|f| f.take as u64).sum::<u64>(), want);
            let mut pos = offset;
            for f in &plan {
                prop_assert!(valid_get_file(f.offset, f.limit), "{:?}", f);
                prop_assert!(f.skip as u64 + f.take as u64 <= f.limit);
                prop_assert_eq!(f.offset + f.skip as u64, pos, "requests are contiguous");
                pos += f.take as u64;
            }
        }
    }
}
