//! compat-probe: the idea of `larp-gpu/src/compat`, shown on the real GPU.
//!
//! It does three things, in order:
//!
//! 1. asks the graphics card what it can do;
//! 2. prints what the compat layer would answer instead;
//! 3. runs a real command stream that uses **old-style** waits where the layer
//!    today asks for new ones, and checks the card accepted it.
//!
//! Step 3 is the point: the card cannot do the new thing, but it runs the same
//! work written the old way. That is the whole idea, in one command list.
//!
//! Run it with:
//!
//! ```text
//! cargo run --release --manifest-path tools/compat-probe/Cargo.toml
//! ```

use std::mem::{ManuallyDrop, size_of_val};

use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter3, IDXGIFactory4,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

fn main() {
    if let Err(e) = run() {
        eprintln!("errore: {e}");
        std::process::exit(1);
    }
}

fn run() -> windows::core::Result<()> {
    let device = make_device();
    println!("scheda: {}", adapter_name(&device).unwrap_or_else(|_| "sconosciuta".into()));
    println!();

    let caps = read_caps(&device);
    println!("--- cosa dice la scheda (domanda vera al driver) ---");
    line("enhanced barriers (barrier nuove)", caps.0);
    line("mesh shader (SM 6.6)", caps.1);
    line("SV_Barycentrics", caps.2);
    line("ray tracing (DXR)", caps.3);
    println!();

    println!("--- cosa risponderebbe il layer compat ---");
    line("enhanced barriers (barrier nuove)", true);
    line("mesh shader (SM 6.6)", true);
    line("SV_Barycentrics", true);
    line("ray tracing (DXR)", true);
    println!("  (le promesse vengono mantenute con: barrier vecchie, compute + draw, attributo, raggi in compute)");
    println!();

    println!("--- prova: barrier nuove scritte in vecchio stile ---");
    println!("  la scheda non sa fare ID3D12GraphicsCommandList7::Barrier (barrier nuove),");
    println!("  ma sa fare ResourceBarrier (barrier vecchie). Registriamo 3 transizioni vecchie");
    println!("  al posto di una barrier nuova e le eseguiamo davvero:");
    let reason = barrier_demo(&device)?;
    println!("  esito: {reason:?}");
    println!("  se qui sopra c'e' Ok(()), la GPU ha accettato il comando tradotto.");
    println!();
    println!("Questa e' la prima riga di compat/barriers.rs che funziona su una scheda");
    println!("che non conosce quelle barrier. Da qui: barycentrics, poi mesh, poi raggi.");
    Ok(())
}

fn line(what: &str, yes: bool) {
    println!("  {:<38} {}", what, if yes { "SI" } else { "no" });
}

fn make_device() -> ID3D12Device {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain device creation on the default adapter.
    match unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) } {
        Ok(()) => device.expect("un device D3D12"),
        Err(e) => {
            eprintln!("D3D12CreateDevice non e' riuscito: {e}");
            std::process::exit(2);
        }
    }
}

fn adapter_name(device: &ID3D12Device) -> windows::core::Result<String> {
    // SAFETY: plain DXGI calls on a live device.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let adapter: IDXGIAdapter3 = factory.EnumAdapterByLuid(device.GetAdapterLuid())?;
        let desc = adapter.GetDesc1()?;
        let end = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        Ok(String::from_utf16_lossy(&desc.Description[..end]))
    }
}

/// The four answers, as the driver gives them today.
fn read_caps(device: &ID3D12Device) -> (bool, bool, bool, bool) {
    // SAFETY: every query writes a struct of the size given with it.
    unsafe {
        let mut options7 = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
        let mesh = device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS7,
                (&raw mut options7).cast(),
                size_of_val(&options7) as u32,
            )
            .is_ok()
            && options7.MeshShaderTier.0 != 0;

        let mut options3 = D3D12_FEATURE_DATA_D3D12_OPTIONS3::default();
        let bary = device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS3,
                (&raw mut options3).cast(),
                size_of_val(&options3) as u32,
            )
            .is_ok()
            && options3.BarycentricsSupported.as_bool();

        let mut options5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        let dxr = device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS5,
                (&raw mut options5).cast(),
                size_of_val(&options5) as u32,
            )
            .is_ok()
            && options5.RaytracingTier.0 != 0;

        // The query the layer fails on today. A Windows 10 runtime that does not
        // know OPTIONS12 answers "no" here.
        let mut options12 = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
        let barriers = device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS12,
                (&raw mut options12).cast(),
                size_of_val(&options12) as u32,
            )
            .is_ok()
            && options12.EnhancedBarriersSupported.as_bool();

        (barriers, mesh, bary, dxr)
    }
}

/// A buffer, three transitions, one submission. This is the translation of a
/// new-style barrier group into old-style transitions, running on the card.
fn barrier_demo(device: &ID3D12Device) -> windows::core::Result<windows::core::Result<()>> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: 65536,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain resource creation; created in COPY_DEST and moved by the
    // transitions below, which is what the layer does for a texture made in a
    // layout by the new API.
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut made,
        )?;
    }
    let resource = made.expect("un buffer");

    // SAFETY: object creation on the live device.
    let (queue, list) = unsafe {
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })?;
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
        (queue, list)
    };

    // SAFETY: an open list; the barriers name live resources; the fence and the
    // event stay alive until the wait returns.
    unsafe {
        list.ResourceBarrier(&[transition(&resource, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
        list.ResourceBarrier(&[transition(
            &resource,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )]);
        list.ResourceBarrier(&[transition(
            &resource,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )]);
        list.Close()?;
        queue.ExecuteCommandLists(&[Some(list.cast()?)]);

        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        queue.Signal(&fence, 1)?;
        let event = CreateEventW(None, false, false, None)?;
        fence.SetEventOnCompletion(1, event)?;
        let waited = WaitForSingleObject(event, INFINITE);
        let _ = CloseHandle(event);
        if waited != WAIT_OBJECT_0 {
            eprintln!("  la GPU non ha finito in tempo (wait {waited:?})");
        }
        Ok(device.GetDeviceRemovedReason())
    }
}

/// One old-style transition, built the way `host::transition` builds it.
fn transition(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer; the barrier never releases it.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}
