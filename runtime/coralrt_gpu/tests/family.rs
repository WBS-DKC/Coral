//! End-to-end tests of the multi-family device registry.
//!
//! Discovery depends on the host: tests that need hardware skip when no
//! family reports a device, while the registry invariants (dense ids,
//! deterministic order, family boundaries, unknown-id rejection) are asserted
//! unconditionally so the model stays covered on CI hosts without drivers.

use coralc_device::{DeviceId, Family, RequirementSet};
use coralrt_gpu::{DeviceSet, OpenError, OpenedDevice};

fn device_set() -> DeviceSet {
    DeviceSet::discover().expect("absent families are skipped, not reported")
}

/// Probe order of the supported families; registered devices must form
/// contiguous blocks in this order.
fn rank(family: Family) -> u8 {
    match family {
        Family::Cuda => 0,
        Family::Vulkan => 1,
        Family::Rocm | Family::Metal => 2,
    }
}

#[test]
fn discovery_is_deterministic_and_dense() {
    let set = device_set();
    let again = device_set();
    assert_eq!(set.devices(), again.devices(), "discovery order is stable");
    assert_eq!(set.is_empty(), set.devices().is_empty());

    let mut families = Vec::new();
    for (index, info) in set.devices().iter().enumerate() {
        assert_eq!(
            info.id(),
            DeviceId(u32::try_from(index).unwrap()),
            "ids are dense and follow registration order"
        );
        assert_eq!(set.info(info.id()), Some(info), "info round-trips");
        families.push(info.family());
    }
    assert!(
        families
            .windows(2)
            .all(|pair| rank(pair[0]) <= rank(pair[1])),
        "families stay in contiguous probe-order blocks: {families:?}"
    );
}

#[test]
fn family_gates_never_fall_back() {
    let set = device_set();
    let error = set
        .require_family(Family::Metal)
        .expect_err("no Metal runtime exists on this host");
    assert_eq!(error.family(), Some(Family::Metal));

    if set.is_empty() {
        let error = set
            .select(&RequirementSet::new())
            .expect_err("an empty set satisfies nothing");
        assert_eq!(error.family(), None);
        return;
    }

    let any = set
        .select(&RequirementSet::new())
        .expect("an empty requirement is satisfied by the first device");
    assert_eq!(set.info(any).expect("selection is registered").id(), any);

    for family in [Family::Cuda, Family::Vulkan] {
        match set.require_family(family) {
            Ok(id) => assert_eq!(
                set.info(id)
                    .expect("family gate returns a registered id")
                    .family(),
                family
            ),
            Err(error) => assert_eq!(error.family(), Some(family)),
        }
    }
}

#[test]
fn unknown_ids_are_rejected() {
    let set = device_set();
    let next = u32::try_from(set.devices().len()).unwrap();
    let error = set
        .open(DeviceId(next + 7))
        .expect_err("an id beyond the set is rejected");
    assert!(
        matches!(error, OpenError::Unknown(id) if id == next + 7),
        "unexpected error: {error}"
    );
}

#[test]
fn registered_devices_open_with_raw_handles() {
    let set = device_set();
    for info in set.devices() {
        let opened = set.open(info.id()).expect("every registered device opens");
        assert_eq!(opened.family(), info.family());
        assert_eq!(opened.name(), info.name());
        match &opened {
            OpenedDevice::Cuda(device) => {
                assert_eq!(device.info(), info, "the opened handle matches discovery");
                assert!(device.raw_ordinal() >= 0);
                assert!(!device.raw_context().is_null(), "CUcontext handle");
                let buffer = device.allocate(64).expect("device allocation");
                assert_ne!(buffer.device_address(), 0);
                let stream = device.stream().expect("stream creation");
                assert!(!stream.raw_stream().is_null(), "CUstream handle");
                let event = stream.record_event().expect("event creation");
                assert!(!event.raw_event().is_null(), "CUevent handle");
            }
            OpenedDevice::Vulkan(device) => {
                assert!(!device.raw_device().is_null(), "VkDevice handle");
                assert!(!device.raw_queue().is_null(), "VkQueue handle");
                let buffer = device.allocate(64).expect("host-visible buffer");
                assert_ne!(buffer.raw_buffer(), 0, "VkBuffer handle");
                assert_ne!(buffer.raw_memory(), 0, "VkDeviceMemory handle");
            }
        }
    }
}
