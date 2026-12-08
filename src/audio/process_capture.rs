//! Windows' per-process loopback: records the sound of one program (and the programs it
//! started), whatever device it plays on. Needs Windows 10 version 2004 or later.
#![cfg(windows)]

use crate::audio::apps::ComGuard;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::channel;
use std::time::Duration;
use windows::core::{IUnknown_Vtbl, Interface, GUID, HRESULT, PROPVARIANT};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Vtbl, IAudioCaptureClient, IAudioClient,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::System::Com::BLOB;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;

/// What the recording is converted to, so every program arrives in the same format.
pub const RATE: u32 = 48_000;

/// The object Windows calls when the activation is done. The `windows` crate cannot generate
/// it for this interface, and it must also answer to `IAgileObject`, so it is written by hand.
#[repr(C)]
struct Handler {
    vtbl: *const IActivateAudioInterfaceCompletionHandler_Vtbl,
    refs: AtomicU32,
    done: std::sync::mpsc::Sender<()>,
}

const IID_IAGILE_OBJECT: GUID = GUID::from_u128(0x94ea2b94_e9cc_49e0_c0ff_ee64ca8f5b90);
const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);

static HANDLER_VTBL: IActivateAudioInterfaceCompletionHandler_Vtbl =
    IActivateAudioInterfaceCompletionHandler_Vtbl {
        base__: IUnknown_Vtbl {
            QueryInterface: handler_query,
            AddRef: handler_add_ref,
            Release: handler_release,
        },
        ActivateCompleted: handler_completed,
    };

unsafe extern "system" fn handler_query(
    this: *mut std::ffi::c_void,
    iid: *const GUID,
    out: *mut *mut std::ffi::c_void,
) -> HRESULT {
    let iid = *iid;
    if iid == IID_IUNKNOWN
        || iid == IID_IAGILE_OBJECT
        || iid == IActivateAudioInterfaceCompletionHandler::IID
    {
        handler_add_ref(this);
        *out = this;
        HRESULT(0)
    } else {
        *out = std::ptr::null_mut();
        windows::Win32::Foundation::E_NOINTERFACE
    }
}

unsafe extern "system" fn handler_add_ref(this: *mut std::ffi::c_void) -> u32 {
    (*(this as *const Handler))
        .refs
        .fetch_add(1, Ordering::Relaxed)
        + 1
}

unsafe extern "system" fn handler_release(this: *mut std::ffi::c_void) -> u32 {
    let left = (*(this as *const Handler))
        .refs
        .fetch_sub(1, Ordering::AcqRel)
        - 1;
    if left == 0 {
        drop(Box::from_raw(this as *mut Handler));
    }
    left
}

unsafe extern "system" fn handler_completed(
    this: *mut std::ffi::c_void,
    _operation: *mut std::ffi::c_void,
) -> HRESULT {
    let _ = (*(this as *const Handler)).done.send(());
    HRESULT(0)
}

fn new_handler(done: std::sync::mpsc::Sender<()>) -> IActivateAudioInterfaceCompletionHandler {
    let object = Box::new(Handler {
        vtbl: &HANDLER_VTBL,
        refs: AtomicU32::new(1),
        done,
    });
    // the interface takes over the one reference the object starts with
    unsafe { IActivateAudioInterfaceCompletionHandler::from_raw(Box::into_raw(object).cast()) }
}

fn activate(pid: u32) -> windows::core::Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    unsafe {
        let mut raw: windows::core::imp::PROPVARIANT = std::mem::zeroed();
        raw.Anonymous.Anonymous.vt = VT_BLOB.0;
        raw.Anonymous.Anonymous.Anonymous.blob =
            std::mem::transmute::<BLOB, windows::core::imp::BLOB>(BLOB {
                cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                pBlobData: &mut params as *mut _ as *mut u8,
            });
        // never dropped: clearing it would free the parameters, which live on this stack
        let variant = std::mem::ManuallyDrop::new(std::mem::transmute::<
            windows::core::imp::PROPVARIANT,
            PROPVARIANT,
        >(raw));

        let (tx, rx) = channel();
        let handler = new_handler(tx);
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*variant as *const PROPVARIANT),
            &handler,
        )?;
        rx.recv_timeout(Duration::from_secs(3))
            .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
        let mut result = windows::core::HRESULT(0);
        let mut unknown = None;
        operation.GetActivateResult(&mut result, &mut unknown)?;
        result.ok()?;
        unknown
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?
            .cast()
    }
}

/// Whether this Windows can record a single program.
pub fn supported() -> bool {
    let _com = ComGuard::new();
    activate(std::process::id()).is_ok()
}

/// Records `pid` until `stop` is set or the program ends, handing the stereo audio (at
/// [`RATE`]) to `push` in blocks.
pub fn capture(
    pid: u32,
    stop: &AtomicBool,
    mut push: impl FnMut(&[[f32; 2]]),
) -> windows::core::Result<()> {
    let _com = ComGuard::new();
    let client = activate(pid)?;
    unsafe {
        let format = WAVEFORMATEX {
            wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
            nChannels: 2,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            200 * 10_000, // 200 ms, in 100 ns units
            0,
            &format,
            None,
        )?;
        let event = CreateEventW(None, false, false, None)?;
        client.SetEventHandle(event)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;

        let mut result = Ok(());
        let mut frames: Vec<[f32; 2]> = Vec::new();
        'running: while !stop.load(Ordering::Relaxed) {
            // a program that is not making sound delivers nothing: wake up now and then to
            // notice the stop request
            if WaitForSingleObject(event, 100) != WAIT_OBJECT_0 {
                continue;
            }
            loop {
                let available = match capture.GetNextPacketSize() {
                    Ok(n) => n,
                    Err(e) => {
                        result = Err(e);
                        break 'running;
                    }
                };
                if available == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut count = 0u32;
                let mut flags = 0u32;
                if let Err(e) = capture.GetBuffer(&mut data, &mut count, &mut flags, None, None) {
                    result = Err(e);
                    break 'running;
                }
                frames.clear();
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    frames.resize(count as usize, [0.0; 2]);
                } else {
                    let samples =
                        std::slice::from_raw_parts(data as *const f32, count as usize * 2);
                    frames.extend(samples.as_chunks::<2>().0.iter().copied());
                }
                let _ = capture.ReleaseBuffer(count);
                push(&frames);
            }
        }
        let _ = client.Stop();
        let _ = CloseHandle(event);
        result
    }
}
