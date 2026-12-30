//! The requests for PCI devices of the host (VFIO and iommufd).

/// `VFIO_DEVICE_SET_IRQS`: connects the interrupts of a device with events, or disables them.
pub(super) const SET_INTERRUPTS: u32 = 0x3b6e;

/// `VFIO_DEVICE_RESET`: resets a device.
pub(super) const RESET: u32 = 0x3b6f;

/// `VFIO_DEVICE_FEATURE`: creates a DMA buffer with registers of a device.
pub(super) const FEATURE: u32 = 0x3b75;

/// The requests that change the memory to which the devices have access.
pub(super) const MEMORY: &[u32] = &[
    0x3b71, // `VFIO_IOMMU_MAP_DMA`
    0x3b72, // `VFIO_IOMMU_UNMAP_DMA`
    0x3b85, // `IOMMU_IOAS_MAP`
    0x3b86, // `IOMMU_IOAS_UNMAP`
    0x3b8f, // `IOMMU_IOAS_MAP_FILE`
];

/// The requests that open and configure a device, for hotplug.
pub(in crate::linux::system_calls) const SETUP: &[u32] = &[
    0xc00c_aee0, // `KVM_CREATE_DEVICE`, for the list of devices in KVM
    0x4018_aee1, // `KVM_SET_DEVICE_ATTR`, for the same list
    0x3b64,      // `VFIO_GET_API_VERSION`
    0x3b65,      // `VFIO_CHECK_EXTENSION`
    0x3b66,      // `VFIO_SET_IOMMU`
    0x3b67,      // `VFIO_GROUP_GET_STATUS`
    0x3b68,      // `VFIO_GROUP_SET_CONTAINER`
    0x3b69,      // `VFIO_GROUP_UNSET_CONTAINER`
    0x3b6a,      // `VFIO_GROUP_GET_DEVICE_FD`
    0x3b6b,      // `VFIO_DEVICE_GET_INFO`
    0x3b6c,      // `VFIO_DEVICE_GET_REGION_INFO`
    0x3b76,      // `VFIO_DEVICE_BIND_IOMMUFD`
    0x3b77,      // `VFIO_DEVICE_ATTACH_IOMMUFD_PT`
    0x3b81,      // `IOMMU_IOAS_ALLOC`
];
