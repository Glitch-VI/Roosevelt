//! bary-triangle: the barycentric substitute, drawn and read back.
//!
//! The card has no `SV_Barycentrics`. So we do what `compat/bary.rs` plans:
//! each vertex carries its own corner weight as an ordinary attribute, and the
//! rasteriser interpolates it. If the idea is right, the picture shows shapes
//! whose three corners are red, green and blue: the colour is the weight itself.
//!
//! Two draws, one picture:
//!
//! - **top**: one triangle from a plain list, weights by `bary::weights`;
//! - **bottom**: the same kind of shape built from a 4-vertex **strip**, through
//!   `bary::expand`, which turns it into a list and flips the winding of the odd
//!   triangle. This is the part of `bary.rs` that a triangle alone cannot test.
//!
//! It draws offscreen (256x256), reads the texture back and writes
//! `bary_triangle.ppm`.
//!
//! Run:
//!
//! ```text
//! cargo run --release --manifest-path tools/compat-probe/Cargo.toml --bin bary_triangle
//! ```

// The real module, compiled into this tool: the demo must use the same code the
// layer will use, not a copy of it.
#[path = "../../../../crates/larp-gpu/src/compat/bary.rs"]
mod bary;

use std::mem::{ManuallyDrop, size_of_val};

use windows::core::{Interface, PCSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_FEATURE_LEVEL_12_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SHADER_MACRO, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R32G32B32_FLOAT, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

/// One vertex: a position, and the corner weight the layer adds.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Vertex {
    pos: [f32; 3],
    bary: [f32; 3],
}

const SIZE: u32 = 256;

const SHADERS: &str = r#"
struct VsIn  { float3 pos : POSITION; float3 bary : BARY; };
struct VsOut { float4 pos : SV_Position; float3 bary : BARY; };

VsOut vs_main(VsIn i) {
    VsOut o;
    o.pos = float4(i.pos, 1.0);
    o.bary = i.bary;
    return o;
}

// The colour IS the weight: red at the first vertex, green at the second,
// blue at the third, mixed in between by the hardware interpolator.
float4 ps_main(VsOut i) : SV_Target {
    return float4(i.bary, 1.0);
}
"#;

fn main() {
    if let Err(e) = run() {
        eprintln!("errore: {e}");
        std::process::exit(1);
    }
}

/// The top shape: one triangle, three vertices, in a list.
fn top_triangle() -> Vec<Vertex> {
    let pos = [[-0.9f32, 0.05, 0.0], [0.9, 0.05, 0.0], [0.0, 0.9, 0.0]];
    (0..3)
        .map(|i| Vertex { pos: pos[i], bary: bary::weights(i as u32) })
        .collect()
}

/// The bottom shape: a 4-vertex strip, run through `bary::expand`.
///
/// A strip of 4 vertices is 2 triangles: (0,1,2) and (2,1,3) after the winding
/// flip. The layer expands it, then gives every entry of the list its weight by
/// its place in the list.
fn bottom_strip() -> (Vec<Vertex>, Vec<u32>, Vec<u32>) {
    let strip: Vec<Vertex> = [
        [-0.9f32, -0.9, 0.0],
        [0.9, -0.9, 0.0],
        [-0.9, -0.05, 0.0],
        [0.9, -0.05, 0.0],
    ]
    .into_iter()
    .map(|pos| Vertex { pos, bary: [0.0; 3] })
    .collect();

    let source: Vec<u32> = (0..strip.len() as u32).collect();
    let expanded = bary::expand(bary::Primitive::Strip, &source, strip.len() as u32);
    let vertices: Vec<Vertex> = expanded
        .iter()
        .enumerate()
        .map(|(place, &id)| Vertex {
            pos: strip[id as usize].pos,
            bary: bary::weights(place as u32),
        })
        .collect();
    (vertices, source, expanded)
}

fn run() -> windows::core::Result<()> {
    // SAFETY: an optional SDK layer; harmless when it is not installed.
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
    println!("scheda pronta");

    let vs = compile("vs_main", "vs_5_0")?;
    let ps = compile("ps_main", "ps_5_0")?;

    let root: ID3D12RootSignature = {
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: 0,
            pParameters: std::ptr::null(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
        };
        let mut blob: Option<ID3DBlob> = None;
        let mut error: Option<ID3DBlob> = None;
        // SAFETY: plain serialization of a local description.
        unsafe {
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, Some(&mut error))?
        };
        let blob = blob.expect("a serialized root signature");
        // SAFETY: the blob is the serialized signature and outlives the call.
        unsafe {
            device.CreateRootSignature(
                0,
                std::slice::from_raw_parts(
                    blob.GetBufferPointer().cast::<u8>(),
                    blob.GetBufferSize() as usize,
                ),
            )?
        }
    };

    // The semantic names must end with a zero byte: the old PCSTR trick of
    // pointing at a Rust string is not valid, because the bytes after it are not
    // a terminator.
    let layout = [
        input_element(b"POSITION\0", DXGI_FORMAT_R32G32B32_FLOAT, 0),
        input_element(b"BARY\0", DXGI_FORMAT_R32G32B32_FLOAT, 12),
    ];

    let pso: ID3D12PipelineState = {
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
        desc.VS = bytecode(&vs);
        desc.PS = bytecode(&ps);
        desc.RasterizerState = rasterizer;
        desc.BlendState = blend;
        desc.DepthStencilState = depth;
        desc.SampleMask = u32::MAX;
        desc.SampleDesc = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
        desc.InputLayout = D3D12_INPUT_LAYOUT_DESC {
            pInputElementDescs: layout.as_ptr(),
            NumElements: layout.len() as u32,
        };
        desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        desc.NumRenderTargets = 1;
        desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
        desc.DSVFormat = DXGI_FORMAT_UNKNOWN;
        // SAFETY: a complete description with valid pointers.
        unsafe { device.CreateGraphicsPipelineState(&desc)? }
    };
    eprintln!("step: pipeline state ok");

    // Two vertex buffers: the list triangle, and the expanded strip.
    let top = top_triangle();
    let (bottom, strip_ids, expanded) = bottom_strip();
    println!(
        "strip di {} vertici -> lista {:?} ({} vertici disegnati)",
        strip_ids.len(),
        expanded,
        bottom.len()
    );
    let top_buffer = upload(&device, &top)?;
    let bottom_buffer = upload(&device, &bottom)?;
    eprintln!("step: vertex buffers ok");

    let target = {
        let mut texture: Option<ID3D12Resource> = None;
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
        // SAFETY: plain texture creation.
        unsafe {
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                None,
                &mut texture,
            )?
        };
        texture.expect("una texture di destinazione")
    };

    let rtv_heap = {
        // SAFETY: plain heap creation and view.
        unsafe {
            let heap: ID3D12DescriptorHeap =
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })?;
            device.CreateRenderTargetView(&target, None, heap.GetCPUDescriptorHandleForHeapStart());
            heap
        }
    };

    // SAFETY: every object is alive for the whole recorded stream.
    unsafe {
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })?;
        let allocator: ID3D12CommandAllocator =
            device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;

        let rtv = rtv_heap.GetCPUDescriptorHandleForHeapStart();
        list.ClearRenderTargetView(rtv, &[0.05, 0.05, 0.08, 1.0], None);
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        list.SetGraphicsRootSignature(&root);
        list.SetPipelineState(&pso);
        list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

        // Top half: the list triangle, 3 vertices.
        list.RSSetViewports(&[viewport(0, 0, SIZE, SIZE / 2)]);
        list.RSSetScissorRects(&[scissor(0, 0, SIZE, SIZE / 2)]);
        list.IASetVertexBuffers(0, Some(&[view(&top_buffer, top.len())]));
        list.DrawInstanced(top.len() as u32, 1, 0, 0);

        // Bottom half: the expanded strip, 6 vertices from 4.
        list.RSSetViewports(&[viewport(SIZE / 2, 0, SIZE, SIZE / 2)]);
        list.RSSetScissorRects(&[scissor(SIZE / 2, 0, SIZE, SIZE / 2)]);
        list.IASetVertexBuffers(0, Some(&[view(&bottom_buffer, bottom.len())]));
        list.DrawInstanced(bottom.len() as u32, 1, 0, 0);

        // Read the picture back.
        list.ResourceBarrier(&[transition(
            &target,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        let desc = target.GetDesc();
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut rows = 0u32;
        let mut row_bytes = 0u64;
        let mut total = 0u64;
        device.GetCopyableFootprints(
            &desc,
            0,
            1,
            0,
            Some(&mut footprint),
            Some(&mut rows),
            Some(&mut row_bytes),
            Some(&mut total),
        );

        let mut readback: Option<ID3D12Resource> = None;
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &buffer_desc(total),
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut readback,
        )?;
        let readback = readback.expect("un buffer di lettura");
        list.CopyTextureRegion(
            &D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(readback.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
            },
            0,
            0,
            0,
            &D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(target.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            },
            None,
        );

        list.Close()?;
        queue.ExecuteCommandLists(&[Some(list.cast()?)]);

        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        queue.Signal(&fence, 1)?;
        let event = CreateEventW(None, false, false, None)?;
        fence.SetEventOnCompletion(1, event)?;
        WaitForSingleObject(event, INFINITE);
        let _ = CloseHandle(event);
        device.GetDeviceRemovedReason()?;
        eprintln!("step: submitted and waited");

        let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
        readback.Map(0, None, Some(&mut data))?;
        let bytes = std::slice::from_raw_parts(data.cast::<u8>(), total as usize);
        let offset = footprint.Offset as usize;
        let pitch = footprint.Footprint.RowPitch as usize;
        let mut out = Vec::with_capacity((SIZE * SIZE * 3) as usize + 32);
        out.extend_from_slice(format!("P6\n{} {}\n255\n", SIZE, SIZE).as_bytes());
        for row in 0..SIZE as usize {
            let start = offset + row * pitch;
            for column in 0..SIZE as usize {
                let px = start + column * 4;
                out.extend_from_slice(&[bytes[px], bytes[px + 1], bytes[px + 2]]);
            }
        }
        readback.Unmap(0, None);
        std::fs::write("bary_triangle.ppm", &out)?;
        println!("fatto: bary_triangle.ppm ({}x{}), {} byte", SIZE, SIZE, out.len());
        let _ = size_of_val(&top);
    }
    Ok(())
}

fn upload(device: &ID3D12Device, vertices: &[Vertex]) -> windows::core::Result<ID3D12Resource> {
    let bytes = size_of_val(vertices) as u64;
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: plain creation and mapping of an upload buffer, which stays
    // mapped: the GPU reads it until the process ends.
    unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &buffer_desc(bytes),
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut buffer,
        )?;
        let buffer = buffer.expect("un vertex buffer");
        let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        buffer.Map(0, None, Some(&mut ptr))?;
        std::ptr::copy_nonoverlapping(
            vertices.as_ptr().cast::<u8>(),
            ptr.cast::<u8>(),
            bytes as usize,
        );
        Ok(buffer)
    }
}

fn view(buffer: &ID3D12Resource, vertices: usize) -> D3D12_VERTEX_BUFFER_VIEW {
    D3D12_VERTEX_BUFFER_VIEW {
        // SAFETY: a live buffer's address; the view is read during the record.
        BufferLocation: unsafe { buffer.GetGPUVirtualAddress() },
        SizeInBytes: (vertices * std::mem::size_of::<Vertex>()) as u32,
        StrideInBytes: std::mem::size_of::<Vertex>() as u32,
    }
}

fn viewport(top: u32, left: u32, width: u32, height: u32) -> D3D12_VIEWPORT {
    D3D12_VIEWPORT {
        TopLeftX: left as f32,
        TopLeftY: top as f32,
        Width: width as f32,
        Height: height as f32,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    }
}

fn scissor(top: u32, left: u32, width: u32, height: u32) -> windows::Win32::Foundation::RECT {
    windows::Win32::Foundation::RECT {
        left: left as i32,
        top: top as i32,
        right: (left + width) as i32,
        bottom: (top + height) as i32,
    }
}

fn buffer_desc(bytes: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    }
}

fn input_element(
    semantic_with_zero: &'static [u8],
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    offset: u32,
) -> D3D12_INPUT_ELEMENT_DESC {
    D3D12_INPUT_ELEMENT_DESC {
        SemanticName: PCSTR::from_raw(semantic_with_zero.as_ptr()),
        SemanticIndex: 0,
        Format: format,
        InputSlot: 0,
        AlignedByteOffset: offset,
        InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
        InstanceDataStepRate: 0,
    }
}

fn bytecode(blob: &ID3DBlob) -> D3D12_SHADER_BYTECODE {
    // SAFETY: the blob outlives the pipeline state it is copied into.
    unsafe {
        D3D12_SHADER_BYTECODE {
            pShaderBytecode: blob.GetBufferPointer(),
            BytecodeLength: blob.GetBufferSize(),
        }
    }
}

fn compile(entry: &str, profile: &str) -> windows::core::Result<ID3DBlob> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let entry = std::ffi::CString::new(entry).expect("entry point");
    let profile = std::ffi::CString::new(profile).expect("profile");
    // SAFETY: the source outlives the call; the blobs are ours.
    let result = unsafe {
        D3DCompile(
            SHADERS.as_ptr().cast(),
            SHADERS.len(),
            PCSTR::from_raw(b"bary_triangle.hlsl\0".as_ptr()),
            None::<*const D3D_SHADER_MACRO>,
            None,
            PCSTR::from_raw(entry.as_ptr().cast()),
            PCSTR::from_raw(profile.as_ptr().cast()),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if result.is_err() {
        if let Some(errors) = errors {
            // SAFETY: the blob holds text the compiler wrote.
            let text = unsafe {
                std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize() as usize,
                ))
            };
            eprintln!("{text}");
        }
    }
    result?;
    code.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))
}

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
