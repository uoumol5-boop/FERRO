//! Looks for drive controllers that Windows has no driver for. Their drives do not show up
//! at all, and people think that their drive is broken.

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_DEVNODE_STATUS_FLAGS, CM_DRP_COMPATIBLEIDS, CM_GETIDLIST_FILTER_ENUMERATOR,
    CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_Registry_PropertyW, CM_Get_DevNode_Status,
    CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_LOCATE_DEVNODE_NORMAL,
    CM_Locate_DevNodeW, CM_PROB, CR_SUCCESS, DN_HAS_PROBLEM,
};
use windows::core::{PCWSTR, w};

/// How a device says that it is a drive controller: IDE, RAID, SATA, SAS or NVMe.
const CONTROLLERS: [&str; 5] = [
    r"PCI\CC_0101",
    r"PCI\CC_0104",
    r"PCI\CC_0106",
    r"PCI\CC_0107",
    r"PCI\CC_0108",
];

/// True if a drive controller of this PC does not work, nearly always because it needs a
/// driver from its maker.
pub fn is_driver_missing() -> bool {
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut length = 0;
    // SAFETY: the number outlives the call.
    let asked = unsafe { CM_Get_Device_ID_List_SizeW(&mut length, w!("PCI"), flags) };
    if asked != CR_SUCCESS || length == 0 {
        return false;
    }
    // Something could be plugged in between the two questions.
    let mut names = vec![0u16; length as usize + 4096];
    // SAFETY: the buffer outlives the call and knows its length.
    if unsafe { CM_Get_Device_ID_ListW(w!("PCI"), &mut names, flags) } != CR_SUCCESS {
        return false;
    }
    names
        .split_inclusive(|&c| c == 0)
        .take_while(|name| name.len() > 1)
        .any(is_broken_controller)
}

/// The name ends with a zero.
fn is_broken_controller(name: &[u16]) -> bool {
    let mut device = 0;
    let mut status = CM_DEVNODE_STATUS_FLAGS::default();
    let mut problem = CM_PROB::default();
    let mut kinds = [0u16; 1024];
    let mut size = size_of_val(&kinds) as u32;
    // SAFETY: the name ends with a zero, and everything outlives the calls.
    let kinds = unsafe {
        let name = PCWSTR(name.as_ptr());
        if CM_Locate_DevNodeW(&mut device, name, CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS
            || CM_Get_DevNode_Status(&mut status, &mut problem, device, 0) != CR_SUCCESS
            || !status.contains(DN_HAS_PROBLEM)
        {
            return false;
        }
        let asked = CM_Get_DevNode_Registry_PropertyW(
            device,
            CM_DRP_COMPATIBLEIDS,
            None,
            Some(kinds.as_mut_ptr().cast()),
            &mut size,
            0,
        );
        if asked != CR_SUCCESS {
            return false;
        }
        String::from_utf16_lossy(&kinds).to_ascii_uppercase()
    };
    CONTROLLERS.iter().any(|kind| kinds.contains(kind))
}
