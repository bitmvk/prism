use std::ffi::{CStr, c_char};
use std::path::{Path, PathBuf};

pub(super) enum SocVendor {
    MediaTek,
    GoogleTensor,
}

pub(super) fn soc_vendor() -> Option<SocVendor> {
    let prop = |name: &CStr| {
        const PROP_VALUE_MAX: usize = 92;
        let mut buf = [0 as c_char; PROP_VALUE_MAX];
        let n = unsafe { libc::__system_property_get(name.as_ptr(), buf.as_mut_ptr()) };
        let v = unsafe { CStr::from_ptr(buf.as_ptr()) };
        (n > 0).then(|| v.to_string_lossy().to_ascii_lowercase())
    };
    let maker = prop(c"ro.soc.manufacturer").unwrap_or_default();
    let platform = prop(c"ro.board.platform").unwrap_or_default();
    if maker.contains("mediatek") || platform.starts_with("mt") {
        return Some(SocVendor::MediaTek);
    }
    if maker.as_str() == "google" {
        return Some(SocVendor::GoogleTensor);
    }
    None
}

pub(super) fn vendor_npu_dir(lib: &Path, cache: &Path) -> Option<PathBuf> {
    let (name, files) = match soc_vendor()? {
        SocVendor::MediaTek => (
            "mediatek",
            [
                "libLiteRtDispatch_MediaTek.so",
                "libLiteRtCompilerPlugin_MediaTek.so",
            ],
        ),
        SocVendor::GoogleTensor => (
            "google_tensor",
            [
                "libLiteRtDispatch_GoogleTensor.so",
                "libLiteRtCompilerPlugin_google_tensor.so",
            ],
        ),
    };
    let dir = cache.join("npu-libs").join(name);
    std::fs::create_dir_all(&dir).ok()?;
    for f in files {
        relink(&lib.join(f), &dir.join(f))?;
    }
    Some(dir)
}

fn relink(target: &Path, link: &Path) -> Option<()> {
    let _ = std::fs::remove_file(link);
    std::os::unix::fs::symlink(target, link).ok()
}
