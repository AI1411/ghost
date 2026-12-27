use std::{io, path::Path};

use crate::domain::{ByteCount, IssueCause, IssueDetail, IssueSource, IssueSubject};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeUsage {
    pub total: ByteCount,
    pub used: ByteCount,
    pub available: ByteCount,
    pub issues: Vec<IssueDetail>,
}

pub fn volume_usage_from_blocks(
    blocks: u64,
    blocks_free: u64,
    blocks_available: u64,
    block_size: u64,
) -> VolumeUsage {
    let mut issues = Vec::new();
    if blocks_free > blocks {
        issues.push(IssueDetail {
            source: IssueSource::Volume,
            operation: "calculate used blocks".to_string(),
            subject: IssueSubject::System("statvfs"),
            cause: IssueCause::InvalidData,
            impact: "free blocks exceed total blocks; used size is clamped to zero".to_string(),
        });
    }

    VolumeUsage {
        total: scale_blocks(blocks, block_size, &mut issues, "total volume size"),
        used: scale_blocks(
            blocks.saturating_sub(blocks_free),
            block_size,
            &mut issues,
            "used volume size",
        ),
        available: scale_blocks(
            blocks_available,
            block_size,
            &mut issues,
            "available volume size",
        ),
        issues,
    }
}

fn scale_blocks(
    blocks: u64,
    block_size: u64,
    issues: &mut Vec<IssueDetail>,
    impact: &str,
) -> ByteCount {
    if block_size == 0 {
        issues.push(IssueDetail {
            source: IssueSource::Volume,
            operation: "convert filesystem blocks".to_string(),
            subject: IssueSubject::System("statvfs"),
            cause: IssueCause::InvalidData,
            impact: format!("{impact} is unknown because the block size is zero"),
        });
        return ByteCount::Unknown;
    }
    match blocks.checked_mul(block_size) {
        Some(bytes) => ByteCount::Exact(bytes),
        None => {
            issues.push(IssueDetail {
                source: IssueSource::Volume,
                operation: "convert filesystem blocks".to_string(),
                subject: IssueSubject::System("statvfs"),
                cause: IssueCause::Overflow,
                impact: format!("{impact} exceeds the representable byte range"),
            });
            ByteCount::AtLeast(u64::MAX)
        }
    }
}

#[allow(clippy::unnecessary_cast)]
pub fn measure_volume(path: &Path) -> io::Result<VolumeUsage> {
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stats = unsafe { stats.assume_init() };
    let fragment_size = stats.f_frsize as u64;
    let block_size = if fragment_size == 0 {
        stats.f_bsize as u64
    } else {
        fragment_size
    };

    Ok(volume_usage_from_blocks(
        stats.f_blocks as u64,
        stats.f_bfree as u64,
        stats.f_bavail as u64,
        block_size,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_blocks_make_used_and_available_independent() {
        let usage = volume_usage_from_blocks(1_000, 700, 650, 4096);

        assert_eq!(usage.total, ByteCount::Exact(4_096_000));
        assert_eq!(usage.used, ByteCount::Exact(1_228_800));
        assert_eq!(usage.available, ByteCount::Exact(2_662_400));
        assert!(usage.issues.is_empty());
    }

    #[test]
    fn zero_total_is_exact_zero() {
        let usage = volume_usage_from_blocks(0, 0, 0, 4096);

        assert_eq!(usage.total, ByteCount::Exact(0));
        assert_eq!(usage.used, ByteCount::Exact(0));
        assert_eq!(usage.available, ByteCount::Exact(0));
    }

    #[test]
    fn zero_unit_makes_values_unknown_without_stopping() {
        let usage = volume_usage_from_blocks(10, 5, 4, 0);

        assert_eq!(usage.total, ByteCount::Unknown);
        assert_eq!(usage.used, ByteCount::Unknown);
        assert_eq!(usage.available, ByteCount::Unknown);
        assert_eq!(usage.issues.len(), 3);
    }

    #[test]
    fn conversion_overflow_is_a_lower_bound() {
        let usage = volume_usage_from_blocks(u64::MAX, 0, 0, 2);

        assert_eq!(usage.total, ByteCount::AtLeast(u64::MAX));
        assert!(usage
            .issues
            .iter()
            .any(|issue| issue.cause == IssueCause::Overflow));
    }

    #[test]
    fn real_volume_can_be_read() {
        let usage = measure_volume(Path::new("/")).expect("statvfs");

        assert!(matches!(usage.total, ByteCount::Exact(_)));
    }
}
