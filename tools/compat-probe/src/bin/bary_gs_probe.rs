//! Milestone B, second half: the geometry shader the layer builds
//! (`larp_shader::emit::bary_gs`) draws the weights on the real card.
//!
//! The vertex shader invents a triangle and passes nothing else. The layer
//! builds a geometry shader from the two compiled shaders' signatures: it
//! passes the vertex shader's outputs through and writes (1, 0), (0, 1),
//! (0, 0) at the three corners. The pixel shader reads the interpolated
//! attribute (`BARY`) and paints it as a colour, so the picture **is** the
//! weights. Then the pixels are read back.
//!
//! Runs beside `D3D12\D3D12Core.dll` (the Agility SDK), and needs `dxc.exe`
//! from the Windows SDK to compile shader model 6.0.

#![allow(non_upper_case_globals)]

use std::mem::ManuallyDrop;

use windows::Win32::Graphics::Direct3D::{
    D3D_FEATURE_LEVEL_12_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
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

const SIZE: u32 = 256;
const PITCH: u64 = 1024;

const HLSL: &str = r#"
struct VsOut { float4 pos : SV_Position; };

// The three corners of one triangle, from the vertex id: no vertex buffer,
// nothing to link wrongly.
VsOut vs_main(uint id : SV_VertexID) {
    float2 p[3] = { float2(-0.8, -0.8), float2(0.8, -0.8), float2(0.0, 0.9) };
    VsOut o;
    o.pos = float4(p[id], 0.0, 1.0);
    return o;
}

// The weights, as a colour: red at the first corner, green at the second,
// blue at the third. This is what the layer's pixel shaders read instead of
// SV_Barycentrics.
float4 ps_main(float2 BARY : BARY) : SV_Target {
    return float4(BARY.x, BARY.y, 1.0 - BARY.x - BARY.y, 1.0);
}

// The same without any input: the control for "is the geometry stage slot
// itself accepted".
float4 ps_plain() : SV_Target {
    return float4(0.2, 0.4, 0.6, 1.0);
}
"#;

/// The `dxc.exe` of the Windows SDK: shader model 6 signatures, which the
/// layer's geometry shader links with.
const DXC: &str = "C:/Program Files (x86)/Windows Kits/10/bin/10.0.26100.0/x64/dxc.exe";

fn main() {
    if let Err(e) = run() {
        eprintln!("errore: {e:?}");
        std::process::exit(1);
    }
}

fn run() -> windows::core::Result<()> {
    // The debug layer names what the runtime refuses, when the SDK's layers
    // are beside the program.
    unsafe {
        let mut debug: Option<ID3D12Debug> = None;
        if D3D12GetDebugInterface(&mut debug).is_ok()
            && let Some(debug) = debug
        {
            debug.EnableDebugLayer();
            eprintln!("debug layer: on");
        }
    }
    let mut made: Option<ID3D12Device> = None;
    // SAFETY: plain device creation on the default adapter.
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut made) }?;
    let device = made.expect("un device D3D12");

    let vs = dxc("vs_main", "vs_6_0");
    let ps = dxc("ps_main", "ps_6_0");
    println!("shader: vs {} byte, ps {} byte", vs.len(), ps.len());
    let gs = larp_shader::emit::bary_gs(&vs, &ps).expect("the geometry shader is built");
    assert!(!gs.is_empty(), "a geometry shader");
    println!(
        "geometry shader del layer: {} byte, legge i pesi: {}",
        gs.len(),
        larp_shader::emit::needs_weights(&ps)
    );

    let root = empty_root(&device)?;
    // Control 1: no geometry stage at all.
    let plain = dxc("ps_plain", "ps_6_0");
    match make_pso(&device, &root, &vs, &[], &plain) {
        Ok(_) => println!("controllo 1: VS + PS senza GS: creato"),
        Err(e) => println!("controllo 1: VS + PS senza GS: {e:?}"),
    }
    // Control 2: the rectangle stage, the layer's own synthetic geometry
    // shader, in the same slot.
    match larp_shader::emit::rect_list_gs(&vs, Some(&plain)) {
        Ok(rect) => match make_pso(&device, &root, &vs, &rect, &plain) {
            Ok(_) => println!("controllo 2: VS + GS rettangoli + PS: creato"),
            Err(e) => println!("controllo 2: VS + GS rettangoli + PS: {e:?}"),
        },
        Err(e) => println!("controllo 2: GS rettangoli non costruito: {e:?}"),
    }
    let pso = match make_pso(&device, &root, &vs, &gs, &ps) {
        Ok(pso) => pso,
        Err(e) => {
            messages(&device);
            return Err(e);
        }
    };
    println!("pipeline state: creato (VS + GS + PS)");

    let (target, _rtv_heap, rtv) = render_target(&device)?;
    eprintln!("step: target");
    let readback = readback(&device, u64::from(SIZE) * PITCH)?;
    eprintln!("step: readback");
    let queue: ID3D12CommandQueue = unsafe {
        device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })
    }?;
    let allocator: ID3D12CommandAllocator = unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }?;
    let list: ID3D12GraphicsCommandList =
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None) }?;

    let viewport = D3D12_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: SIZE as f32, Height: SIZE as f32, MinDepth: 0.0, MaxDepth: 1.0 };
    let scissor = windows::Win32::Foundation::RECT { left: 0, top: 0, right: SIZE as i32, bottom: SIZE as i32 };
    unsafe {
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        list.RSSetViewports(&[viewport]);
        list.RSSetScissorRects(&[scissor]);
        list.SetGraphicsRootSignature(&root);
        list.SetPipelineState(&pso);
        eprintln!("step: recorded the pipeline");
        list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list.DrawInstanced(3, 1, 0, 0);
        list.ResourceBarrier(&[transition(&target, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.CopyTextureRegion(&footprint(&readback), 0, 0, 0, &placed(&target), None);
        eprintln!("step: before close");
        list.Close()?;
        eprintln!("step: closed");
    }
    let lists = [Some(list.cast::<ID3D12CommandList>().unwrap())];
    unsafe { queue.ExecuteCommandLists(&lists) };
    let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }?;
    unsafe { queue.Signal(&fence, 1)? };
    let mut spin = 0u64;
    while unsafe { fence.GetCompletedValue() } < 1 && spin < 400_000_000 {
        spin += 1;
        std::hint::spin_loop();
    }
    println!(
        "fence {}; device removed: {:?}",
        unsafe { fence.GetCompletedValue() },
        unsafe { device.GetDeviceRemovedReason() }
    );

    let mut mapped = std::ptr::null_mut();
    unsafe { readback.Map(0, None, Some(&mut mapped)) }?;
    let pixel = |x: u32, y: u32| -> [u8; 3] {
        let at = (y as usize) * (PITCH as usize) + (x as usize) * 4;
        // SAFETY: inside the mapped row pitch of the readback buffer.
        let b = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>().add(at), 3) };
        [b[0], b[1], b[2]]
    };
    // Inside the triangle, near each corner: (-0.8, -0.8) lands at pixel
    // (26, 230) of the buffer (row 0 is the top), (0.8, -0.8) at (230, 230),
    // (0, 0.9) at (128, 13).
    let (left, right, top, middle) = (
        pixel(36, 222),
        pixel(220, 222),
        pixel(128, 22),
        pixel(SIZE / 2, SIZE / 2),
    );
    write_ppm(mapped, "bary_gs.ppm");
    unsafe { readback.Unmap(0, None) };
    println!("angolo sinistro {left:?} (rosso), destro {right:?} (verde), alto {top:?} (blu), centro {middle:?}");

    let looks = |c: [u8; 3], big: usize| c[big] > 180 && c[(big + 1) % 3] < 80 && c[(big + 2) % 3] < 80;
    let ok = looks(left, 0) && looks(right, 1) && looks(top, 2);
    println!(
        "geometry shader: i pesi arrivano interpolati e al posto giusto: {}",
        if ok { "SÌ" } else { "NO" }
    );
    if !ok {
        std::process::exit(2);
    }
    Ok(())
}

/// What the debug layer said, line by line.
fn messages(device: &ID3D12Device) {
    if let Ok(queue) = device.cast::<ID3D12InfoQueue>() {
        unsafe {
            let n = queue.GetNumStoredMessages();
            for i in 0..n {
                let mut len = 0usize;
                if queue.GetMessage(i, None, &mut len).is_ok() && len > 0 {
                    let mut bytes = vec![0u8; len];
                    let msg = bytes.as_mut_ptr().cast::<D3D12_MESSAGE>();
                    if queue.GetMessage(i, Some(msg), &mut len).is_ok() {
                        let text = std::slice::from_raw_parts((*msg).pDescription, (*msg).DescriptionByteLength as usize);
                        eprintln!("debug layer: {}", String::from_utf8_lossy(text));
                    }
                }
            }
        }
    }
}

fn dxc(entry: &str, profile: &str) -> Vec<u8> {
    let dir = std::env::temp_dir().join("larp-bary-gs");
    std::fs::create_dir_all(&dir).expect("a temp folder");
    let src = dir.join("bary.hlsl");
    let out = dir.join(format!("{entry}.dxil"));
    std::fs::write(&src, HLSL).expect("the shader source");
    let status = std::process::Command::new(DXC)
        .arg("-T")
        .arg(profile)
        .arg("-E")
        .arg(entry)
        .arg("-Fo")
        .arg(&out)
        .arg(&src)
        .status()
        .expect("dxc.exe runs");
    assert!(status.success(), "dxc compiled {entry}");
    std::fs::read(&out).expect("the compiled shader")
}

fn empty_root(device: &ID3D12Device) -> windows::core::Result<ID3D12RootSignature> {
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: 0,
        pParameters: std::ptr::null(),
        NumStaticSamplers: 0,
        pStaticSamplers: std::ptr::null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    };
    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    unsafe { D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, Some(&mut errors))? };
    let blob = blob.expect("a serialized root signature");
    unsafe {
        device.CreateRootSignature(
            0,
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize() as usize),
        )
    }
}

fn make_pso(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    vs: &[u8],
    gs: &[u8],
    ps: &[u8],
) -> windows::core::Result<ID3D12PipelineState> {
    // An empty stage is the default (`null` pointer): a dangling pointer
    // with no length crashes the runtime.
    let code = |bytes: &[u8]| {
        if bytes.is_empty() {
            D3D12_SHADER_BYTECODE::default()
        } else {
            D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() }
        }
    };
    let mut rasterizer = D3D12_RASTERIZER_DESC::default();
    rasterizer.FillMode = D3D12_FILL_MODE_SOLID;
    rasterizer.CullMode = D3D12_CULL_MODE_NONE;
    rasterizer.DepthClipEnable = true.into();
    let mut blend = D3D12_BLEND_DESC::default();
    blend.RenderTarget[0].SrcBlend = D3D12_BLEND_ONE;
    blend.RenderTarget[0].DestBlend = D3D12_BLEND_ZERO;
    blend.RenderTarget[0].BlendOp = D3D12_BLEND_OP_ADD;
    blend.RenderTarget[0].SrcBlendAlpha = D3D12_BLEND_ONE;
    blend.RenderTarget[0].DestBlendAlpha = D3D12_BLEND_ZERO;
    blend.RenderTarget[0].BlendOpAlpha = D3D12_BLEND_OP_ADD;
    blend.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
    let mut depth = D3D12_DEPTH_STENCIL_DESC::default();
    depth.DepthEnable = false.into();
    depth.DepthWriteMask = D3D12_DEPTH_WRITE_MASK_ZERO;
    depth.DepthFunc = D3D12_COMPARISON_FUNC_ALWAYS;
    depth.StencilEnable = false.into();
    for face in [&mut depth.FrontFace, &mut depth.BackFace] {
        face.StencilFailOp = D3D12_STENCIL_OP_KEEP;
        face.StencilDepthFailOp = D3D12_STENCIL_OP_KEEP;
        face.StencilPassOp = D3D12_STENCIL_OP_KEEP;
        face.StencilFunc = D3D12_COMPARISON_FUNC_ALWAYS;
    }
    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC::default();
    desc.pRootSignature = ManuallyDrop::new(Some(root.clone()));
    desc.VS = code(vs);
    desc.GS = code(gs);
    desc.PS = code(ps);
    desc.RasterizerState = rasterizer;
    desc.BlendState = blend;
    desc.DepthStencilState = depth;
    desc.SampleMask = u32::MAX;
    desc.SampleDesc = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
    desc.InputLayout = D3D12_INPUT_LAYOUT_DESC::default();
    desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    desc.NumRenderTargets = 1;
    desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.DSVFormat = DXGI_FORMAT_UNKNOWN;
    unsafe { device.CreateGraphicsPipelineState(&desc) }
}

fn render_target(
    device: &ID3D12Device,
) -> windows::core::Result<(ID3D12Resource, ID3D12DescriptorHeap, D3D12_CPU_DESCRIPTOR_HANDLE)> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(SIZE),
        Height: SIZE,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut texture: Option<ID3D12Resource> = None;
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            None,
            &mut texture,
        )
    }?;
    let texture = texture.expect("a render target");
    let heap_desc = D3D12_DESCRIPTOR_HEAP_DESC {
        Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
        NumDescriptors: 1,
        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
        NodeMask: 0,
    };
    let rtv_heap: ID3D12DescriptorHeap = unsafe { device.CreateDescriptorHeap(&heap_desc) }?;
    let rtv = unsafe { rtv_heap.GetCPUDescriptorHandleForHeapStart() };
    unsafe { device.CreateRenderTargetView(&texture, None, rtv) };
    // The heap comes back with the handle: a view lives in its heap, and a
    // dropped heap leaves the handle pointing at freed memory (it crashed
    // the first run of this probe).
    Ok((texture, rtv_heap, rtv))
}

fn readback(device: &ID3D12Device, bytes: u64) -> windows::core::Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let mut buffer: Option<ID3D12Resource> = None;
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut buffer,
        )
    }?;
    Ok(buffer.expect("a readback buffer"))
}

fn transition(resource: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(resource.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

fn placed(target: &ID3D12Resource) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(target.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    }
}

fn footprint(buffer: &ID3D12Resource) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(buffer.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    Width: SIZE,
                    Height: SIZE,
                    Depth: 1,
                    RowPitch: PITCH as u32,
                },
            },
        },
    }
}

/// The picture as a PPM, for looking at it.
fn write_ppm(mapped: *mut core::ffi::c_void, name: &str) {
    let mut out = format!("P6\n{SIZE} {SIZE}\n255\n").into_bytes();
    for y in (0..SIZE).rev() {
        for x in 0..SIZE {
            let at = (y as usize) * (PITCH as usize) + (x as usize) * 4;
            // SAFETY: inside the mapped row pitch.
            let b = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>().add(at), 3) };
            out.extend_from_slice(b);
        }
    }
    let _ = std::fs::write(name, out);
    println!("scritto {name}");
}
