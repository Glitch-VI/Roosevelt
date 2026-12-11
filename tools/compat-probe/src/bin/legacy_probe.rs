//! The legacy barrier path, on the real card: a texture is made in a layout,
//! taken to a render target with a legacy `ResourceBarrier`, cleared red,
//! taken to a copy source the same way, copied out, and the pixel printed.
//! Milestone A of the compat plan: the device works with no enhanced
//! barriers, and the barrier translation produces the right pixels.

#![allow(non_upper_case_globals)]

use std::mem::ManuallyDrop;

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

/// The Agility SDK version in `D3D12\` (1.620.2). `build.rs` exports it.
#[unsafe(no_mangle)]
#[used]
pub static D3D12SDKVersion: u32 = 620;

/// `.\D3D12\`, as the C `const char*` export Windows reads.
#[repr(transparent)]
struct Path(*const u8);
// SAFETY: it points to a constant.
unsafe impl Sync for Path {}
#[unsafe(no_mangle)]
#[used]
pub static D3D12SDKPath: Path = Path(c".\\D3D12\\".as_ptr().cast());

const SIZE: u64 = 4;
const PITCH: u64 = 256;

fn main() -> windows::core::Result<()> {
    let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
    let adapter: IDXGIAdapter1 =
        unsafe { factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) }?;
    let mut device: Option<ID3D12Device> = None;
    unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }?;
    let device = device.unwrap();
    let device10: ID3D12Device10 = device.cast()?;

    let desc = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: SIZE,
        Height: SIZE as u32,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION { Width: 0, Height: 0, Depth: 0 },
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut texture: Option<ID3D12Resource> = None;
    // Made in the render target layout, the way the layer makes a title's.
    unsafe {
        device10.CreateCommittedResource3(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_BARRIER_LAYOUT_RENDER_TARGET,
            None,
            None::<&ID3D12ProtectedResourceSession>,
            None,
            &mut texture,
        )
    }?;
    let texture = texture.unwrap();

    let readback_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: PITCH * SIZE,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let upload = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let mut readback: Option<ID3D12Resource> = None;
    unsafe {
        device.CreateCommittedResource(
            &upload,
            D3D12_HEAP_FLAG_NONE,
            &readback_desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut readback,
        )
    }?;
    let readback = readback.unwrap();

    let queue: ID3D12CommandQueue = unsafe {
        device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })
    }?;
    let allocator: ID3D12CommandAllocator = unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }?;
    let list: ID3D12GraphicsCommandList =
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None) }?;

    // A render target view in a heap of its own.
    let rtv_desc = D3D12_DESCRIPTOR_HEAP_DESC {
        Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
        NumDescriptors: 1,
        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
        NodeMask: 0,
    };
    let rtv_heap: ID3D12DescriptorHeap = unsafe { device.CreateDescriptorHeap(&rtv_desc) }?;
    let rtv = unsafe { rtv_heap.GetCPUDescriptorHandleForHeapStart() };
    unsafe {
        device.CreateRenderTargetView(&texture, None, rtv);
        list.ClearRenderTargetView(rtv, &[1.0, 0.0, 0.0, 1.0], None);
    }

    // 1. render target -> copy source, the legacy way.
    unsafe { list.ResourceBarrier(&[transition(&texture, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE)]) };
    let mut placed = D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(texture.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    };
    let mut foot = D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(readback.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    Width: SIZE as u32,
                    Height: SIZE as u32,
                    Depth: 1,
                    RowPitch: PITCH as u32,
                },
            },
        },
    };
    unsafe { list.CopyTextureRegion(&foot, 0, 0, 0, &placed, None) };
    // 2. and back to the render target layout, as the next frame would.
    unsafe { list.ResourceBarrier(&[transition(&texture, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET)]) };
    unsafe { list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]) };
    unsafe { list.Close()? };
    let lists = [Some(list.cast::<ID3D12CommandList>().unwrap())];
    unsafe { queue.ExecuteCommandLists(&lists) };

    let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }?;
    unsafe { queue.Signal(&fence, 1)? };
    let mut spin = 0u64;
    while unsafe { fence.GetCompletedValue() } < 1 && spin < 400_000_000 {
        spin += 1;
        std::hint::spin_loop();
    }
    println!("fence at {} (waited {spin} spins)", unsafe { fence.GetCompletedValue() });
    println!("device removed reason: {:?}", unsafe { device.GetDeviceRemovedReason() });

    let mut mapped = core::ptr::null_mut();
    unsafe { readback.Map(0, None, Some(&mut mapped)) }?;
    let pixel: [u8; 4] = unsafe { *(mapped as *const [u8; 4]) };
    unsafe { readback.Unmap(0, None) };
    println!("pixel read back: {pixel:02x?} (red, alpha 0xff is what the clear wrote)");
    assert_eq!(pixel, [0xff, 0x00, 0x00, 0xff], "the clear did not land");
    println!("legacy barriers: the device works, and the pixels are right");
    let _ = &mut placed;
    Ok(())
}

fn transition(
    texture: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(texture.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}
