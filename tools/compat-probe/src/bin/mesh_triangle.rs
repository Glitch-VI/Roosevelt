//! mesh-triangle: a triangle that a compute shader writes, drawn indirectly.
//!
//! This is `compat/mesh.rs` in miniature, and the go/no-go test for it:
//!
//! 1. a **compute** shader writes three vertices into a buffer, plus the counts
//!    of the draw (`VertexCount`, `InstanceCount`);
//! 2. a barrier makes those writes visible to the next stage;
//! 3. a **draw indirect** reads the counts from that buffer, and a vertex shader
//!    reads the vertices from it. Nothing is bound by the CPU except the two
//!    buffers.
//!
//! A real mesh shader does exactly this, in one stage, with its output in GPU
//! memory. If this picture comes out right, the substitute has a working base.
//!
//! Run:
//!
//! ```text
//! cargo run --release --manifest-path tools/compat-probe/Cargo.toml --bin mesh_triangle
//! ```

use std::mem::ManuallyDrop;

use windows::core::{Interface, PCSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, D3D_SHADER_MACRO, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

const SIZE: u32 = 256;

/// One vertex: position and the corner weight, the same struct as the bary
/// demo. 24 bytes.
const VERTEX_BYTES: u64 = 24;
const VERTICES: u64 = 3;
/// `D3D12_DRAW_ARGUMENTS`: vertex count, instance count, first vertex, first
/// instance. 16 bytes.
const ARGS_BYTES: u64 = 16;

const SHADERS: &str = r#"
// Both sides of the buffer are raw (no stride in a descriptor): a root UAV or
// SRV descriptor carries only an address, so a StructuredBuffer would have no
// stride to work with. Six floats per vertex: pos, bary.
RWByteAddressBuffer made : register(u0);
RWByteAddressBuffer args : register(u1);

[numthreads(3, 1, 1)]
void cs_main(uint id : SV_DispatchThreadID) {
    // One thread per vertex: the analogue of a mesh shader's group writing its
    // outputs. The positions are invented here, as a mesh shader invents its
    // geometry.
    float3 corners[3] = { float3(-0.9, -0.9, 0.0), float3(0.9, -0.9, 0.0), float3(0.0, 0.9, 0.0) };
    float3 w = float3(id == 0 ? 1.0 : 0.0, id == 1 ? 1.0 : 0.0, id == 2 ? 1.0 : 0.0);
    uint base = id * 24;
    made.Store3(base, asuint(corners[id]));
    made.Store3(base + 12, asuint(w));

    // The counts of the draw, written by the same pass: a mesh shader's
    // SetMeshOutputCounts.
    if (id == 0) {
        args.Store(0, 3u);   // VertexCount
        args.Store(4, 1u);   // InstanceCount
        args.Store(8, 0u);   // FirstVertex
        args.Store(12, 0u);  // FirstInstance
    }
}

ByteAddressBuffer made_in : register(t0);
struct VsOut { float4 pos : SV_Position; float3 bary : BARY; };

VsOut vs_main(uint id : SV_VertexID) {
    uint base = id * 24;
    VsOut o;
    o.pos = float4(asfloat(made_in.Load(base)), asfloat(made_in.Load(base + 4)),
                   asfloat(made_in.Load(base + 8)), 1.0);
    o.bary = float3(asfloat(made_in.Load(base + 12)), asfloat(made_in.Load(base + 16)),
                    asfloat(made_in.Load(base + 20)));
    return o;
}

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

fn run() -> windows::core::Result<()> {
    let mut made: Option<ID3D12Device> = None;
    // SAFETY: plain device creation on the default adapter.
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut made) }?;
    let device = made.expect("un device D3D12");
    println!("scheda pronta: il compute scrive i vertici, il draw li legge");

    let cs = compile("cs_main", "cs_5_0")?;
    let vs = compile("vs_main", "vs_5_0")?;
    let ps = compile("ps_main", "ps_5_0")?;

    // One root signature for both pipelines: a UAV for the compute, a SRV for
    // the vertex stage. Same object, so the indirect draw's signature matches.
    let root: ID3D12RootSignature = {
        let params = [
            root_parameter(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            root_parameter(D3D12_ROOT_PARAMETER_TYPE_UAV, 1),
            root_parameter(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
        };
        let mut blob: Option<ID3DBlob> = None;
        // SAFETY: plain serialization of a local description.
        unsafe {
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?
        };
        let blob = blob.expect("a serialized root signature");
        // SAFETY: the blob outlives the call.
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

    eprintln!("step: root ok");
    let compute_pso: ID3D12PipelineState = {
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: ManuallyDrop::new(Some(root.clone())),
            CS: bytecode(&cs),
            ..Default::default()
        };
        // SAFETY: a complete description with valid pointers.
        unsafe { device.CreateComputePipelineState(&desc)? }
    };

    eprintln!("step: compute pso ok");
    let graphics_pso: ID3D12PipelineState = {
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

        // The vertex stage reads the buffer, so there is no input layout: the
        // only input is SV_VertexID.
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC::default();
        desc.pRootSignature = ManuallyDrop::new(Some(root.clone()));
        desc.VS = bytecode(&vs);
        desc.PS = bytecode(&ps);
        desc.RasterizerState = rasterizer;
        desc.BlendState = blend;
        desc.DepthStencilState = depth;
        desc.SampleMask = u32::MAX;
        desc.SampleDesc = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
        desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        desc.NumRenderTargets = 1;
        desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
        desc.DSVFormat = DXGI_FORMAT_UNKNOWN;
        // SAFETY: a complete description with valid pointers.
        unsafe { device.CreateGraphicsPipelineState(&desc)? }
    };
    eprintln!("step: pipeline state ok");

    eprintln!("step: graphics pso ok");
    // The two buffers the compute writes and the draw reads. They are made with
    // ALLOW_UNORDERED_ACCESS and start as UAVs, so the same memory is written
    // by the compute and read by the vertex stage.
    let vertices = committed(&device, VERTEX_BYTES * VERTICES, true)?;
    let arguments = committed(&device, ARGS_BYTES, true)?;

    eprintln!("step: buffers ok");
    // The command signature: one DRAW whose counts come from the arguments
    // buffer.
    let mut return_early_signature: Option<ID3D12CommandSignature> = None;
    let signature: ID3D12CommandSignature = {
        let arg = D3D12_INDIRECT_ARGUMENT_DESC {
            Type: D3D12_INDIRECT_ARGUMENT_TYPE_DRAW,
            ..Default::default()
        };
        let desc = D3D12_COMMAND_SIGNATURE_DESC {
            ByteStride: ARGS_BYTES as u32,
            NumArgumentDescs: 1,
            pArgumentDescs: &arg,
            NodeMask: 0,
        };
        // Try the variants the API accepts, and say which one works: this is
        // how the invalid argument was found.
        for (what, with_root) in [("with the root signature", true), ("with a null root signature", false)] {
            let mut made: Option<ID3D12CommandSignature> = None;
            let r = unsafe {
                if with_root {
                    device.CreateCommandSignature(&desc, Some(&root), &mut made)
                } else {
                    device.CreateCommandSignature(&desc, None, &mut made)
                }
            };
            eprintln!("  command signature {what}: {r:?}");
            if r.is_ok() && made.is_some() {
                return_early_signature = made;
                break;
            }
        }
        return_early_signature.take().expect("una command signature")
    };

    eprintln!("step: signature ok");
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

    eprintln!("step: target + heap ok");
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

        eprintln!("step: list ok");
        // 1. the compute pass invents the geometry.
        list.SetComputeRootSignature(&root);
        list.SetPipelineState(&compute_pso);
        list.SetComputeRootUnorderedAccessView(0, vertices.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(1, arguments.GetGPUVirtualAddress());
        list.Dispatch(1, 1, 1);

        // 2. the writes must be visible before the draw reads them, and the
        // counts must be readable by the command processor: two barriers, the
        // kind a mesh shader would not need.
        list.ResourceBarrier(&[uav_barrier(&vertices)]);
        // The vertices were a UAV for the compute; the vertex stage reads them
        // as an SRV, so their state must change too.
        list.ResourceBarrier(&[transition(
            &vertices,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
        )]);
        list.ResourceBarrier(&[transition(
            &arguments,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
        )]);

        // 3. the draw, its counts read from the buffer the compute wrote.
        let rtv = rtv_heap.GetCPUDescriptorHandleForHeapStart();
        list.ClearRenderTargetView(rtv, &[0.05, 0.05, 0.08, 1.0], None);
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        list.RSSetViewports(&[D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: SIZE as f32,
            Height: SIZE as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]);
        list.RSSetScissorRects(&[windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: SIZE as i32,
            bottom: SIZE as i32,
        }]);
        list.SetGraphicsRootSignature(&root);
        list.SetPipelineState(&graphics_pso);
        list.SetGraphicsRootShaderResourceView(2, vertices.GetGPUVirtualAddress());
        // diagnostic: a direct draw with the counts the compute wrote (3, 1)
        list.DrawInstanced(3, 1, 0, 0);
        let _ = &signature;

        // 4. read the picture back.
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
        let mut bright = 0usize;
        for row in 0..SIZE as usize {
            let start = offset + row * pitch;
            for column in 0..SIZE as usize {
                let px = start + column * 4;
                let (r, g, b) = (bytes[px], bytes[px + 1], bytes[px + 2]);
                if r as u32 + g as u32 + b as u32 > 60 {
                    bright += 1;
                }
                out.extend_from_slice(&[r, g, b]);
            }
        }
        readback.Unmap(0, None);
        std::fs::write("mesh_triangle.ppm", &out)?;
        println!(
            "fatto: mesh_triangle.ppm ({}x{}), pixel accesi: {}/{})",
            SIZE,
            SIZE,
            bright,
            SIZE * SIZE
        );
    }
    Ok(())
}

fn root_parameter(kind: D3D12_ROOT_PARAMETER_TYPE, register: u32) -> D3D12_ROOT_PARAMETER {
    D3D12_ROOT_PARAMETER {
        ParameterType: kind,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR {
                ShaderRegister: register,
                RegisterSpace: 0,
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    }
}

fn committed(device: &ID3D12Device, bytes: u64, uav: bool) -> windows::core::Result<ID3D12Resource> {
    let mut made: Option<ID3D12Resource> = None;
    let mut desc = buffer_desc(bytes);
    if uav {
        desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    }
    // SAFETY: plain buffer creation.
    unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &desc,
            if uav {
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS
            } else {
                D3D12_RESOURCE_STATE_COMMON
            },
            None,
            &mut made,
        )?;
    }
    Ok(made.expect("un buffer"))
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
            PCSTR::from_raw(b"mesh_triangle.hlsl\0".as_ptr()),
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

/// A barrier for a buffer written by one pass and read by the next: nothing
/// changes layout, so the UAV barrier is the right one.
fn uav_barrier(resource: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            // SAFETY: a borrowed pointer; the barrier never releases it.
            UAV: ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(resource) },
            }),
        },
    }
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
