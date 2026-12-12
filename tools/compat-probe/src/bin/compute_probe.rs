//! Why the layer's compute pipelines are refused on the RX 580
//! (`E_INVALIDARG` on `CreateComputePipelineState`).
//!
//! The layer's own translated programs are taken from the game's shader
//! cache (`bin/shader-replace/*.compute.dxil`) and given to the device with
//! a root signature that carries the shader model 6.6 heap flags, then with
//! one that does not. The debug layer names the cause when it can.
//!
//! Runs beside `D3D12\D3D12Core.dll` (the Agility SDK).

#![allow(non_upper_case_globals)]

use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{Interface, PCSTR};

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

fn main() {
    if let Err(e) = run() {
        eprintln!("errore: {e:?}");
        std::process::exit(1);
    }
}

fn run() -> windows::core::Result<()> {
    // SAFETY: plain D3D12 object creation with valid descriptions.
    unsafe {
        let mut debug: Option<ID3D12Debug> = None;
        match D3D12GetDebugInterface(&mut debug) {
            Ok(()) => match &debug {
                Some(debug) => {
                    debug.EnableDebugLayer();
                    eprintln!("debug layer: on");
                }
                None => eprintln!("debug layer: no interface"),
            },
            Err(e) => eprintln!("debug layer: {e:?}"),
        }
    }
    // Which runtime is really loaded: the Agility one beside the program, or
    // the system's. They do not validate the same programs.
    {
        use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
        use windows::core::w;
        let mut buf = [0u16; 512];
        // SAFETY: a plain query of a loaded module's name.
        unsafe {
            if let Ok(module) = GetModuleHandleW(w!("D3D12Core.dll")) {
                let n = GetModuleFileNameW(Some(module.into()), &mut buf);
                println!("D3D12Core: {}", String::from_utf16_lossy(&buf[..n as usize]));
            } else {
                println!("D3D12Core: non ancora caricato");
            }
        }
    }
    let mut made: Option<ID3D12Device> = None;
    // SAFETY: plain device creation on the default adapter.
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut made) }?;
    let device = made.expect("un device D3D12");

    let mut model = D3D12_FEATURE_DATA_SHADER_MODEL {
        HighestShaderModel: D3D_SHADER_MODEL_6_7,
    };
    // SAFETY: a plain query into a struct of its size.
    unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_SHADER_MODEL,
            (&raw mut model).cast(),
            size_of::<D3D12_FEATURE_DATA_SHADER_MODEL>() as u32,
        )
    }?;
    println!(
        "shader model: {}.{}",
        model.HighestShaderModel.0 >> 4,
        model.HighestShaderModel.0 & 0xf
    );

    // What the game's programs declare they need (`SFI0` 0x800 and
    // 0x2000000), asked of the device one by one.
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
        )
    };
    println!(
        "opzioni: typed UAV load additional formats {:?}, binding tier {:?} ({asked:?})",
        options.TypedUAVLoadAdditionalFormats.as_bool(),
        options.ResourceBindingTier.0
    );

    let with_flags = root(&device, true)?;
    let without = root(&device, false)?;
    // The same flags, plus tables that reach every register the game's
    // programs declare: a shader whose resources no root parameter reaches
    // is refused at pipeline creation.
    let wide = wide_root(&device)?;

    // The control: a compute shader this probe compiles itself. If this one
    // is refused too, the probe's root signature is wrong and the game's
    // programs say nothing.
    for target in ["cs_6_0", "cs_6_6"] {
        match compile(target) {
            Ok(bytes) => match make(&device, &with_flags, &bytes) {
                Ok(_) => println!("controllo {target}: creato"),
                Err(e) => {
                    println!("controllo {target}: {:?}", e.code().0);
                    messages(&device);
                }
            },
            Err(e) => println!("controllo {target}: dxc non ha compilato: {e}"),
        }
    }

    // The two features the game's programs declare, each on its own: a
    // heap-indexed read, and a typed UAV load in an extra format.
    let heap_hlsl = r#"
Texture2D<float4> t = ResourceDescriptorHeap[0];
[numthreads(1,1,1)] void main(uint3 id : SV_DispatchThreadID) { if (t.Load(id).x > 2.0) { } }
"#;
    let uav_hlsl = r#"
RWTexture2D<float4> u : register(u0);
[numthreads(1,1,1)] void main(uint3 id : SV_DispatchThreadID) { u[id] = float4(1,0,0,1); }
"#;
    for (label, hlsl, target) in [
        ("heap indexing", heap_hlsl, "cs_6_6"),
        ("typed UAV", uav_hlsl, "cs_6_0"),
    ] {
        match compile_source(hlsl, target) {
            Ok(bytes) => match make(&device, &with_flags, &bytes) {
                Ok(_) => println!("controllo {label}: creato"),
                Err(e) => println!("controllo {label}: {:?}", e.code().0),
            },
            Err(e) => println!("controllo {label}: dxc non ha compilato: {e}"),
        }
    }

    let dir = std::path::Path::new("D:/GTA_VI/Larp/bin/shader-replace");
    let mut files: Vec<_> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "dxil"))
        .collect();
    files.sort();
    println!("programmi compute nel cache: {}", files.len());

    // Microsoft's own validator on the same bytes: it names what the
    // runtime refuses without a word.
    let mut validator = larp_shader::emit::validator::Validator::load(
        larp_shader::emit::validator::Validator::default_path().as_deref(),
    )
    .ok();
    println!(
        "validatore dxil: {}",
        if validator.is_some() { "caricato" } else { "non trovato" }
    );

    let (mut ok_flags, mut bad_flags, mut ok_plain, mut bad_plain) = (0, 0, 0, 0);
    for (i, path) in files.iter().enumerate() {
        let Ok(bytes) = std::fs::read(path) else { continue };
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let a = make(&device, &with_flags, &bytes);
        let b = make(&device, &without, &bytes);
        let w = make(&device, &wide, &bytes);
        if w.is_ok() {
            println!("  con la root signature larga: creato");
        }
        match (&a, &b) {
            (Ok(_), _) => ok_flags += 1,
            _ => bad_flags += 1,
        }
        match (&b, &a) {
            (Ok(_), _) => ok_plain += 1,
            _ => bad_plain += 1,
        }
        // The same bytes after Microsoft's validator signed them: the
        // runtime checks that signature, and the layer writes its own hash
        // instead (`emit::container::hash`).
        let mut signed = bytes.clone();
        let signed_ok = match validator.as_mut() {
            Some(v) => match v.validate(&mut signed) {
                Ok(()) => true,
                Err(e) => {
                    if i < 3 {
                        println!("  validatore: {e}");
                    }
                    false
                }
            },
            None => false,
        };
        let c = if signed_ok {
            make(&device, &with_flags, &signed)
        } else {
            Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x80004005u32 as i32)))
        };
        if i < 3 {
            println!(
                "  firmato dal validatore: {:?}",
                c.as_ref().map(|_| "creato").map_err(|e| e.code().0)
            );
        }
        if i < 6 || a.is_err() != b.is_err() {
            println!(
                "{name}: con i flag heap {:?}, senza {:?}",
                a.as_ref().map(|_| "creato").map_err(|e| e.code().0),
                b.as_ref().map(|_| "creato").map_err(|e| e.code().0)
            );
            if i < 3 {
                messages(&device);
            }
        }
    }
    println!(
        "con i flag heap: {ok_flags} creati, {bad_flags} rifiutati; senza: {ok_plain} creati, {bad_plain} rifiutati"
    );
    Ok(())
}

/// A compute shader with nothing in it, compiled by `dxc` for `target`.
fn compile(target: &str) -> Result<Vec<u8>, String> {
    compile_source("[numthreads(1,1,1)] void main() {}\n", target)
}

/// `hlsl` compiled by `dxc` for `target`.
fn compile_source(hlsl_text: &str, target: &str) -> Result<Vec<u8>, String> {
    let dir = std::env::temp_dir().join("larp-compute-probe");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let hlsl = dir.join("empty.hlsl");
    std::fs::write(&hlsl, hlsl_text).map_err(|e| e.to_string())?;
    let out = dir.join(format!("empty.{target}.dxil"));
    let dxc = "C:/Program Files (x86)/Windows Kits/10/bin/10.0.26100.0/x64/dxc.exe";
    let status = std::process::Command::new(dxc)
        .args([
            hlsl.to_str().unwrap_or_default(),
            "-T",
            target,
            "-Fo",
            out.to_str().unwrap_or_default(),
        ])
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("dxc: {status}"));
    }
    std::fs::read(&out).map_err(|e| e.to_string())
}

fn make(device: &ID3D12Device, root: &ID3D12RootSignature, bytes: &[u8]) -> windows::core::Result<ID3D12PipelineState> {
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        // SAFETY: a borrowed pointer the description never releases.
        pRootSignature: unsafe { std::mem::transmute_copy(root) },
        CS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: bytes.as_ptr().cast(),
            BytecodeLength: bytes.len(),
        },
        ..Default::default()
    };
    // SAFETY: the description points at live data.
    unsafe { device.CreateComputePipelineState(&desc) }
}

/// A root signature with the heap flags and a table for every register the
/// game's programs name (`t`/`u` 0..255 in spaces 0 and 1, `b` 0..13).
fn wide_root(device: &ID3D12Device) -> windows::core::Result<ID3D12RootSignature> {
    let mut ranges = Vec::new();
    for space in [0u32, 1] {
        for kind in [D3D12_DESCRIPTOR_RANGE_TYPE_SRV, D3D12_DESCRIPTOR_RANGE_TYPE_UAV] {
            ranges.push(D3D12_DESCRIPTOR_RANGE1 {
                RangeType: kind,
                NumDescriptors: 256,
                BaseShaderRegister: 0,
                RegisterSpace: space,
                Flags: D3D12_DESCRIPTOR_RANGE_FLAG_NONE,
                OffsetInDescriptorsFromTableStart: 0,
            });
        }
        ranges.push(D3D12_DESCRIPTOR_RANGE1 {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_CBV,
            NumDescriptors: 14,
            BaseShaderRegister: 0,
            RegisterSpace: space,
            Flags: D3D12_DESCRIPTOR_RANGE_FLAG_NONE,
            OffsetInDescriptorsFromTableStart: 0,
        });
    }
    let params: Vec<D3D12_ROOT_PARAMETER1> = ranges
        .chunks(1)
        .map(|one| D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                    NumDescriptorRanges: one.len() as u32,
                    pDescriptorRanges: one.as_ptr(),
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        })
        .collect();
    let desc = D3D12_ROOT_SIGNATURE_DESC1 {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
            | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED,
        ..Default::default()
    };
    let versioned = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 { Desc_1_1: desc },
    };
    let mut blob: Option<ID3DBlob> = None;
    let mut error: Option<ID3DBlob> = None;
    // SAFETY: the description points at live data.
    unsafe {
        D3D12SerializeVersionedRootSignature(&versioned, &mut blob, Some(&mut error))?;
    }
    let blob = blob.expect("un blob");
    let bytes = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) };
    // SAFETY: the blob holds a serialised root signature.
    unsafe { device.CreateRootSignature(0, bytes) }
}

fn root(device: &ID3D12Device, flags: bool) -> windows::core::Result<ID3D12RootSignature> {
    // Version 1.1, as the layer does: the old 1.0 description has no room
    // for the two heap flags, and a shader that indexes the heap against a
    // root signature without them is refused.
    let desc = D3D12_ROOT_SIGNATURE_DESC1 {
        Flags: if flags {
            D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
                | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED
        } else {
            D3D12_ROOT_SIGNATURE_FLAGS(0)
        },
        ..Default::default()
    };
    let versioned = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 { Desc_1_1: desc },
    };
    let mut blob: Option<ID3DBlob> = None;
    let mut error: Option<ID3DBlob> = None;
    // SAFETY: a plain serialisation of a description with no parameters.
    unsafe {
        D3D12SerializeVersionedRootSignature(&versioned, &mut blob, Some(&mut error))?;
    }
    let blob = blob.expect("un blob");
    let bytes = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) };
    // SAFETY: the blob holds a serialised root signature.
    unsafe { device.CreateRootSignature(0, bytes) }
}

fn messages(device: &ID3D12Device) {
    // SAFETY: a plain query of the info queue.
    unsafe {
        let Ok(queue) = device.cast::<ID3D12InfoQueue>() else {
            return;
        };
        let count = queue.GetNumStoredMessages();
        for i in 0..count {
            let mut len = 0;
            if queue.GetMessage(i, None, &mut len).is_err() {
                continue;
            }
            let mut buf = vec![0u8; len as usize];
            let msg = buf.as_mut_ptr().cast::<D3D12_MESSAGE>();
            if queue.GetMessage(i, Some(msg), &mut len).is_err() {
                continue;
            }
            let msg = &*msg;
            let text = std::slice::from_raw_parts(msg.pDescription.cast::<u8>(), msg.DescriptionByteLength);
            let text = String::from_utf8_lossy(&text[..text.len().saturating_sub(1)]);
            println!("  layer: {text}");
        }
        queue.ClearStoredMessages();
    }
}

/// Keeps the `PCSTR` import used when the file is trimmed.
#[allow(dead_code)]
fn _unused(p: PCSTR) -> PCSTR {
    p
}
