//! Windows.Graphics.Capture with a fail-closed, unsupported-only GDI fallback.

use std::{
    io,
    mem::size_of,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use image::{Rgba, RgbaImage};
use windows::{
    Foundation::Metadata::ApiInformation,
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{HMODULE, LPARAM, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{
                D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
                ID3D11Multithread, ID3D11Texture2D,
            },
            Dxgi::IDXGIDevice,
            Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO},
        },
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
            RemoteDesktop::ProcessIdToSessionId,
            Threading::GetCurrentProcessId,
            WinRT::{
                Direct3D11::CreateDirect3D11DeviceFromDXGIDevice,
                Graphics::Capture::IGraphicsCaptureItemInterop,
            },
        },
        UI::WindowsAndMessaging::MONITORINFOF_PRIMARY,
    },
    core::{BOOL, HSTRING, Interface, factory},
};

use super::{PhysicalPixels, probe};
use crate::desktop::{
    CaptureRequest, DesktopError, Rect,
    capture_plan::{self, CaptureMode},
};

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
const FIRST_FRAME_WAIT: Duration = Duration::from_secs(2);
const CAPTURE_TOTAL_BUDGET: Duration = Duration::from_secs(5);
const E_ACCESSDENIED: i32 = 0x8007_0005u32 as i32;
const E_PENDING: i32 = 0x8000_000au32 as i32;

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self, DesktopError> {
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        result
            .ok()
            .map(|()| Self)
            .map_err(|error| DesktopError::Unavailable(format!("COM MTA initialization: {error}")))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub(super) fn capture(
    bounds: Rect,
    request: &CaptureRequest,
    hud_excluded: bool,
    hud_windows: Vec<isize>,
) -> Result<RgbaImage, DesktopError> {
    let request = request.clone();
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("lowfly-wgc-mta".into())
        .spawn(move || {
            let result = capture_on_worker(bounds, &request, hud_excluded, &hud_windows);
            let _ = send.send(result);
        })
        .map_err(|error| DesktopError::Unavailable(format!("capture worker: {error}")))?;
    match receive.recv_timeout(CAPTURE_TOTAL_BUDGET) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(DesktopError::Unavailable(
            "Windows.Graphics.Capture exceeded its capture time budget".into(),
        )),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(DesktopError::Unavailable(
            "capture worker stopped before producing a frame".into(),
        )),
    }
}

fn capture_on_worker(
    bounds: Rect,
    request: &CaptureRequest,
    hud_excluded: bool,
    hud_windows: &[isize],
) -> Result<RgbaImage, DesktopError> {
    let _apartment = Apartment::enter()?;
    let _pixels = PhysicalPixels::enter().map_err(backend)?;
    let mut session_id = u32::MAX;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session_id) }
        .map_err(|error| DesktopError::Unavailable(format!("ProcessIdToSessionId: {error}")))?;
    let supported = GraphicsCaptureSession::IsSupported()
        .map_err(|error| unavailable_step("IsSupported", error))?;
    let mode = capture_plan::capture_mode(session_id, supported, hud_excluded)
        .map_err(|reason| DesktopError::Unavailable(reason.into()))?;
    if mode == CaptureMode::GdiUnsupportedFallback {
        if request.target_process.is_some() {
            return Err(DesktopError::Unavailable(
                "target-scoped capture requires Windows.Graphics.Capture".into(),
            ));
        }
        return super::gdi::Dib::capture(bounds).map_err(backend);
    }
    let d3d = D3d::new().map_err(|error| unavailable_step("D3d::new", error))?;
    match request.target_process {
        Some(target) => capture_target(&d3d, bounds, target, hud_windows),
        None => capture_desktop(&d3d, bounds),
    }
}

fn unavailable_step(step: &str, error: windows::core::Error) -> DesktopError {
    if error.code().0 == E_ACCESSDENIED {
        DesktopError::Unavailable("Windows.Graphics.Capture denied access".into())
    } else {
        DesktopError::Unavailable(format!("Windows.Graphics.Capture ({step}): {error}"))
    }
}

#[cfg(test)]
fn unavailable(error: windows::core::Error) -> DesktopError {
    unavailable_step("test", error)
}

fn backend(error: io::Error) -> DesktopError {
    DesktopError::Unavailable(error.to_string())
}

#[derive(Clone, Copy)]
struct Monitor {
    handle: HMONITOR,
    rect: Rect,
    primary: bool,
}

unsafe extern "system" fn collect_monitor(
    handle: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let monitors = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool() {
        let rect = info.rcMonitor;
        if rect.right > rect.left && rect.bottom > rect.top {
            monitors.push(Monitor {
                handle,
                rect: Rect {
                    x: rect.left,
                    y: rect.top,
                    width: (rect.right - rect.left) as u32,
                    height: (rect.bottom - rect.top) as u32,
                },
                primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
    }
    BOOL(1)
}

fn monitors() -> Result<Vec<Monitor>, DesktopError> {
    let mut monitors: Vec<Monitor> = Vec::new();
    if unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM((&mut monitors as *mut Vec<Monitor>) as isize),
        )
    }
    .0 == 0
        || monitors.is_empty()
    {
        return Err(DesktopError::Unavailable(format!(
            "EnumDisplayMonitors: {}",
            io::Error::last_os_error()
        )));
    }
    monitors.sort_by_key(|monitor| (!monitor.primary, monitor.rect.x, monitor.rect.y));
    Ok(monitors)
}

struct D3d {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
}

impl D3d {
    fn new() -> Result<Self, windows::core::Error> {
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }?;
        let device =
            device.ok_or_else(|| windows::core::Error::from_hresult(windows::core::HRESULT(-1)))?;
        let context = context
            .ok_or_else(|| windows::core::Error::from_hresult(windows::core::HRESULT(-1)))?;
        let guard: ID3D11Multithread = context.cast()?;
        let _ = unsafe { guard.SetMultithreadProtected(true) };
        let dxgi: IDXGIDevice = device.cast()?;
        let winrt: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }?.cast()?;
        Ok(Self {
            device,
            context,
            winrt,
        })
    }

    fn read(
        &self,
        texture: &ID3D11Texture2D,
        size: SizeInt32,
    ) -> Result<RgbaImage, windows::core::Error> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut staging = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut staging)) }?;
        let staging = staging
            .ok_or_else(|| windows::core::Error::from_hresult(windows::core::HRESULT(-1)))?;
        unsafe { self.context.CopyResource(&staging, texture) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }?;
        let width = (size.Width.max(1) as u32).min(desc.Width);
        let height = (size.Height.max(1) as u32).min(desc.Height);
        let pitch = mapped.RowPitch as usize;
        let row = width as usize * 4;
        let mut data = Vec::with_capacity(row.saturating_mul(height as usize));
        let valid = !mapped.pData.is_null() && height != 0 && row != 0 && pitch >= row;
        if valid {
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    mapped.pData.cast::<u8>(),
                    pitch * (height as usize - 1) + row,
                )
            };
            for y in 0..height as usize {
                data.extend_from_slice(&bytes[y * pitch..y * pitch + row]);
            }
        }
        unsafe { self.context.Unmap(&staging, 0) };
        if !valid {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                -1,
            )));
        }
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        RgbaImage::from_raw(width, height, data)
            .ok_or_else(|| windows::core::Error::from_hresult(windows::core::HRESULT(-1)))
    }
}

struct Stream {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
    last: Option<RgbaImage>,
}

fn is_frame_pending(error: &windows::core::Error) -> bool {
    error.code().0 == 0 || error.code().0 == E_PENDING
}

impl Stream {
    fn open(d3d: &D3d, item: GraphicsCaptureItem) -> Result<Self, DesktopError> {
        let size = item.Size().map_err(|e| unavailable_step("item.Size", e))?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d.winrt, FORMAT, 2, size)
            .map_err(|e| unavailable_step("CreateFreeThreaded", e))?;
        let session = pool
            .CreateCaptureSession(&item)
            .map_err(|e| unavailable_step("CreateCaptureSession", e))?;
        if ApiInformation::IsMethodPresent(
            &HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureSession"),
            &HSTRING::from("SetIsCursorCaptureEnabled"),
        )
        .is_ok_and(|supported| supported)
        {
            let _ = session.SetIsCursorCaptureEnabled(false);
        }
        keep_capture_border(&session)?;
        session
            .StartCapture()
            .map_err(|e| unavailable_step("StartCapture", e))?;
        Ok(Self {
            pool,
            session,
            size,
            last: None,
        })
    }

    fn latest(&mut self, d3d: &D3d) -> Result<&RgbaImage, DesktopError> {
        let deadline = Instant::now() + FIRST_FRAME_WAIT;
        loop {
            match self.pool.TryGetNextFrame() {
                Ok(frame) => {
                    let content = frame
                        .ContentSize()
                        .map_err(|e| unavailable_step("frame.ContentSize", e))?;
                    if content.Width > 0 && content.Height > 0 {
                        let surface = frame
                            .Surface()
                            .map_err(|e| unavailable_step("frame.Surface", e))?;
                        let access: windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess =
                            surface
                                .cast()
                                .map_err(|e| unavailable_step("IDirect3DDxgiInterfaceAccess::cast", e))?;
                        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }
                            .map_err(|e| unavailable_step("GetInterface", e))?;
                        let image = d3d
                            .read(&texture, content)
                            .map_err(|e| unavailable_step("d3d.read", e))?;
                        if content.Width != self.size.Width || content.Height != self.size.Height {
                            self.pool
                                .Recreate(&d3d.winrt, FORMAT, 2, content)
                                .map_err(|e| unavailable_step("pool.Recreate", e))?;
                            self.size = content;
                        }
                        self.last = Some(image);
                    }
                }
                Err(error) if is_frame_pending(&error) => {}
                Err(error) => return Err(unavailable_step("TryGetNextFrame", error)),
            }
            if self.last.is_some() || Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        self.last.as_ref().ok_or_else(|| {
            unavailable_step(
                "first_frame_timeout",
                windows::core::Error::from_hresult(windows::core::HRESULT(E_PENDING)),
            )
        })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

fn keep_capture_border(session: &GraphicsCaptureSession) -> Result<(), DesktopError> {
    let supported = ApiInformation::IsPropertyPresent(
        &HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureSession"),
        &HSTRING::from("IsBorderRequired"),
    )
    .map_err(|e| unavailable_step("ApiInformation::IsPropertyPresent", e))?;
    if supported
        && !session
            .IsBorderRequired()
            .map_err(|e| unavailable_step("IsBorderRequired", e))?
    {
        session
            .SetIsBorderRequired(true)
            .map_err(|e| unavailable_step("SetIsBorderRequired", e))?;
    }
    Ok(())
}

fn interop() -> Result<IGraphicsCaptureItemInterop, DesktopError> {
    factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|e| unavailable_step("IGraphicsCaptureItemInterop::factory", e))
}

fn capture_monitor(d3d: &D3d, monitor: Monitor) -> Result<RgbaImage, DesktopError> {
    let item: GraphicsCaptureItem = unsafe { interop()?.CreateForMonitor(monitor.handle) }
        .map_err(|e| unavailable_step("CreateForMonitor", e))?;
    let mut stream = Stream::open(d3d, item)?;
    Ok(stream.latest(d3d)?.clone())
}

fn capture_window(
    d3d: &D3d,
    hwnd: windows::Win32::Foundation::HWND,
) -> Result<RgbaImage, DesktopError> {
    let item: GraphicsCaptureItem = unsafe { interop()?.CreateForWindow(hwnd) }
        .map_err(|e| unavailable_step("CreateForWindow", e))?;
    let mut stream = Stream::open(d3d, item)?;
    Ok(stream.latest(d3d)?.clone())
}

fn capture_desktop(d3d: &D3d, bounds: Rect) -> Result<RgbaImage, DesktopError> {
    let mut result = RgbaImage::from_pixel(bounds.width, bounds.height, Rgba([0, 0, 0, 255]));
    let mut found = false;
    for monitor in monitors()? {
        let Some(part) = intersection(monitor.rect, bounds) else {
            continue;
        };
        let image = capture_monitor(d3d, monitor)?;
        blit(&mut result, bounds, monitor.rect, &image, part)?;
        found = true;
    }
    if !found {
        return Err(DesktopError::Unavailable(
            "capture bounds do not intersect a display".into(),
        ));
    }
    Ok(result)
}

fn capture_target(
    d3d: &D3d,
    bounds: Rect,
    target: (u32, u64),
    hud_windows: &[isize],
) -> Result<RgbaImage, DesktopError> {
    let mut windows = probe::visible_windows_with_hud_windows(bounds, hud_windows)?
        .into_iter()
        .filter(|window| {
            (window.process_id, window.process_start_time) == target
                && intersection(window.bounds, bounds).is_some()
        })
        .collect::<Vec<_>>();
    // EnumWindows reports topmost first; paint bottom to top.
    windows.reverse();
    if windows.is_empty() {
        return Err(DesktopError::Unavailable(
            "no visible window belongs to the requested process instance".into(),
        ));
    }
    let mut result = RgbaImage::from_pixel(bounds.width, bounds.height, Rgba([0, 0, 0, 255]));
    let mut copied = false;
    for window in windows {
        let (owner_before, root_before) = probe::owner_of(window.hwnd);
        if owner_before != target.0
            || root_before != window.root
            || probe::start_time(owner_before) != Some(target.1)
            || probe::window_rect(window.hwnd) != Some(window.bounds)
        {
            return Err(DesktopError::Unavailable(
                "target window ownership changed before capture".into(),
            ));
        }
        let image = capture_window(d3d, window.hwnd)?;
        let (owner_after, root_after) = probe::owner_of(window.hwnd);
        if owner_after != target.0
            || root_after != window.root
            || probe::start_time(owner_after) != Some(target.1)
            || probe::window_rect(window.hwnd) != Some(window.bounds)
        {
            return Err(DesktopError::Unavailable(
                "target window ownership changed during capture".into(),
            ));
        }
        let part = intersection(window.bounds, bounds).expect("window was filtered above");
        blit(&mut result, bounds, window.bounds, &image, part)?;
        copied = true;
    }
    if !copied {
        return Err(DesktopError::Unavailable(
            "target process did not produce a frame".into(),
        ));
    }
    Ok(result)
}

fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let left = i64::from(a.x).max(i64::from(b.x));
    let top = i64::from(a.y).max(i64::from(b.y));
    let right = (i64::from(a.x) + i64::from(a.width)).min(i64::from(b.x) + i64::from(b.width));
    let bottom = (i64::from(a.y) + i64::from(a.height)).min(i64::from(b.y) + i64::from(b.height));
    (right > left && bottom > top).then_some(Rect {
        x: left as i32,
        y: top as i32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    })
}

fn blit(
    destination: &mut RgbaImage,
    bounds: Rect,
    source_bounds: Rect,
    source: &RgbaImage,
    part: Rect,
) -> Result<(), DesktopError> {
    // Scaling a frame whose native geometry changed could move password pixels
    // outside the desktop-space rectangles that UIA reports.
    if source.dimensions() != (source_bounds.width, source_bounds.height) {
        return Err(DesktopError::Unavailable(
            "native capture geometry changed".into(),
        ));
    }
    for y in 0..part.height {
        for x in 0..part.width {
            let source_x = (i64::from(part.x) - i64::from(source_bounds.x) + i64::from(x)) as u32;
            let source_y = (i64::from(part.y) - i64::from(source_bounds.y) + i64::from(y)) as u32;
            let destination_x = (i64::from(part.x) - i64::from(bounds.x) + i64::from(x)) as u32;
            let destination_y = (i64::from(part.y) - i64::from(bounds.y) + i64::from(y)) as u32;
            if source_x < source.width()
                && source_y < source.height()
                && destination_x < destination.width()
                && destination_y < destination.height()
            {
                destination.put_pixel(
                    destination_x,
                    destination_y,
                    *source.get_pixel(source_x, source_y),
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_wgc_frame_is_treated_as_pending() {
        assert!(is_frame_pending(&windows::core::Error::empty()));
        assert!(is_frame_pending(&windows::core::Error::from_hresult(
            windows::core::HRESULT(E_PENDING),
        )));
        assert!(!is_frame_pending(&windows::core::Error::from_hresult(
            windows::core::HRESULT(E_ACCESSDENIED),
        )));
    }

    #[test]
    fn access_denied_is_returned_as_unavailable_instead_of_falling_back() {
        let error = windows::core::Error::from_hresult(windows::core::HRESULT(E_ACCESSDENIED));
        assert!(
            matches!(unavailable(error), DesktopError::Unavailable(message)
            if message.contains("denied access"))
        );
    }

    #[test]
    fn blit_clips_negative_origin_monitors_without_crossing_boundaries() {
        let bounds = Rect {
            x: -3,
            y: -2,
            width: 6,
            height: 4,
        };
        let left = Rect {
            x: -5,
            y: -3,
            width: 5,
            height: 5,
        };
        let right = Rect {
            x: 0,
            y: -1,
            width: 4,
            height: 3,
        };
        let mut output = RgbaImage::from_pixel(6, 4, Rgba([0, 0, 0, 255]));
        let left_frame = RgbaImage::from_pixel(5, 5, Rgba([255, 0, 0, 255]));
        let right_frame = RgbaImage::from_pixel(4, 3, Rgba([0, 255, 0, 255]));
        blit(
            &mut output,
            bounds,
            left,
            &left_frame,
            intersection(bounds, left).unwrap(),
        )
        .unwrap();
        blit(
            &mut output,
            bounds,
            right,
            &right_frame,
            intersection(bounds, right).unwrap(),
        )
        .unwrap();
        for y in 0..4 {
            for x in 0..6 {
                let expected = if x < 3 {
                    Rgba([255, 0, 0, 255])
                } else if y > 0 {
                    Rgba([0, 255, 0, 255])
                } else {
                    Rgba([0, 0, 0, 255])
                };
                assert_eq!(*output.get_pixel(x, y), expected, "({x}, {y})");
            }
        }
    }

    #[test]
    fn mismatched_native_geometry_is_rejected_before_blitting() {
        let bounds = Rect {
            x: -1,
            y: -1,
            width: 4,
            height: 4,
        };
        let mut output = RgbaImage::from_pixel(4, 4, Rgba([0, 0, 0, 255]));
        let wrong_size = RgbaImage::from_pixel(2, 2, Rgba([255, 255, 255, 255]));
        assert!(blit(&mut output, bounds, bounds, &wrong_size, bounds).is_err());
        assert!(output.pixels().all(|pixel| *pixel == Rgba([0, 0, 0, 255])));
    }
}
