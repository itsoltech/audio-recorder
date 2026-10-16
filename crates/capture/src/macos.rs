//! macOS capture through Core Audio process taps (macOS 14.2+).
//!
//! A tap is attached to a private aggregate device whose main sub-device is
//! the current default output; the aggregate's `IOProc` receives the tapped
//! audio as input.

use std::collections::{HashMap, HashSet};
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_void};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ar_engine::{SourceShared, SourceWriter};
use ar_graph::{AppRef, ChannelSel};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSWorkspace,
};
use objc2_core_audio::{
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart,
    AudioDeviceStop, AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap,
    AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap, AudioObjectGetPropertyData,
    AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress, CATapDescription,
    CATapMuteBehavior, kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceIsStackedKey,
    kAudioAggregateDeviceMainSubDeviceKey, kAudioAggregateDeviceNameKey,
    kAudioAggregateDeviceSubDeviceListKey, kAudioAggregateDeviceTapAutoStartKey,
    kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey, kAudioDevicePropertyDeviceUID,
    kAudioDevicePropertyNominalSampleRate, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyProcessObjectList,
    kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioProcessPropertyBundleID,
    kAudioProcessPropertyIsRunningInput, kAudioProcessPropertyIsRunningOutput,
    kAudioProcessPropertyPID, kAudioSubDeviceUIDKey,
    kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey, kAudioTapPropertyFormat,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp,
    kAudioFormatFlagIsNonInterleaved,
};
use objc2_core_foundation::{CFDictionary, CFRetained, CFString};
use objc2_foundation::{
    NSArray, NSBundle, NSDictionary, NSFileManager, NSNumber, NSPoint, NSProcessInfo, NSRect,
    NSSize, NSString,
};

use crate::watch::op;
use crate::{AppInfo, Capabilities, CaptureError, CaptureStream, MicPermission, Result};

const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;

fn addr(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

fn get_prop<T: Copy>(obj: AudioObjectID, selector: u32) -> Option<T> {
    get_prop_q(obj, selector, std::ptr::null(), 0)
}

fn get_prop_q<T: Copy>(
    obj: AudioObjectID,
    selector: u32,
    qualifier: *const c_void,
    qualifier_size: u32,
) -> Option<T> {
    let address = addr(selector);
    // SAFETY: only used with plain-old-data property types.
    let mut value: T = unsafe { std::mem::zeroed() };
    let mut size = size_of::<T>() as u32;
    // SAFETY: `address`, `size` and `value` live for the call and `size` is the byte size of
    // `value`, so Core Audio writes within it; a qualifier, if any, points at `qualifier_size`
    // bytes the caller keeps alive.
    let status = unsafe {
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(&address),
            qualifier_size,
            qualifier,
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0).then_some(value)
}

fn get_array(obj: AudioObjectID, selector: u32) -> Vec<AudioObjectID> {
    let address = addr(selector);
    let mut size = 0u32;
    // SAFETY: `address` and `size` live for the call; there is no qualifier.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            obj,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
        )
    };
    if status != 0 || size == 0 {
        return Vec::new();
    }
    let count = size as usize / size_of::<AudioObjectID>();
    let mut out: Vec<AudioObjectID> = vec![0; count];
    // SAFETY: `out` holds `size` bytes, so Core Audio writes within it; `address` and `size` live
    // for the call.
    let status = unsafe {
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new(out.as_mut_ptr()).expect("non-null").cast(),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    out.truncate(size as usize / size_of::<AudioObjectID>());
    out
}

fn get_string(obj: AudioObjectID, selector: u32) -> Option<String> {
    let ptr: usize = get_prop(obj, selector)?;
    let ptr = NonNull::new(ptr as *mut CFString)?;
    // The property returns a +1 reference.
    // SAFETY: string properties return a +1 reference owned by the caller, which `CFRetained` takes
    // over.
    let s = unsafe { CFRetained::from_raw(ptr) };
    Some(s.to_string())
}

pub fn capabilities() -> Capabilities {
    let v = NSProcessInfo::processInfo().operatingSystemVersion();
    let ok = (v.majorVersion, v.minorVersion) >= (14, 2);
    Capabilities {
        app_capture: ok,
        system_capture: ok,
        reason: (!ok).then(|| CaptureError::OsTooOld.to_string()),
    }
}

// ------------------------------------------------------------- processes

#[derive(Debug, Clone)]
struct AudioProcess {
    object: AudioObjectID,
    pid: i32,
    bundle_id: Option<String>,
    running_output: bool,
    running_input: bool,
}

fn audio_processes() -> Vec<AudioProcess> {
    let _op = op("listing audio processes");
    get_array(SYSTEM, kAudioHardwarePropertyProcessObjectList)
        .into_iter()
        .filter_map(|object| {
            let pid: i32 = get_prop(object, kAudioProcessPropertyPID)?;
            let bundle_id = get_string(object, kAudioProcessPropertyBundleID).filter(|s| !s.is_empty());
            let running: u32 = get_prop(object, kAudioProcessPropertyIsRunningOutput).unwrap_or(0);
            let input: u32 = get_prop(object, kAudioProcessPropertyIsRunningInput).unwrap_or(0);
            Some(AudioProcess {
                object,
                pid,
                bundle_id,
                running_output: running != 0,
                running_input: input != 0,
            })
        })
        .collect()
}

fn parent_pid(pid: i32) -> Option<i32> {
    // SAFETY: `proc_bsdinfo` is a plain C struct, valid when zeroed.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: `info` is a writable `proc_bsdinfo` of `size` bytes.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    (n == size).then_some(info.pbi_ppid as i32)
}

fn executable_name(pid: i32) -> Option<String> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` is writable for `buf.len()` bytes.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    let path = String::from_utf8_lossy(&buf[..n as usize]).to_string();
    path.rsplit('/').next().map(str::to_string)
}

/// True when `pid` is `root` or one of its descendants.
fn descends_from(mut pid: i32, root: i32) -> bool {
    for _ in 0..16 {
        if pid == root {
            return true;
        }
        match parent_pid(pid) {
            Some(p) if p > 1 && p != pid => pid = p,
            _ => return false,
        }
    }
    false
}

struct RunningApp {
    pid: i32,
    name: String,
    bundle_id: Option<String>,
    executable: Option<String>,
    regular: bool,
}

fn running_apps() -> Vec<RunningApp> {
    let _op = op("listing running applications");
    // Capture threads have no autorelease pool of their own.
    objc2::rc::autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .runningApplications()
            .iter()
            .map(|app| RunningApp {
            pid: app.processIdentifier(),
            name: app
                .localizedName()
                .map(|s| s.to_string())
                .unwrap_or_default(),
            bundle_id: app.bundleIdentifier().map(|s| s.to_string()),
            executable: app
                .executableURL()
                .and_then(|u| u.lastPathComponent())
                .map(|s| s.to_string()),
            regular: app.activationPolicy() == NSApplicationActivationPolicy::Regular,
            })
            .collect()
    })
}

fn matches_app(app: &AppRef, running: &RunningApp) -> bool {
    match (&app.bundle_id, &running.bundle_id) {
        (Some(a), Some(b)) => a == b,
        _ => app.executable.is_some() && app.executable == running.executable,
    }
}

/// Audio process objects that belong to `app`: its own processes, helpers
/// whose bundle id extends the app's, and child processes.
fn app_process_objects(app: &AppRef) -> (bool, Vec<AudioProcess>) {
    let apps = running_apps();
    let roots: Vec<i32> = apps
        .iter()
        .filter(|r| matches_app(app, r))
        .map(|r| r.pid)
        .collect();
    let own = std::process::id() as i32;
    let procs: Vec<AudioProcess> = audio_processes()
        .into_iter()
        .filter(|p| p.pid != own)
        .filter(|p| {
            if roots.contains(&p.pid) {
                return true;
            }
            if let (Some(app_bundle), Some(b)) = (&app.bundle_id, &p.bundle_id)
                && (b == app_bundle || b.starts_with(&format!("{app_bundle}.")))
            {
                return true;
            }
            if roots.is_empty() {
                // Plain processes without an app bundle (e.g. CLI tools).
                return app.bundle_id.is_none()
                    && app.executable.is_some()
                    && executable_name(p.pid) == app.executable;
            }
            roots.iter().any(|r| descends_from(p.pid, *r))
        })
        .collect();
    let running = !roots.is_empty() || !procs.is_empty();
    (running, procs)
}

/// PNG icons by application key; `None` when an app has no icon.
type IconCache = Mutex<HashMap<String, Option<Arc<Vec<u8>>>>>;

fn icon_cache() -> &'static IconCache {
    static CACHE: OnceLock<IconCache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Icon cached under `key`, made by `make` the first time.
fn cached_icon(key: &str, make: impl FnOnce() -> Option<Arc<Vec<u8>>>) -> Option<Arc<Vec<u8>>> {
    if let Some(v) = icon_cache().lock().ok()?.get(key) {
        return v.clone();
    }
    let _op = op("reading an application icon");
    let png = objc2::rc::autoreleasepool(|_| make());
    if let Ok(mut c) = icon_cache().lock() {
        c.insert(key.to_string(), png.clone());
    }
    png
}

/// PNG of `image` drawn at 64×64.
fn png_from_image(image: &NSImage) -> Option<Arc<Vec<u8>>> {
    let mut rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(64.0, 64.0));
    // SAFETY: `rect` lives for the call; no context or hints are passed.
    let cg = unsafe { image.CGImageForProposedRect_context_hints(&raw mut rect, None, None) }?;
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &cg);
    // SAFETY: PNG output accepts an empty properties dictionary.
    let data = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(Arc::new(data.to_vec()))
}

fn app_icon(pid: i32, key: &str) -> Option<Arc<Vec<u8>>> {
    cached_icon(key, || {
        let app = objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
        let icon = app.icon()?;
        png_from_image(&icon)
    })
}

/// Folders searched for installed applications, each also one level deep
/// (e.g. "Utilities" or a vendor folder).
fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("/Applications"), PathBuf::from("/System/Applications")];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join("Applications"));
    }
    dirs
}

fn app_bundles() -> Vec<PathBuf> {
    let is_app = |p: &Path| p.extension().is_some_and(|x| x == "app");
    let mut out = Vec::new();
    for dir in application_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_app(&path) {
                out.push(path);
            } else if entry.file_type().is_ok_and(|t| t.is_dir())
                && let Ok(inner) = std::fs::read_dir(&path)
            {
                out.extend(inner.flatten().map(|e| e.path()).filter(|p| is_app(p)));
            }
        }
    }
    out
}

fn installed_app(path: &Path) -> Option<AppInfo> {
    let path = NSString::from_str(path.to_str()?);
    let bundle = NSBundle::bundleWithPath(&path)?;
    let info = bundle.infoDictionary()?;
    let value = |k: &str| info.objectForKey(&NSString::from_str(k));
    let flag = |k: &str| {
        value(k).is_some_and(|v| {
            if let Some(n) = v.downcast_ref::<NSNumber>() {
                n.as_bool()
            } else {
                v.downcast_ref::<NSString>()
                    .is_some_and(|s| matches!(s.to_string().as_str(), "1" | "YES" | "true"))
            }
        })
    };
    // Menu bar extras and background agents are not listed as running
    // applications either.
    if flag("LSUIElement") || flag("LSBackgroundOnly") {
        return None;
    }
    let bundle_id = bundle.bundleIdentifier().map(|s| s.to_string());
    let executable = value("CFBundleExecutable")
        .and_then(|v| v.downcast_ref::<NSString>().map(ToString::to_string));
    let shown = NSFileManager::defaultManager().displayNameAtPath(&path).to_string();
    let display_name = shown.strip_suffix(".app").unwrap_or(&shown).to_string();
    let key = bundle_id.clone().unwrap_or_else(|| display_name.clone());
    let icon_png = cached_icon(&key, || {
        png_from_image(&NSWorkspace::sharedWorkspace().iconForFile(&path))
    });
    Some(AppInfo {
        app: AppRef {
            display_name,
            bundle_id,
            executable,
        },
        icon_png,
        playing: false,
        using_mic: false,
    })
}

/// Applications installed in the usual folders, sorted by name.
pub fn list_installed_apps() -> Vec<AppInfo> {
    let _op = op("listing installed applications");
    let mut seen = HashSet::new();
    let mut out: Vec<AppInfo> = app_bundles()
        .iter()
        .filter_map(|p| objc2::rc::autoreleasepool(|_| installed_app(p)))
        .filter(|a| seen.insert(a.app.bundle_id.clone().unwrap_or_else(|| a.app.display_name.clone())))
        .collect();
    out.sort_by_key(|a| a.app.display_name.to_lowercase());
    out
}

pub fn list_apps() -> Vec<AppInfo> {
    let own = std::process::id() as i32;
    let apps = running_apps();
    let procs = audio_processes();
    let mut out: Vec<AppInfo> = Vec::new();
    for r in apps.iter().filter(|r| r.regular && r.pid != own) {
        // The app's own process and its helpers, which share its bundle id.
        let belongs = |p: &&AudioProcess| {
            p.pid == r.pid
                || r.bundle_id.as_ref().is_some_and(|b| {
                    p.bundle_id
                        .as_ref()
                        .is_some_and(|pb| pb == b || pb.starts_with(&format!("{b}.")))
                })
        };
        let playing = procs.iter().filter(belongs).any(|p| p.running_output);
        let using_mic = procs.iter().filter(belongs).any(|p| p.running_input);
        let key = r.bundle_id.clone().unwrap_or_else(|| r.name.clone());
        out.push(AppInfo {
            app: AppRef {
                display_name: r.name.clone(),
                bundle_id: r.bundle_id.clone(),
                executable: r.executable.clone(),
            },
            icon_png: app_icon(r.pid, &key),
            playing,
            using_mic,
        });
    }
    // Audio clients that are not regular apps (command-line tools).
    for p in procs.iter().filter(|p| p.pid != own) {
        if apps.iter().any(|r| r.pid == p.pid && r.regular) {
            continue;
        }
        if p.bundle_id.as_ref().is_some_and(|b| {
            out.iter().any(|a| {
                a.app
                    .bundle_id
                    .as_ref()
                    .is_some_and(|ab| b == ab || b.starts_with(&format!("{ab}.")))
            })
        }) {
            continue;
        }
        if p.bundle_id.is_some() {
            continue;
        }
        let Some(exe) = executable_name(p.pid) else {
            continue;
        };
        if out.iter().any(|a| a.app.executable.as_deref() == Some(exe.as_str())) {
            continue;
        }
        out.push(AppInfo {
            app: AppRef {
                display_name: exe.clone(),
                bundle_id: None,
                executable: Some(exe),
            },
            icon_png: None,
            playing: p.running_output,
            using_mic: p.running_input,
        });
    }
    out.sort_by(|a, b| {
        b.playing
            .cmp(&a.playing)
            .then_with(|| a.app.display_name.to_lowercase().cmp(&b.app.display_name.to_lowercase()))
    });
    out
}

// ------------------------------------------------------------------- taps

struct TapState {
    /// Only the `IOProc` touches the writer, and Core Audio never runs an
    /// `IOProc` concurrently with itself.
    writer: UnsafeCell<SourceWriter>,
    non_interleaved: bool,
    channels: usize,
    frames: AtomicU64,
    nonzero_frames: AtomicU64,
    /// Buffer layout seen by the first callback: count, then channels and
    /// byte size of up to four buffers.
    layout: [std::sync::atomic::AtomicU32; 9],
    peak_bits: std::sync::atomic::AtomicU32,
    /// Set when the stream is dropped; a replacement may already write to
    /// the same source, so this `IOProc` must stop writing at once.
    closed: AtomicBool,
}

unsafe extern "C-unwind" fn io_proc(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    // SAFETY: `client` is the `TapState` registered with this IOProc. It is freed only after the
    // IOProc is destroyed (`Teardown::run`), and it is only shared: the writer is reached through
    // its `UnsafeCell`.
    let state = unsafe { &*client.cast::<TapState>() };
    if state.closed.load(Ordering::Acquire) {
        return 0;
    }
    let list = input.as_ptr();
    // SAFETY: Core Audio passes a valid buffer list for the duration of the call.
    let n = unsafe { (*list).mNumberBuffers } as usize;
    if n == 0 {
        return 0;
    }
    // SAFETY: the list holds `mNumberBuffers` buffers, stored inline after its header.
    let buffers: &[AudioBuffer] =
        unsafe { std::slice::from_raw_parts((*list).mBuffers.as_ptr(), n) };
    if state.layout[0].load(Ordering::Relaxed) == 0 {
        for (i, b) in buffers.iter().take(4).enumerate() {
            state.layout[1 + i * 2].store(b.mNumberChannels, Ordering::Relaxed);
            state.layout[2 + i * 2].store(b.mDataByteSize, Ordering::Relaxed);
        }
        state.layout[0].store(n as u32, Ordering::Relaxed);
    }
    let as_f32 = |b: &AudioBuffer| -> &[f32] {
        if b.mData.is_null() {
            return &[];
        }
        // SAFETY: a tap delivers 32-bit float samples; `mData` points at `mDataByteSize` bytes that
        // stay valid during the call.
        unsafe {
            std::slice::from_raw_parts(b.mData as *const f32, b.mDataByteSize as usize / 4)
        }
    };
    let frames;
    let mut nonzero = false;
    if state.non_interleaved && n >= 2 {
        // Taps come after any sub-device inputs; use the last two buffers.
        let l = as_f32(&buffers[n - 2]);
        let r = as_f32(&buffers[n - 1]);
        frames = l.len().min(r.len());
        nonzero = l.iter().any(|s| *s != 0.0) || r.iter().any(|s| *s != 0.0);
        // SAFETY: see `TapState::writer`.
        unsafe { &mut *state.writer.get() }.write_planar(l, r);
    } else {
        let b = &buffers[n - 1];
        let ch = (b.mNumberChannels as usize).max(1);
        let data = as_f32(b);
        frames = data.len() / ch;
        nonzero = nonzero || data.iter().any(|s| *s != 0.0);
        // SAFETY: see `TapState::writer`.
        unsafe { &mut *state.writer.get() }.write(data, ch.min(state.channels.max(ch)));
    }
    state.frames.fetch_add(frames as u64, Ordering::Relaxed);
    let peak = buffers
        .iter()
        .flat_map(|b| as_f32(b).iter())
        .fold(0.0f32, |m, s| m.max(s.abs()));
    state.peak_bits.fetch_max(peak.to_bits(), Ordering::Relaxed);
    if nonzero {
        state.nonzero_frames.fetch_add(frames as u64, Ordering::Relaxed);
    }
    0
}

fn ns_obj<T: objc2::Message>(r: Retained<T>) -> Retained<AnyObject> {
    // SAFETY: every Objective-C object is an `AnyObject`.
    unsafe { Retained::cast_unchecked(r) }
}

fn key(k: &CStr) -> Retained<NSString> {
    NSString::from_str(k.to_str().unwrap_or_default())
}

fn default_output_uid() -> Option<String> {
    let _op = op("reading the default output device");
    let dev: AudioObjectID = get_prop(SYSTEM, kAudioHardwarePropertyDefaultOutputDevice)?;
    get_string(dev, kAudioDevicePropertyDeviceUID)
}

enum Target {
    App { app: AppRef, objects: Vec<AudioObjectID> },
    System,
}

pub struct TapStream {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    state: *mut TapState,
    target: Target,
    started: Instant,
    alive: AtomicBool,
    output_uid: Option<String>,
    rate: u32,
    last_check: Mutex<(Instant, bool, bool)>,
    last_log: Mutex<(Instant, u64)>,
    /// When the permission was last checked, and whether it looked denied.
    last_denied: Mutex<(Instant, bool)>,
}

/// Core Audio objects of a stopped tap, destroyed on a thread of their own:
/// these calls can block for a long time while a tapped process exits.
#[derive(Clone, Copy)]
struct Teardown {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    state: usize,
}

impl Teardown {
    fn run(self) {
        // SAFETY: the IDs come from the successful calls in `create_in_pool`, and teardown runs
        // once, when the stream is dropped. `state` is the box leaked there; the IOProc is
        // destroyed first, so nothing uses it any more.
        unsafe {
            {
                let _op = op("AudioDeviceStop");
                AudioDeviceStop(self.aggregate, self.proc_id);
            }
            {
                let _op = op("AudioDeviceDestroyIOProcID");
                AudioDeviceDestroyIOProcID(self.aggregate, self.proc_id);
            }
            {
                let _op = op("AudioHardwareDestroyAggregateDevice");
                AudioHardwareDestroyAggregateDevice(self.aggregate);
            }
            {
                let _op = op("AudioHardwareDestroyProcessTap");
                AudioHardwareDestroyProcessTap(self.tap);
            }
            // The IOProc no longer runs once it is destroyed.
            drop(Box::from_raw(self.state as *mut TapState));
        }
    }
}

impl TapStream {
    fn create(shared: &Arc<SourceShared>, target: Target) -> Result<Self> {
        objc2::rc::autoreleasepool(|_| Self::create_in_pool(shared, target))
    }

    fn create_in_pool(shared: &Arc<SourceShared>, target: Target) -> Result<Self> {
        let objects: Vec<Retained<NSNumber>> = match &target {
            Target::App { objects, .. } => objects.iter().map(|o| NSNumber::new_u32(*o)).collect(),
            Target::System => {
                let own = std::process::id() as i32;
                let own_obj: Option<AudioObjectID> = get_prop_q(
                    SYSTEM,
                    kAudioHardwarePropertyTranslatePIDToProcessObject,
                    (&raw const own).cast(),
                    size_of::<i32>() as u32,
                );
                own_obj
                    .filter(|o| *o != 0)
                    .map(NSNumber::new_u32)
                    .into_iter()
                    .collect()
            }
        };
        let list = NSArray::from_retained_slice(&objects);
        let desc = match &target {
            // SAFETY: `list` is an array of process objects, as the initializer expects.
            Target::App { .. } => unsafe {
                CATapDescription::initStereoMixdownOfProcesses(CATapDescription::alloc(), &list)
            },
            // SAFETY: `list` is an array of process objects, as the initializer expects.
            Target::System => unsafe {
                CATapDescription::initStereoGlobalTapButExcludeProcesses(
                    CATapDescription::alloc(),
                    &list,
                )
            },
        };
        // SAFETY: plain setters on a description owned here.
        unsafe {
            desc.setPrivate(true);
            desc.setMuteBehavior(CATapMuteBehavior::Unmuted);
            desc.setName(&NSString::from_str("audio-recorder tap"));
        }
        let mut tap: AudioObjectID = 0;
        let status = {
            let _op = op("AudioHardwareCreateProcessTap");
            // SAFETY: `desc` is a complete tap description and `tap` is writable.
            unsafe { AudioHardwareCreateProcessTap(Some(&desc), &raw mut tap) }
        };
        if status != 0 || tap == 0 {
            return Err(CaptureError::Other(format!("Could not create audio tap ({status})")));
        }
        // SAFETY: `UUID` is a getter on a valid description.
        let tap_uid = unsafe { desc.UUID() }.UUIDString().to_string();
        let output_uid = default_output_uid();

        // SAFETY: `UUID` is a getter on a valid description.
        let agg_uid = format!("audio-recorder-{}", unsafe { desc.UUID() }.UUIDString());
        let tap_entry = NSDictionary::from_retained_objects(
            &[&*key(kAudioSubTapUIDKey), &*key(kAudioSubTapDriftCompensationKey)],
            &[ns_obj(NSString::from_str(&tap_uid)), ns_obj(NSNumber::new_bool(true))],
        );
        let mut keys = vec![
            key(kAudioAggregateDeviceNameKey),
            key(kAudioAggregateDeviceUIDKey),
            key(kAudioAggregateDeviceIsPrivateKey),
            key(kAudioAggregateDeviceIsStackedKey),
            key(kAudioAggregateDeviceTapAutoStartKey),
            key(kAudioAggregateDeviceTapListKey),
        ];
        let mut values = vec![
            ns_obj(NSString::from_str("audio-recorder tap")),
            ns_obj(NSString::from_str(&agg_uid)),
            ns_obj(NSNumber::new_bool(true)),
            ns_obj(NSNumber::new_bool(false)),
            ns_obj(NSNumber::new_bool(true)),
            ns_obj(NSArray::from_retained_slice(&[ns_obj(tap_entry)])),
        ];
        if let Some(uid) = &output_uid {
            let sub = NSDictionary::from_retained_objects(
                &[&*key(kAudioSubDeviceUIDKey)],
                &[ns_obj(NSString::from_str(uid))],
            );
            keys.push(key(kAudioAggregateDeviceMainSubDeviceKey));
            values.push(ns_obj(NSString::from_str(uid)));
            keys.push(key(kAudioAggregateDeviceSubDeviceListKey));
            values.push(ns_obj(NSArray::from_retained_slice(&[ns_obj(sub)])));
        }
        let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let dict = NSDictionary::from_retained_objects(&key_refs, &values);
        // SAFETY: `NSDictionary` is toll-free bridged with `CFDictionary`, and `dict` outlives
        // `cf`.
        let cf: &CFDictionary = unsafe { &*Retained::as_ptr(&dict).cast::<CFDictionary>() };
        let mut aggregate: AudioObjectID = 0;
        let status = {
            let _op = op("AudioHardwareCreateAggregateDevice");
            // SAFETY: `cf` describes the aggregate device and `aggregate` is writable.
            unsafe { AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut aggregate)) }
        };
        if status != 0 {
            // SAFETY: `tap` was created above and is not used again.
            unsafe { AudioHardwareDestroyProcessTap(tap) };
            return Err(CaptureError::Other(format!(
                "Could not create aggregate device ({status})"
            )));
        }

        let format: AudioStreamBasicDescription =
            get_prop(tap, kAudioTapPropertyFormat).unwrap_or(AudioStreamBasicDescription {
                mSampleRate: 48_000.0,
                mFormatID: 0,
                mFormatFlags: 0,
                mBytesPerPacket: 8,
                mFramesPerPacket: 1,
                mBytesPerFrame: 8,
                mChannelsPerFrame: 2,
                mBitsPerChannel: 32,
                mReserved: 0,
            });
        // The aggregate runs at the main sub-device's rate (the default
        // output) and delivers the tap converted to that rate, which can
        // differ from the tap's own format (e.g. 44.1 kHz headphones).
        let aggregate_rate: f64 = get_prop(aggregate, kAudioDevicePropertyNominalSampleRate).unwrap_or(0.0);
        let rate = if aggregate_rate > 0.0 {
            aggregate_rate.round() as u32
        } else if format.mSampleRate > 0.0 {
            format.mSampleRate as u32
        } else {
            48_000
        };
        let state = Box::into_raw(Box::new(TapState {
            writer: UnsafeCell::new(shared.writer(rate, ChannelSel::Stereo { first: 0 })),
            non_interleaved: format.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0,
            channels: format.mChannelsPerFrame.max(1) as usize,
            frames: AtomicU64::new(0),
            nonzero_frames: AtomicU64::new(0),
            layout: Default::default(),
            peak_bits: std::sync::atomic::AtomicU32::default(),
            closed: AtomicBool::new(false),
        }));
        let mut proc_id: AudioDeviceIOProcID = None;
        // SAFETY: `state` stays valid until the IOProc is destroyed, in `Teardown::run` or on the
        // error paths below; `proc_id` is writable.
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                aggregate,
                Some(io_proc),
                state.cast(),
                NonNull::from(&mut proc_id),
            )
        };
        if status != 0 {
            // SAFETY: no IOProc was created, so nothing else holds `state`; the devices were
            // created above and are not used again.
            unsafe {
                AudioHardwareDestroyAggregateDevice(aggregate);
                AudioHardwareDestroyProcessTap(tap);
                drop(Box::from_raw(state));
            }
            return Err(CaptureError::Other(format!("Could not create IOProc ({status})")));
        }
        let status = {
            let _op = op("AudioDeviceStart");
            // SAFETY: `aggregate` and `proc_id` were created above.
            unsafe { AudioDeviceStart(aggregate, proc_id) }
        };
        if status != 0 {
            // SAFETY: the IOProc never started and is destroyed first, so nothing else holds
            // `state`; the devices were created above and are not used again.
            unsafe {
                AudioDeviceDestroyIOProcID(aggregate, proc_id);
                AudioHardwareDestroyAggregateDevice(aggregate);
                AudioHardwareDestroyProcessTap(tap);
                drop(Box::from_raw(state));
            }
            return Err(CaptureError::Other(format!("Could not start capture ({status})")));
        }
        tracing::info!(
            "tap started: rate {rate} (tap format {}, aggregate {aggregate_rate}), channels {}, non-interleaved {}",
            format.mSampleRate,
            format.mChannelsPerFrame,
            format.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0
        );
        // The first checks run at once; right after boot there may be no
        // instant 10 s ago, then they wait like any later check.
        let long_ago = Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or_else(Instant::now);
        Ok(Self {
            tap,
            aggregate,
            proc_id,
            state,
            target,
            started: Instant::now(),
            alive: AtomicBool::new(true),
            output_uid,
            rate,
            last_check: Mutex::new((long_ago, true, false)),
            last_log: Mutex::new((Instant::now(), 0)),
            last_denied: Mutex::new((long_ago, false)),
        })
    }

    fn state(&self) -> &TapState {
        // SAFETY: `state` is valid from creation until teardown, which runs when the stream is
        // dropped, and it is only shared (see `TapState::writer`).
        unsafe { &*self.state }
    }

    /// Logs callback counters every few seconds.
    fn log_stats(&self) {
        let Ok(mut last) = self.last_log.lock() else { return };
        let elapsed = last.0.elapsed();
        if elapsed < Duration::from_secs(5) {
            return;
        }
        let s = self.state();
        let frames_now = s.frames.load(Ordering::Relaxed);
        let measured = (frames_now - last.1) as f64 / elapsed.as_secs_f64();
        *last = (Instant::now(), frames_now);
        let l: Vec<u32> = s.layout.iter().map(|a| a.load(Ordering::Relaxed)).collect();
        let peak = f32::from_bits(s.peak_bits.swap(0, Ordering::Relaxed));
        tracing::info!(
            "tap {}: rate {} (measured {:.0} Hz), frames {}, nonzero frames {}, peak {:.4}, buffers {} [{}ch {}B, {}ch {}B, {}ch {}B, {}ch {}B], permission {:?}",
            match &self.target {
                Target::App { app, .. } => app.display_name.clone(),
                Target::System => "system".into(),
            },
            self.rate,
            measured,
            frames_now,
            s.nonzero_frames.load(Ordering::Relaxed),
            peak,
            l[0], l[1], l[2], l[3], l[4], l[5], l[6], l[7], l[8],
            audio_capture_permission(),
        );
    }

    /// Re-evaluates process membership at most once per second.
    fn check(&self) -> (bool, bool) {
        let mut guard = self.last_check.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.0.elapsed() < Duration::from_secs(1) {
            return (guard.1, guard.2);
        }
        let (alive, restart) = match &self.target {
            Target::App { app, objects } => {
                let (running, procs) = app_process_objects(app);
                // Processes that exit just stop contributing (an app that
                // quits ends its helpers one by one); only new processes
                // need a new tap.
                let added = procs.iter().any(|p| !objects.contains(&p.object));
                (running && !procs.is_empty(), added)
            }
            Target::System => (true, false),
        };
        // A change of the default output device, or of its sample rate,
        // also needs a new aggregate.
        let rate_now: f64 = {
            let _op = op("reading the tap sample rate");
            get_prop(self.aggregate, kAudioDevicePropertyNominalSampleRate).unwrap_or(0.0)
        };
        let rate_changed = rate_now > 0.0 && rate_now.round() as u32 != self.rate;
        if rate_changed {
            tracing::info!("tap device rate changed {} -> {rate_now}; restarting", self.rate);
        }
        let restart = restart || rate_changed || default_output_uid() != self.output_uid;
        *guard = (Instant::now(), alive, restart);
        (alive, restart)
    }

    fn source_playing(&self) -> bool {
        match &self.target {
            Target::App { app, .. } => app_process_objects(app).1.iter().any(|p| p.running_output),
            Target::System => audio_processes()
                .iter()
                .any(|p| p.running_output && p.pid != std::process::id() as i32),
        }
    }
}

impl CaptureStream for TapStream {
    fn is_alive(&self) -> bool {
        self.log_stats();
        self.alive.load(Ordering::Relaxed) && self.check().0
    }

    fn needs_restart(&self) -> bool {
        self.check().1
    }

    fn looks_denied(&self) -> bool {
        let s = self.state();
        let silent = self.started.elapsed() > Duration::from_secs(3)
            && s.frames.load(Ordering::Relaxed) > 0
            && s.nonzero_frames.load(Ordering::Relaxed) == 0;
        if !silent {
            return false;
        }
        let mut last = self.last_denied.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.0.elapsed() >= Duration::from_secs(2) {
            // An app that plays digital silence also delivers only zeros,
            // so trust TCC when it reports the permission as granted.
            let denied =
                audio_capture_permission() != MicPermission::Granted && self.source_playing();
            *last = (Instant::now(), denied);
        }
        last.1
    }
}

impl Drop for TapStream {
    fn drop(&mut self) {
        self.state().closed.store(true, Ordering::Release);
        let teardown = Teardown {
            tap: self.tap,
            aggregate: self.aggregate,
            proc_id: self.proc_id,
            state: self.state as usize,
        };
        let spawned = std::thread::Builder::new()
            .name("ar-tap-teardown".into())
            .spawn(move || teardown.run());
        if let Err(e) = spawned {
            tracing::warn!("tap teardown thread: {e}");
            teardown.run();
        }
    }
}

pub fn open_app(app: &AppRef, shared: &Arc<SourceShared>) -> Result<Box<dyn CaptureStream>> {
    if !capabilities().app_capture {
        return Err(CaptureError::OsTooOld);
    }
    let (running, procs) = app_process_objects(app);
    if !running {
        return Err(CaptureError::NotRunning(app.display_name.clone()));
    }
    if procs.is_empty() {
        return Err(CaptureError::NoAudio(app.display_name.clone()));
    }
    tracing::info!(
        "tapping {}: {}",
        app.display_name,
        procs
            .iter()
            .map(|p| format!(
                "pid {} {} {}",
                p.pid,
                p.bundle_id.as_deref().unwrap_or("-"),
                if p.running_output { "playing" } else { "idle" }
            ))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let objects = procs.iter().map(|p| p.object).collect();
    Ok(Box::new(TapStream::create(
        shared,
        Target::App {
            app: app.clone(),
            objects,
        },
    )?))
}

pub fn open_system(shared: &Arc<SourceShared>) -> Result<Box<dyn CaptureStream>> {
    if !capabilities().system_capture {
        return Err(CaptureError::OsTooOld);
    }
    Ok(Box::new(TapStream::create(shared, Target::System)?))
}

// ------------------------------------------------------------ permissions

/// System audio recording permission from TCC. There is no public API, so
/// this calls `TCCAccessPreflight` from the TCC framework at run time.
pub fn audio_capture_permission() -> MicPermission {
    type Preflight = unsafe extern "C" fn(*const c_void, *const c_void) -> i32;
    static PREFLIGHT: OnceLock<Option<Preflight>> = OnceLock::new();
    // SAFETY: dlopen and dlsym get valid C strings, and the symbol, if present, has the signature
    // of `TCCAccessPreflight`.
    let f = PREFLIGHT.get_or_init(|| unsafe {
        let lib = libc::dlopen(
            c"/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC".as_ptr(),
            libc::RTLD_NOW,
        );
        if lib.is_null() {
            return None;
        }
        let sym = libc::dlsym(lib, c"TCCAccessPreflight".as_ptr());
        (!sym.is_null()).then(|| std::mem::transmute::<*mut c_void, Preflight>(sym))
    });
    let Some(f) = f else {
        return MicPermission::NotDetermined;
    };
    let service = CFString::from_static_str("kTCCServiceAudioCapture");
    let _op = op("TCCAccessPreflight");
    // SAFETY: `service` is a valid CFString for the call, and no options are passed.
    let status = unsafe { f((&raw const *service).cast(), std::ptr::null()) };
    match status {
        0 => MicPermission::Granted,
        1 => MicPermission::Denied,
        _ => MicPermission::NotDetermined,
    }
}

pub fn microphone_permission() -> MicPermission {
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    // SAFETY: `AVMediaTypeAudio` is an immutable constant of AVFoundation.
    let Some(media) = (unsafe { AVMediaTypeAudio }) else {
        return MicPermission::Granted;
    };
    // SAFETY: `media` is a valid media type.
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) };
    match status {
        AVAuthorizationStatus::Authorized => MicPermission::Granted,
        AVAuthorizationStatus::NotDetermined => MicPermission::NotDetermined,
        _ => MicPermission::Denied,
    }
}

pub fn request_microphone() {
    use objc2_av_foundation::{AVCaptureDevice, AVMediaTypeAudio};
    // SAFETY: `AVMediaTypeAudio` is an immutable constant of AVFoundation.
    let Some(media) = (unsafe { AVMediaTypeAudio }) else {
        return;
    };
    let block = block2::RcBlock::new(|_granted: objc2::runtime::Bool| {});
    // SAFETY: `media` is a valid media type; AVFoundation copies the block.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &block) };
}
