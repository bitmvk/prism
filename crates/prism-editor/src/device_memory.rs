#[cfg(any(target_os = "android", test))]
pub(crate) mod android;

const DEFAULT_THUMB_CAP_BYTES: usize = 128 << 20;
const DEFAULT_THUMB_OPEN_PHOTO_BYTES: usize = 32 << 20;
const DEFAULT_THUMB_LOADER_THREADS: usize = 3;
const DEFAULT_EXPORT_PHOTOS_AT_ONCE: usize = 2;

pub(crate) fn export_photos_at_once() -> usize {
    #[cfg(target_os = "android")]
    {
        android::export_photos_at_once(android::total_ram_bytes())
    }
    #[cfg(not(target_os = "android"))]
    {
        DEFAULT_EXPORT_PHOTOS_AT_ONCE
    }
}

pub(crate) fn thumb_loader_threads() -> usize {
    #[cfg(target_os = "android")]
    {
        android::thumb_loader_threads(android::total_ram_bytes())
    }
    #[cfg(not(target_os = "android"))]
    {
        DEFAULT_THUMB_LOADER_THREADS
    }
}

pub(crate) fn tile_cache_budget() -> usize {
    #[cfg(target_os = "android")]
    {
        android::tile_cache_budget(android::total_ram_bytes())
    }
    #[cfg(not(target_os = "android"))]
    {
        crate::tiles::DEFAULT_CACHE_BUDGET_BYTES
    }
}

pub(crate) fn thumb_budgets() -> (usize, usize) {
    #[cfg(target_os = "android")]
    {
        android::thumb_budgets(android::total_ram_bytes())
    }
    #[cfg(not(target_os = "android"))]
    {
        (DEFAULT_THUMB_CAP_BYTES, DEFAULT_THUMB_OPEN_PHOTO_BYTES)
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    #[test]
    fn runtime_tile_cache_budget_matches_the_host_tier() {
        assert_eq!(
            tile_cache_budget(),
            crate::tiles::DEFAULT_CACHE_BUDGET_BYTES
        );
    }

    #[test]
    fn runtime_thumb_budgets_match_the_host_tier() {
        assert_eq!(
            thumb_budgets(),
            (DEFAULT_THUMB_CAP_BYTES, DEFAULT_THUMB_OPEN_PHOTO_BYTES)
        );
    }
}
