const MIB: u64 = 1 << 20;
const LOW_RAM_DEVICE_MAX_BYTES: u64 = 4_500_000_000;
const MID_RAM_DEVICE_MAX_BYTES: u64 = 6_500_000_000;
const LOW_RAM_ENGINE_CACHE_BYTES: u64 = 256 * MIB;
const MID_RAM_ENGINE_CACHE_BYTES: u64 = 384 * MIB;
const LOW_AND_MID_RAM_MAX_TILE_SIDE_PX: u32 = 1024;
const LOW_RAM_TILE_CACHE_BYTES: usize = 24 << 20;
const MID_RAM_TILE_CACHE_BYTES: usize = 40 << 20;
const HIGH_RAM_ANDROID_TILE_CACHE_BYTES: usize = 64 << 20;
const LOW_RAM_THUMB_CAP_BYTES: usize = 48 << 20;
const LOW_RAM_THUMB_OPEN_PHOTO_BYTES: usize = 16 << 20;
const MID_RAM_THUMB_CAP_BYTES: usize = 80 << 20;
const MID_RAM_THUMB_OPEN_PHOTO_BYTES: usize = 24 << 20;
const DEFAULT_THUMB_CAP_BYTES: usize = 128 << 20;
const DEFAULT_THUMB_OPEN_PHOTO_BYTES: usize = 32 << 20;
const LOW_RAM_THUMB_LOADER_THREADS: usize = 1;
const MID_RAM_THUMB_LOADER_THREADS: usize = 2;
const DEFAULT_THUMB_LOADER_THREADS: usize = 3;
const LOW_AND_MID_RAM_EXPORT_PHOTOS_AT_ONCE: usize = 1;
const DEFAULT_EXPORT_PHOTOS_AT_ONCE: usize = 2;
const KIB: u64 = 1024;

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn parse_meminfo_total_bytes(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find(|line| line.starts_with("MemTotal:"))?;
    let kib = line
        .strip_prefix("MemTotal:")?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    kib.checked_mul(KIB)
}

#[cfg(target_os = "android")]
pub(crate) fn total_ram_bytes() -> Option<u64> {
    static TOTAL_RAM_BYTES: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *TOTAL_RAM_BYTES.get_or_init(|| {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| parse_meminfo_total_bytes(&s))
    })
}

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn android_engine_cache_budget(total_ram: Option<u64>) -> u64 {
    match total_ram {
        Some(b) if b <= LOW_RAM_DEVICE_MAX_BYTES => LOW_RAM_ENGINE_CACHE_BYTES,
        Some(b) if b <= MID_RAM_DEVICE_MAX_BYTES => MID_RAM_ENGINE_CACHE_BYTES,
        _ => prism_core::engine::PHONE_CACHE_TOTAL,
    }
}

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn android_preferred_tile_side_px(total_ram: Option<u64>) -> u32 {
    match total_ram {
        Some(b) if b <= MID_RAM_DEVICE_MAX_BYTES => LOW_AND_MID_RAM_MAX_TILE_SIDE_PX,
        _ => crate::engine_host::MAX_TILE_SIDE_PX,
    }
}

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn android_tile_cache_budget(total_ram: Option<u64>) -> usize {
    match total_ram {
        Some(b) if b <= LOW_RAM_DEVICE_MAX_BYTES => LOW_RAM_TILE_CACHE_BYTES,
        Some(b) if b <= MID_RAM_DEVICE_MAX_BYTES => MID_RAM_TILE_CACHE_BYTES,
        _ => HIGH_RAM_ANDROID_TILE_CACHE_BYTES,
    }
}

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn android_thumb_budgets(total_ram: Option<u64>) -> (usize, usize) {
    match total_ram {
        Some(b) if b <= LOW_RAM_DEVICE_MAX_BYTES => {
            (LOW_RAM_THUMB_CAP_BYTES, LOW_RAM_THUMB_OPEN_PHOTO_BYTES)
        }
        Some(b) if b <= MID_RAM_DEVICE_MAX_BYTES => {
            (MID_RAM_THUMB_CAP_BYTES, MID_RAM_THUMB_OPEN_PHOTO_BYTES)
        }
        _ => (DEFAULT_THUMB_CAP_BYTES, DEFAULT_THUMB_OPEN_PHOTO_BYTES),
    }
}

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn android_thumb_loader_threads(total_ram: Option<u64>) -> usize {
    match total_ram {
        Some(b) if b <= LOW_RAM_DEVICE_MAX_BYTES => LOW_RAM_THUMB_LOADER_THREADS,
        Some(b) if b <= MID_RAM_DEVICE_MAX_BYTES => MID_RAM_THUMB_LOADER_THREADS,
        _ => DEFAULT_THUMB_LOADER_THREADS,
    }
}

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn android_export_photos_at_once(total_ram: Option<u64>) -> usize {
    match total_ram {
        Some(b) if b > MID_RAM_DEVICE_MAX_BYTES => DEFAULT_EXPORT_PHOTOS_AT_ONCE,
        _ => LOW_AND_MID_RAM_EXPORT_PHOTOS_AT_ONCE,
    }
}

pub(crate) fn export_photos_at_once() -> usize {
    #[cfg(target_os = "android")]
    {
        android_export_photos_at_once(total_ram_bytes())
    }
    #[cfg(not(target_os = "android"))]
    {
        DEFAULT_EXPORT_PHOTOS_AT_ONCE
    }
}

pub(crate) fn thumb_loader_threads() -> usize {
    #[cfg(target_os = "android")]
    {
        android_thumb_loader_threads(total_ram_bytes())
    }
    #[cfg(not(target_os = "android"))]
    {
        DEFAULT_THUMB_LOADER_THREADS
    }
}

pub(crate) fn tile_cache_budget() -> usize {
    #[cfg(target_os = "android")]
    {
        android_tile_cache_budget(total_ram_bytes())
    }
    #[cfg(not(target_os = "android"))]
    {
        crate::tiles::DEFAULT_CACHE_BUDGET_BYTES
    }
}

pub(crate) fn thumb_budgets() -> (usize, usize) {
    #[cfg(target_os = "android")]
    {
        android_thumb_budgets(total_ram_bytes())
    }
    #[cfg(not(target_os = "android"))]
    {
        (DEFAULT_THUMB_CAP_BYTES, DEFAULT_THUMB_OPEN_PHOTO_BYTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOW_RAM_4GB: u64 = 3_800 * MIB;
    const MID_RAM_6GB: u64 = 5_700 * MIB;
    const HIGH_RAM_8GB: u64 = 7_600 * MIB;

    #[test]
    fn meminfo_total_is_parsed_from_kib_into_bytes() {
        let meminfo = "MemTotal:        3862236 kB\nMemFree:         1234567 kB\n";
        assert_eq!(parse_meminfo_total_bytes(meminfo), Some(3_862_236 * 1024));
    }

    #[test]
    fn meminfo_total_uses_only_the_memtotal_line() {
        let meminfo = "MemFree: 10 kB\nMemTotal: 1024 kB\nMemAvailable: 20 kB\n";
        assert_eq!(parse_meminfo_total_bytes(meminfo), Some(MIB));
    }

    #[test]
    fn meminfo_total_tolerates_irregular_whitespace() {
        assert_eq!(
            parse_meminfo_total_bytes("MemTotal:\t  2048\tkB\n"),
            Some(2 * MIB)
        );
    }

    #[test]
    fn meminfo_total_is_none_when_the_line_is_missing_or_unreadable() {
        assert_eq!(parse_meminfo_total_bytes("MemFree: 10 kB\n"), None);
        assert_eq!(parse_meminfo_total_bytes("MemTotal:\n"), None);
        assert_eq!(parse_meminfo_total_bytes("MemTotal: lots kB\n"), None);
        assert_eq!(parse_meminfo_total_bytes(""), None);
    }

    #[test]
    fn meminfo_total_is_none_when_kib_overflow_shifts_into_bytes() {
        let huge = format!("MemTotal: {} kB\n", u64::MAX);
        assert_eq!(parse_meminfo_total_bytes(&huge), None);
        let overflow = format!("MemTotal: {} kB\n", (u64::MAX / 1024) + 1);
        assert_eq!(parse_meminfo_total_bytes(&overflow), None);
    }

    #[test]
    fn engine_cache_budget_drops_on_low_and_mid_ram_android() {
        assert_eq!(
            android_engine_cache_budget(Some(LOW_RAM_4GB)),
            LOW_RAM_ENGINE_CACHE_BYTES
        );
        assert_eq!(
            android_engine_cache_budget(Some(MID_RAM_6GB)),
            MID_RAM_ENGINE_CACHE_BYTES
        );
        assert_eq!(
            android_engine_cache_budget(Some(HIGH_RAM_8GB)),
            prism_core::engine::PHONE_CACHE_TOTAL
        );
        assert_eq!(
            android_engine_cache_budget(None),
            prism_core::engine::PHONE_CACHE_TOTAL
        );
    }

    #[test]
    fn engine_cache_budget_tiers_meet_at_their_boundaries() {
        assert_eq!(
            android_engine_cache_budget(Some(LOW_RAM_DEVICE_MAX_BYTES)),
            LOW_RAM_ENGINE_CACHE_BYTES
        );
        assert_eq!(
            android_engine_cache_budget(Some(LOW_RAM_DEVICE_MAX_BYTES + 1)),
            MID_RAM_ENGINE_CACHE_BYTES
        );
        assert_eq!(
            android_engine_cache_budget(Some(MID_RAM_DEVICE_MAX_BYTES)),
            MID_RAM_ENGINE_CACHE_BYTES
        );
        assert_eq!(
            android_engine_cache_budget(Some(MID_RAM_DEVICE_MAX_BYTES + 1)),
            prism_core::engine::PHONE_CACHE_TOTAL
        );
    }

    #[test]
    fn preferred_tile_side_is_smaller_on_low_and_mid_ram_android() {
        assert_eq!(
            android_preferred_tile_side_px(Some(LOW_RAM_4GB)),
            LOW_AND_MID_RAM_MAX_TILE_SIDE_PX
        );
        assert_eq!(
            android_preferred_tile_side_px(Some(MID_RAM_6GB)),
            LOW_AND_MID_RAM_MAX_TILE_SIDE_PX
        );
        assert_eq!(
            android_preferred_tile_side_px(Some(HIGH_RAM_8GB)),
            crate::engine_host::MAX_TILE_SIDE_PX
        );
        assert_eq!(
            android_preferred_tile_side_px(None),
            crate::engine_host::MAX_TILE_SIDE_PX
        );
        assert_eq!(
            android_preferred_tile_side_px(Some(MID_RAM_DEVICE_MAX_BYTES)),
            LOW_AND_MID_RAM_MAX_TILE_SIDE_PX
        );
        assert_eq!(
            android_preferred_tile_side_px(Some(MID_RAM_DEVICE_MAX_BYTES + 1)),
            crate::engine_host::MAX_TILE_SIDE_PX
        );
    }

    #[test]
    fn tile_cache_budget_follows_ram_tiers_on_android() {
        assert_eq!(
            android_tile_cache_budget(Some(LOW_RAM_4GB)),
            LOW_RAM_TILE_CACHE_BYTES
        );
        assert_eq!(
            android_tile_cache_budget(Some(MID_RAM_6GB)),
            MID_RAM_TILE_CACHE_BYTES
        );
        assert_eq!(
            android_tile_cache_budget(Some(HIGH_RAM_8GB)),
            HIGH_RAM_ANDROID_TILE_CACHE_BYTES
        );
        assert_eq!(
            android_tile_cache_budget(None),
            HIGH_RAM_ANDROID_TILE_CACHE_BYTES
        );
        assert_eq!(
            android_tile_cache_budget(Some(LOW_RAM_DEVICE_MAX_BYTES)),
            LOW_RAM_TILE_CACHE_BYTES
        );
        assert_eq!(
            android_tile_cache_budget(Some(LOW_RAM_DEVICE_MAX_BYTES + 1)),
            MID_RAM_TILE_CACHE_BYTES
        );
        assert_eq!(
            android_tile_cache_budget(Some(MID_RAM_DEVICE_MAX_BYTES)),
            MID_RAM_TILE_CACHE_BYTES
        );
        assert_eq!(
            android_tile_cache_budget(Some(MID_RAM_DEVICE_MAX_BYTES + 1)),
            HIGH_RAM_ANDROID_TILE_CACHE_BYTES
        );
    }

    #[test]
    fn thumb_budgets_follow_ram_tiers_on_android() {
        assert_eq!(
            android_thumb_budgets(Some(LOW_RAM_4GB)),
            (LOW_RAM_THUMB_CAP_BYTES, LOW_RAM_THUMB_OPEN_PHOTO_BYTES)
        );
        assert_eq!(
            android_thumb_budgets(Some(MID_RAM_6GB)),
            (MID_RAM_THUMB_CAP_BYTES, MID_RAM_THUMB_OPEN_PHOTO_BYTES)
        );
        assert_eq!(
            android_thumb_budgets(Some(HIGH_RAM_8GB)),
            (DEFAULT_THUMB_CAP_BYTES, DEFAULT_THUMB_OPEN_PHOTO_BYTES)
        );
        assert_eq!(
            android_thumb_budgets(None),
            (DEFAULT_THUMB_CAP_BYTES, DEFAULT_THUMB_OPEN_PHOTO_BYTES)
        );
        assert_eq!(
            android_thumb_budgets(Some(LOW_RAM_DEVICE_MAX_BYTES)),
            (LOW_RAM_THUMB_CAP_BYTES, LOW_RAM_THUMB_OPEN_PHOTO_BYTES)
        );
        assert_eq!(
            android_thumb_budgets(Some(LOW_RAM_DEVICE_MAX_BYTES + 1)),
            (MID_RAM_THUMB_CAP_BYTES, MID_RAM_THUMB_OPEN_PHOTO_BYTES)
        );
        assert_eq!(
            android_thumb_budgets(Some(MID_RAM_DEVICE_MAX_BYTES)),
            (MID_RAM_THUMB_CAP_BYTES, MID_RAM_THUMB_OPEN_PHOTO_BYTES)
        );
        assert_eq!(
            android_thumb_budgets(Some(MID_RAM_DEVICE_MAX_BYTES + 1)),
            (DEFAULT_THUMB_CAP_BYTES, DEFAULT_THUMB_OPEN_PHOTO_BYTES)
        );
    }

    #[test]
    fn thumb_loader_threads_follow_ram_tiers_on_android() {
        assert_eq!(
            android_thumb_loader_threads(Some(LOW_RAM_4GB)),
            LOW_RAM_THUMB_LOADER_THREADS
        );
        assert_eq!(
            android_thumb_loader_threads(Some(MID_RAM_6GB)),
            MID_RAM_THUMB_LOADER_THREADS
        );
        assert_eq!(
            android_thumb_loader_threads(Some(HIGH_RAM_8GB)),
            DEFAULT_THUMB_LOADER_THREADS
        );
        assert_eq!(
            android_thumb_loader_threads(None),
            DEFAULT_THUMB_LOADER_THREADS
        );
        assert_eq!(
            android_thumb_loader_threads(Some(LOW_RAM_DEVICE_MAX_BYTES)),
            LOW_RAM_THUMB_LOADER_THREADS
        );
        assert_eq!(
            android_thumb_loader_threads(Some(LOW_RAM_DEVICE_MAX_BYTES + 1)),
            MID_RAM_THUMB_LOADER_THREADS
        );
        assert_eq!(
            android_thumb_loader_threads(Some(MID_RAM_DEVICE_MAX_BYTES)),
            MID_RAM_THUMB_LOADER_THREADS
        );
        assert_eq!(
            android_thumb_loader_threads(Some(MID_RAM_DEVICE_MAX_BYTES + 1)),
            DEFAULT_THUMB_LOADER_THREADS
        );
    }

    #[test]
    fn only_an_android_known_to_have_high_ram_exports_two_photos_at_once() {
        for (ram, photos) in [
            (Some(LOW_RAM_4GB), LOW_AND_MID_RAM_EXPORT_PHOTOS_AT_ONCE),
            (Some(MID_RAM_6GB), LOW_AND_MID_RAM_EXPORT_PHOTOS_AT_ONCE),
            (
                Some(MID_RAM_DEVICE_MAX_BYTES),
                LOW_AND_MID_RAM_EXPORT_PHOTOS_AT_ONCE,
            ),
            (
                Some(MID_RAM_DEVICE_MAX_BYTES + 1),
                DEFAULT_EXPORT_PHOTOS_AT_ONCE,
            ),
            (Some(HIGH_RAM_8GB), DEFAULT_EXPORT_PHOTOS_AT_ONCE),
            (None, LOW_AND_MID_RAM_EXPORT_PHOTOS_AT_ONCE),
        ] {
            assert_eq!(android_export_photos_at_once(ram), photos, "{ram:?}");
        }
    }

    #[test]
    fn runtime_tile_cache_budget_matches_the_host_tier() {
        #[cfg(not(target_os = "android"))]
        assert_eq!(
            tile_cache_budget(),
            crate::tiles::DEFAULT_CACHE_BUDGET_BYTES
        );
    }

    #[test]
    fn runtime_thumb_budgets_match_the_host_tier() {
        #[cfg(not(target_os = "android"))]
        assert_eq!(
            thumb_budgets(),
            (DEFAULT_THUMB_CAP_BYTES, DEFAULT_THUMB_OPEN_PHOTO_BYTES)
        );
    }
}
