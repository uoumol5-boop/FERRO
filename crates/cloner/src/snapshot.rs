//! Asks Windows for a frozen picture of volumes that are in use.

use std::ffi::c_void;
use std::mem::transmute_copy;
use std::ptr::{null, null_mut};
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Storage::Vss::{IVssAsync, VSS_SNAPSHOT_PROP};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoInitializeSecurity, EOAC_NONE,
    RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IDENTIFY,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Threading::INFINITE;
use windows::core::{Error, GUID, HRESULT, HSTRING, Interface, PCSTR, Result, s, w};

const FINISHED: HRESULT = HRESULT(0x0004_230A);
const IN_PROGRESS: HRESULT = HRESULT(0x8004_2316_u32 as i32);
/// Programs such as databases are told first, so their files are complete.
const WITH_PROGRAMS: i32 = 0;
const WITHOUT_PROGRAMS: i32 = 0x10;
const COPY: i32 = 5;

/// Places in the function table of IVssBackupComponents, from Windows' vsbackup.h.
/// The `windows` crate does not include this interface.
mod place {
    pub const RELEASE: usize = 2;
    pub const INITIALIZE_FOR_BACKUP: usize = 3 + 2;
    pub const SET_BACKUP_STATE: usize = 3 + 3;
    pub const GATHER_WRITER_METADATA: usize = 3 + 6;
    pub const PREPARE_FOR_BACKUP: usize = 3 + 11;
    pub const ABORT_BACKUP: usize = 3 + 12;
    pub const BACKUP_COMPLETE: usize = 3 + 24;
    pub const SET_CONTEXT: usize = 3 + 32;
    pub const START_SNAPSHOT_SET: usize = 3 + 33;
    pub const ADD_TO_SNAPSHOT_SET: usize = 3 + 34;
    pub const DO_SNAPSHOT_SET: usize = 3 + 35;
    pub const GET_SNAPSHOT_PROPERTIES: usize = 3 + 39;
}

type This = *mut c_void;

/// Windows removes the picture when this is dropped.
pub struct Frozen {
    this: This,
    with_programs: bool,
    /// The frozen volumes, in the order they were asked for.
    pub devices: Vec<String>,
}

impl Frozen {
    /// `volumes` are names such as `\\?\Volume{...}`, all frozen at the same moment.
    pub fn take(volumes: &[&str]) -> Result<Self> {
        // SAFETY: called on the thread that uses the picture. Both only fail if they were
        // already done.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = CoInitializeSecurity(
                None,
                -1,
                None,
                None,
                RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                RPC_C_IMP_LEVEL_IDENTIFY,
                None,
                EOAC_NONE,
                None,
            );
        }
        // One broken program can stop the first way. The second is like a power cut, which
        // Windows also recovers from.
        Self::new(WITH_PROGRAMS)
            .and_then(|frozen| frozen.fill(volumes))
            .or_else(|_| Self::new(WITHOUT_PROGRAMS)?.fill(volumes))
    }

    fn new(context: i32) -> Result<Self> {
        type Create = unsafe extern "system" fn(*mut This) -> HRESULT;
        type Initialize = unsafe extern "system" fn(This, *const u16) -> HRESULT;
        type SetContext = unsafe extern "system" fn(This, i32) -> HRESULT;
        type SetState = unsafe extern "system" fn(This, bool, bool, i32, bool) -> HRESULT;
        // SAFETY: the types match vsbackup.h, and `this` stays valid until it is released.
        unsafe {
            let library = LoadLibraryExW(w!("vssapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            let create = GetProcAddress(library, s!("CreateVssBackupComponentsInternal"))
                .ok_or_else(Error::from_thread)?;
            let mut this = null_mut();
            transmute_copy::<_, Create>(&create)(&mut this).ok()?;
            let new = Self {
                this,
                with_programs: context == WITH_PROGRAMS,
                devices: Vec::new(),
            };
            new.method::<Initialize>(place::INITIALIZE_FOR_BACKUP)(this, null()).ok()?;
            new.method::<SetContext>(place::SET_CONTEXT)(this, context).ok()?;
            new.method::<SetState>(place::SET_BACKUP_STATE)(this, false, true, COPY, false).ok()?;
            Ok(new)
        }
    }

    fn fill(mut self, volumes: &[&str]) -> Result<Self> {
        type Start = unsafe extern "system" fn(This, *mut GUID) -> HRESULT;
        type Add = unsafe extern "system" fn(This, *const u16, GUID, *mut GUID) -> HRESULT;
        type Properties = unsafe extern "system" fn(This, GUID, *mut VSS_SNAPSHOT_PROP) -> HRESULT;
        if self.with_programs {
            self.wait(place::GATHER_WRITER_METADATA)?;
        }
        // SAFETY: the types match vsbackup.h, and every pointer outlives its call.
        unsafe {
            let mut set = GUID::zeroed();
            let start = self.method::<Start>(place::START_SNAPSHOT_SET);
            let mut started = start(self.this, &mut set);
            for _ in 0..30 {
                // Another program may be making one at this moment.
                if started != IN_PROGRESS {
                    break;
                }
                sleep(Duration::from_secs(2));
                started = start(self.this, &mut set);
            }
            started.ok()?;
            let mut ids = Vec::new();
            for volume in volumes {
                let name = HSTRING::from(format!(r"{volume}\"));
                let mut id = GUID::zeroed();
                let add = self.method::<Add>(place::ADD_TO_SNAPSHOT_SET);
                add(self.this, name.as_ptr(), GUID::zeroed(), &mut id).ok()?;
                ids.push(id);
            }
            if self.with_programs {
                self.wait(place::PREPARE_FOR_BACKUP)?;
            }
            self.wait(place::DO_SNAPSHOT_SET)?;
            for id in ids {
                let mut found = VSS_SNAPSHOT_PROP::default();
                let ask = self.method::<Properties>(place::GET_SNAPSHOT_PROPERTIES);
                ask(self.this, id, &mut found).ok()?;
                let device = windows::core::PCWSTR(found.m_pwszSnapshotDeviceObject).to_string();
                free(&mut found);
                self.devices.push(device.unwrap_or_default());
            }
        }
        Ok(self)
    }

    /// # Safety
    /// `F` must be the type of the function at that place.
    unsafe fn method<F>(&self, place: usize) -> F {
        // SAFETY: a COM object starts with a pointer to its function table.
        unsafe { transmute_copy(&*(*self.this.cast::<*const *const c_void>()).add(place)) }
    }

    /// Calls a function that works in the background and waits for it.
    fn wait(&self, place: usize) -> Result<()> {
        type Begin = unsafe extern "system" fn(This, *mut *mut c_void) -> HRESULT;
        // SAFETY: every place used here has this type, and the task owns its pointer.
        unsafe {
            let mut task = null_mut();
            self.method::<Begin>(place)(self.this, &mut task).ok()?;
            let task = IVssAsync::from_raw(task);
            task.Wait(INFINITE)?;
            let mut result = HRESULT(0);
            task.QueryStatus(&mut result, null_mut())?;
            if result == FINISHED {
                Ok(())
            } else {
                Err(result.into())
            }
        }
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        type Simple = unsafe extern "system" fn(This) -> HRESULT;
        // SAFETY: the object is not used after this.
        unsafe {
            if self.devices.is_empty() {
                let _ = self.method::<Simple>(place::ABORT_BACKUP)(self.this);
            } else if self.with_programs {
                let _ = self.wait(place::BACKUP_COMPLETE);
            }
            let _ = self.method::<Simple>(place::RELEASE)(self.this);
        }
    }
}

/// # Safety
/// `found` must have been filled by Windows.
unsafe fn free(found: &mut VSS_SNAPSHOT_PROP) {
    type Free = unsafe extern "system" fn(*mut VSS_SNAPSHOT_PROP);
    const NAME: PCSTR = s!("VssFreeSnapshotPropertiesInternal");
    // SAFETY: the library is already loaded and the type matches vsbackup.h.
    unsafe {
        let library = LoadLibraryExW(w!("vssapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if let Some(free) = library
            .ok()
            .and_then(|library| GetProcAddress(library, NAME))
        {
            transmute_copy::<_, Free>(&free)(found);
        }
    }
}
