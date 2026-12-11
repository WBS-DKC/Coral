//! Capability matching and deterministic device selection.

use coralc_device::{
    Capability, DeviceCapabilities, DeviceId, DeviceInfo, DeviceRegistry, Family, RequirementSet,
};

fn device(
    id: u32,
    family: Family,
    capabilities: &[Capability],
    max_workgroup: [u32; 3],
) -> DeviceInfo {
    let mut set = DeviceCapabilities::new(max_workgroup, [65_535, 65_535, 65_535], 48 * 1024);
    for capability in capabilities {
        set = set.with(*capability);
    }
    DeviceInfo::new(DeviceId(id), family, format!("device-{id}"), set)
}

fn requirement(capabilities: &[Capability]) -> RequirementSet {
    let mut requirement = RequirementSet::new();
    for capability in capabilities {
        requirement.require(*capability);
    }
    requirement
}

#[test]
fn selection_prefers_the_first_registered_match() {
    let mut registry = DeviceRegistry::new();
    registry.register(device(
        0,
        Family::Cuda,
        &[Capability::Float64],
        [1024, 1024, 64],
    ));
    registry.register(device(
        1,
        Family::Vulkan,
        &[Capability::Float16],
        [1024, 1024, 64],
    ));
    registry.register(device(
        2,
        Family::Cuda,
        &[Capability::Float16, Capability::Float64],
        [1024, 1024, 64],
    ));

    let half = requirement(&[Capability::Float16]);
    assert_eq!(
        registry
            .select(&half)
            .expect("a device supports f16")
            .id()
            .0,
        1
    );

    let double = requirement(&[Capability::Float64]);
    assert_eq!(
        registry
            .select(&double)
            .expect("a device supports f64")
            .id()
            .0,
        0
    );

    let mixed = requirement(&[Capability::Float16, Capability::Float64]);
    assert_eq!(
        registry
            .select(&mixed)
            .expect("device 2 supports both")
            .id()
            .0,
        2
    );
}

#[test]
fn missing_capability_reports_no_suitable_device() {
    let mut registry = DeviceRegistry::new();
    registry.register(device(
        0,
        Family::Cuda,
        &[Capability::Float16],
        [1024, 1024, 64],
    ));

    let error = registry
        .select(&requirement(&[Capability::Float8]))
        .expect_err("no device supports f8");
    assert_eq!(error.family(), None);
    assert_eq!(
        error.requirement().capabilities().collect::<Vec<_>>(),
        vec![Capability::Float8]
    );
    assert_eq!(
        error.to_string(),
        "no device satisfies the kernel requirements"
    );
}

#[test]
fn workgroup_and_grid_limits_are_checked() {
    let mut registry = DeviceRegistry::new();
    registry.register(device(0, Family::Cuda, &[], [1024, 1024, 64]));

    let mut fits = RequirementSet::new();
    fits.set_workgroup([1024, 1, 1]);
    assert!(registry.select(&fits).is_ok());

    let mut too_wide = RequirementSet::new();
    too_wide.set_workgroup([2048, 1, 1]);
    assert!(registry.select(&too_wide).is_err());

    let mut grid = RequirementSet::new();
    grid.set_grid([65_536, 1, 1]);
    assert!(registry.select(&grid).is_err());
}

#[test]
fn explicit_family_selection_never_falls_back() {
    let mut registry = DeviceRegistry::new();
    registry.register(device(
        0,
        Family::Vulkan,
        &[Capability::Float16],
        [1024, 1024, 64],
    ));

    let error = registry
        .require_family(Family::Cuda)
        .expect_err("no CUDA device was registered");
    assert_eq!(error.family(), Some(Family::Cuda));

    let supported = requirement(&[Capability::Float16]);
    assert!(
        registry
            .select_in_family(Family::Vulkan, &supported)
            .is_ok()
    );
    let unsupported = requirement(&[Capability::Float8]);
    let error = registry
        .select_in_family(Family::Vulkan, &unsupported)
        .expect_err("Vulkan device lacks f8");
    assert_eq!(error.family(), Some(Family::Vulkan));
}

#[test]
fn empty_requirement_selects_the_first_registered_device() {
    let mut registry = DeviceRegistry::new();
    registry.register(device(2, Family::Rocm, &[], [1, 1, 1]));
    registry.register(device(1, Family::Cuda, &[], [1, 1, 1]));

    assert_eq!(
        registry
            .select(&RequirementSet::new())
            .expect("any device matches")
            .id()
            .0,
        2
    );
}

#[test]
#[should_panic(expected = "already registered")]
fn duplicate_identifiers_are_rejected() {
    let mut registry = DeviceRegistry::new();
    registry.register(device(0, Family::Cuda, &[], [1, 1, 1]));
    registry.register(device(0, Family::Vulkan, &[], [1, 1, 1]));
}
