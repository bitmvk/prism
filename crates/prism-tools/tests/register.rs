use prism_core::{DeviceLimits, Registry};

#[test]
fn all_builtins_register_and_validate() {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    if let Err(e) = reg.install(&prism_tools::Builtins) {
        panic!("{e}");
    }
    assert_eq!(reg.tools().count(), 28);
}
