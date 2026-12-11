//! What this machine's D3D12 runtime and driver accept, for a card without
//! enhanced barriers (milestone A of the compat plan).
//!
//! Run it in a folder with `D3D12\D3D12Core.dll` beside it: the two exports
//! below make Windows load that Agility SDK runtime, the one the layer uses.
//!
//! It answers the questions the layer's first step needs:
//! - is `D3D12_OPTIONS12.EnhancedBarriersSupported` false (the card's limit)?
//! - does the runtime still give `ID3D12Device10` and `List7`?
//! - does a `Barrier` call and a `CreateCommittedResource3` with a layout
//!   succeed, or with which error?
//! - does the device survive an `ExecuteCommandLists` of such a list?

#![allow(non_upper_case_globals)]

use std::mem::ManuallyDrop;

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

/// The Agility SDK version in `D3D12\` (1.620.2), read by Windows when
/// `d3d12.dll` loads. `build.rs` exports it.
#[unsafe(no_mangle)]
#[used]
pub static D3D12SDKVersion: u32 = 620;

/// A pointer to a constant C string, as the export is declared in C
/// (`const char*`): the folder, relative to the program.
#[repr(transparent)]
struct Path(*const u8);
// SAFETY: it points to a constant.
unsafe impl Sync for Path {}
#[unsafe(no_mangle)]
#[used]
pub static D3D12SDKPath: Path = Path(c".\\D3D12\\".as_ptr().cast());

fn main() -> windows::core::Result<()> {
    let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
    let mut index = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(index, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) } {
        index += 1;
        let desc = unsafe { adapter.GetDesc1() }?;
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]);
        if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        println!("adapter: {name} (vendor {:#06x}, device {:#06x})", desc.VendorId, desc.DeviceId);
        let mut device: Option<ID3D12Device> = None;
        let made = unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) };
        let Some(device) = device else {
            println!("  D3D12CreateDevice: {made:?}");
            continue;
        };
        probe(&device);
    }
    Ok(())
}

fn probe(device: &ID3D12Device) {
    let mut options12 = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
    let read = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS12,
            (&raw mut options12).cast(),
            size_of_val(&options12) as u32,
        )
    };
    println!("  OPTIONS12 read: {read:?}; enhanced barriers: {}", options12.EnhancedBarriersSupported.as_bool());

    let device10 = device.cast::<ID3D12Device10>();
    println!("  ID3D12Device10: {:?}", device10.as_ref().map(|_| "yes").map_err(|e| e.code()));
    println!("  ID3D12Device11: {:?}", device.cast::<ID3D12Device11>().map(|_| "yes").map_err(|e| e.code()));

    let mut object: Option<ID3D12Resource> = None;
    if let Ok(device10) = &device10 {
        let desc = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: 4,
            Height: 4,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            SamplerFeedbackMipRegion: D3D12_MIP_REGION { Width: 0, Height: 0, Depth: 0 },
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let made = unsafe {
            device10.CreateCommittedResource3(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_BARRIER_LAYOUT_COMMON,
                None,
                None::<&ID3D12ProtectedResourceSession>,
                None,
                &mut object,
            )
        };
        println!("  CreateCommittedResource3 (layout COMMON): {made:?}, made: {}", object.is_some());
    }

    let queue: ID3D12CommandQueue = match unsafe {
        device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })
    } {
        Ok(q) => q,
        Err(e) => return println!("  CreateCommandQueue: {e:?}"),
    };
    let allocator: ID3D12CommandAllocator = match unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) } {
        Ok(a) => a,
        Err(e) => return println!("  CreateCommandAllocator: {e:?}"),
    };
    let list: ID3D12GraphicsCommandList =
        match unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None) } {
            Ok(l) => l,
            Err(e) => return println!("  CreateCommandList: {e:?}"),
        };
    let list7 = list.cast::<ID3D12GraphicsCommandList7>();
    println!("  ID3D12GraphicsCommandList7: {:?}", list7.as_ref().map(|_| "yes").map_err(|e| e.code()));

    if let (Ok(list7), Some(object)) = (&list7, &object) {
        let texture = D3D12_TEXTURE_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_NONE,
            SyncAfter: D3D12_BARRIER_SYNC_RENDER_TARGET,
            AccessBefore: D3D12_BARRIER_ACCESS_NO_ACCESS,
            AccessAfter: D3D12_BARRIER_ACCESS_RENDER_TARGET,
            LayoutBefore: D3D12_BARRIER_LAYOUT_COMMON,
            LayoutAfter: D3D12_BARRIER_LAYOUT_RENDER_TARGET,
            pResource: ManuallyDrop::new(Some(object.clone())),
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE {
                IndexOrFirstMipLevel: u32::MAX,
                ..Default::default()
            },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
        };
        let group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &texture },
        };
        // `Barrier` returns nothing: an invalid argument here is silent until
        // the list is executed (or the debug layer says it).
        unsafe { list7.Barrier(&[group]) };
        println!(
            "  Barrier (texture COMMON -> RENDER_TARGET): called; removed reason after it: {:?}",
            unsafe { device.GetDeviceRemovedReason() }
        );
    }

    let closed = unsafe { list.Close() };
    println!("  Close: {closed:?}; removed reason after it: {:?}", unsafe { device.GetDeviceRemovedReason() });
    let lists = [Some(list.cast::<ID3D12CommandList>().unwrap())];
    unsafe { queue.ExecuteCommandLists(&lists) };
    let fence: ID3D12Fence = match unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) } {
        Ok(f) => f,
        Err(e) => {
            return println!(
                "  CreateFence failed: {e:?}; removed reason: {:?}",
                unsafe { device.GetDeviceRemovedReason() }
            );
        }
    };
    if let Err(e) = unsafe { queue.Signal(&fence, 1) } {
        return println!("  Signal failed: {e:?}");
    }
    let mut spin = 0u64;
    while unsafe { fence.GetCompletedValue() } < 1 && spin < 200_000_000 {
        spin += 1;
        std::hint::spin_loop();
    }
    println!(
        "  executed; fence at {}; device removed reason: {:?}",
        unsafe { fence.GetCompletedValue() },
        unsafe { device.GetDeviceRemovedReason() }
    );
}
