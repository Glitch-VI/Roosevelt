//! Why each refused pipeline was refused, one line of the layer per file.
//!
//! The layer writes what a refusal was made from with `LARP_DUMP_REFUSED`
//! (`larp-gpu`'s `pipeline/refused.rs`): each stage's translated DXIL, the
//! serialised root signature and a line naming the state. This hands those
//! bytes to a device of its own, with the debug layer on, asks the runtime to
//! make the pipeline again and prints what the layer says. It runs beside the
//! game, in seconds, without the game's queue of thousands.
//!
//! ```text
//! refusal_scan [folder] [out.csv]
//! ```
//!
//! The folder defaults to `D:/GTA_VI/Larp/cache/refused`, the CSV to
//! `refused.csv` in it. Runs beside `D3D12\D3D12Core.dll` (the Agility SDK).

#![allow(non_upper_case_globals)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

/// The Agility SDK version in `D3D12\` (1.620.2). `build.rs` exports it.
#[unsafe(no_mangle)]
#[used]
pub static D3D12SDKVersion: u32 = 620;

/// `.\D3D12\`, as the C `const char*` export Windows reads.
#[repr(transparent)]
struct Path0(*const u8);
// SAFETY: it points to a constant.
unsafe impl Sync for Path0 {}
#[unsafe(no_mangle)]
#[used]
pub static D3D12SDKPath: Path0 = Path0(c".\\D3D12\\".as_ptr().cast());

fn main() {
    if let Err(e) = run() {
        eprintln!("errore: {e:?}");
        std::process::exit(1);
    }
}

/// One refusal, as the layer wrote it.
struct Entry {
    /// The `.txt`'s file name without it: the program's name.
    name: String,
    kind: String,
    root: Vec<u8>,
    /// The stages, in the order the layer wrote them.
    stages: Vec<(String, Vec<u8>)>,
    fields: BTreeMap<String, String>,
}

fn run() -> windows::core::Result<()> {
    let mut args = std::env::args().skip(1);
    // `--one <file.txt>`: one refusal, one CSV line on stdout, and nothing
    // else, so a description that faults the layer costs one line and not
    // the whole scan.
    let one = match args.next().as_deref() {
        Some("--one") => Some(PathBuf::from(args.next().unwrap_or_default())),
        _ => None,
    };
    let folder = match &one {
        Some(path) => path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".")),
        None => PathBuf::from("D:/GTA_VI/Larp/cache/refused"),
    };
    let out = match one {
        Some(_) => folder.join("refused.csv"),
        None => args.next().map(PathBuf::from).unwrap_or_else(|| folder.join("refused.csv")),
    };

    // SAFETY: plain D3D12 object creation with valid descriptions.
    unsafe {
        let mut debug: Option<ID3D12Debug> = None;
        if D3D12GetDebugInterface(&mut debug).is_ok() {
            if let Some(debug) = &debug {
                debug.EnableDebugLayer();
                println!("debug layer: on");
            }
        } else {
            println!("debug layer: non disponibile (manca la Graphics Tools?)");
        }
    }
    let mut made: Option<ID3D12Device> = None;
    // SAFETY: plain device creation on the default adapter.
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut made) }?;
    let device = made.expect("un device D3D12");

    let mut files: Vec<PathBuf> = match &one {
        Some(path) => vec![path.clone()],
        None => std::fs::read_dir(&folder)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "txt"))
            .collect(),
    };
    files.sort();
    if one.is_none() {
        println!("rifiuti scritti dalla layer: {}", files.len());
    }

    let mut rows = String::from("name,kind,result,reason\n");
    let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
    let (mut ok, mut bad) = (0usize, 0usize);
    for path in &files {
        let Some(entry) = read_entry(path) else {
            continue;
        };
        let trace = one.is_some();
        if trace {
            eprintln!("[scan] {} {} root={} stages={:?}", entry.name, entry.kind, entry.root.len(), entry.stages.iter().map(|(s, b)| (s.clone(), b.len())).collect::<Vec<_>>());
        }
        let Some(root) = create_root(&device, &entry.root) else {
            let reason = "root signature non ricreata".to_string();
            *reasons.entry(reason.clone()).or_default() += 1;
            rows.push_str(&format!("{},{},rifiutato,{}\n", entry.name, entry.kind, csv(&reason)));
            bad += 1;
            continue;
        };
        // SAFETY: the info queue is cleared before each ask, so what follows
        // is about this pipeline alone.
        let (result, why) = unsafe {
            clear(&device);
            if trace {
                eprintln!("[scan] making");
            }
            let made = if entry.kind == "compute" {
                make_compute(&device, &root, &entry)
            } else {
                make_graphics(&device, &root, &entry)
            };
            match made {
                Ok(_) => (true, String::new()),
                Err(e) => (false, format!("{:?}: {}", e.code(), read(&device))),
            }
        };
        if result {
            ok += 1;
        } else {
            bad += 1;
            let key = why.lines().next().unwrap_or_default().to_string();
            *reasons.entry(key).or_default() += 1;
        }
        rows.push_str(&format!(
            "{},{},{},{}\n",
            entry.name,
            entry.kind,
            if result { "creato" } else { "rifiutato" },
            csv(&why)
        ));
    }
    if one.is_some() {
        for line in rows.lines().skip(1) {
            println!("{line}");
        }
        return Ok(());
    }
    std::fs::write(&out, rows)?;
    println!("creati {ok}, rifiutati {bad}; tabella in {}", out.display());
    println!("motivi:");
    let mut sorted: Vec<_> = reasons.into_iter().collect();
    sorted.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (reason, n) in sorted.iter().take(20) {
        println!("  {n:5}  {}", reason.lines().next().unwrap_or_default());
    }
    Ok(())
}

/// A `.txt` and the files it names.
fn read_entry(path: &Path) -> Option<Entry> {
    let text = std::fs::read_to_string(path).ok()?;
    let dir = path.parent()?;
    let name = path.file_stem()?.to_string_lossy().to_string();
    let mut fields = BTreeMap::new();
    let mut root = Vec::new();
    let mut stages = Vec::new();
    // The first line is the state, `key=value` fields; then one
    // `stage=<stage> file=<name>` pair for each stage, then `root=<name>`.
    for line in text.lines() {
        // A stage is written on one line: `stage=compute file=<name>`.
        if let Some(rest) = line.strip_prefix("stage=") {
            if let Some((stage, file)) = rest.split_once(" file=") {
                if let Ok(bytes) = std::fs::read(dir.join(file.trim())) {
                    stages.push((stage.trim().to_string(), bytes));
                }
            }
            continue;
        }
        // The state is one line of `key=value` fields, `formats=` empty
        // where the layer wrote none.
        for token in line.split_whitespace() {
            let Some((key, value)) = token.split_once('=') else {
                continue;
            };
            if key == "root" {
                if let Ok(bytes) = std::fs::read(dir.join(value)) {
                    root = bytes;
                }
                continue;
            }
            fields.insert(key.to_string(), value.to_string());
        }
    }
    Some(Entry {
        name,
        kind: fields.get("kind").cloned().unwrap_or_else(|| "compute".into()),
        root,
        stages,
        fields,
    })
}

fn create_root(device: &ID3D12Device, bytes: &[u8]) -> Option<ID3D12RootSignature> {
    if bytes.is_empty() {
        return None;
    }
    // SAFETY: the bytes are a serialised root signature.
    unsafe { device.CreateRootSignature(0, bytes).ok() }
}

/// A stage of the description: null for a stage the pipeline has not, so
/// the layer never reads a dangling empty slice.
fn bytecode(bytes: &[u8]) -> D3D12_SHADER_BYTECODE {
    if bytes.is_empty() {
        return D3D12_SHADER_BYTECODE::default();
    }
    D3D12_SHADER_BYTECODE {
        pShaderBytecode: bytes.as_ptr().cast(),
        BytecodeLength: bytes.len(),
    }
}

/// The stage's bytes for a name (`cs`, `vertex`, `pixel`).
fn stage<'a>(entry: &'a Entry, names: &[&str]) -> Option<&'a [u8]> {
    entry
        .stages
        .iter()
        .find(|(s, _)| names.iter().any(|n| s.eq_ignore_ascii_case(n)))
        .map(|(_, bytes)| bytes.as_slice())
}

fn make_compute(device: &ID3D12Device, root: &ID3D12RootSignature, entry: &Entry) -> windows::core::Result<ID3D12PipelineState> {
    let cs = stage(entry, &["cs", "compute"]).unwrap_or_default();
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        // SAFETY: a borrowed pointer the description never releases.
        pRootSignature: unsafe { std::mem::transmute_copy(root) },
        CS: bytecode(cs),
        ..Default::default()
    };
    // SAFETY: the description points at live data.
    unsafe { device.CreateComputePipelineState(&desc) }
}

fn make_graphics(device: &ID3D12Device, root: &ID3D12RootSignature, entry: &Entry) -> windows::core::Result<ID3D12PipelineState> {
    let field = |k: &str| entry.fields.get(k).and_then(|v| v.parse::<i32>().ok()).unwrap_or_default();
    let vs = stage(entry, &["vertex", "vs"]).unwrap_or_default();
    let ps = stage(entry, &["pixel", "ps"]).unwrap_or_default();
    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        // SAFETY: a borrowed pointer the description never releases.
        pRootSignature: unsafe { std::mem::transmute_copy(root) },
        VS: bytecode(vs),
        PS: bytecode(ps),
        // The layer's own state is only partly written (`refused.rs`): the
        // defaults below keep the blend, rasterizer and depth stages valid.
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: field("samples").max(1) as u32,
            Quality: field("quality").max(0) as u32,
        },
        // Every sample: 0 would refuse the pipeline for our own state alone.
        SampleMask: u32::MAX,
        DSVFormat: DXGI_FORMAT(field("dsv")),
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE(field("topology")),
        // Written-out states the layer did not copy: a depth test only where
        // there is a depth target, no stencil, and the defaults elsewhere.
        DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
            DepthEnable: (field("dsv") != 0).into(),
            DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ALL,
            DepthFunc: D3D12_COMPARISON_FUNC_LESS,
            StencilEnable: false.into(),
            ..Default::default()
        },
        RasterizerState: D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        },
        NumRenderTargets: field("rtv").clamp(0, 8) as u32,
        ..Default::default()
    };
    if let Some(formats) = entry.fields.get("formats") {
        for (i, f) in formats.split(',').take(8).enumerate() {
            if let Ok(f) = f.trim().parse::<i32>() {
                desc.RTVFormats[i] = DXGI_FORMAT(f);
            }
        }
    }
    if let Some(gs) = stage(entry, &["geometry", "gs"]) {
        desc.GS = bytecode(gs);
    }
    // SAFETY: the description points at live data.
    unsafe { device.CreateGraphicsPipelineState(&desc) }
}

/// Empties the info queue, so what [`read`] returns is about one pipeline.
unsafe fn clear(device: &ID3D12Device) {
    if let Ok(queue) = device.cast::<ID3D12InfoQueue>() {
        queue.ClearStoredMessages();
    }
}

/// The layer's messages since [`clear`], one to a line.
unsafe fn read(device: &ID3D12Device) -> String {
    let Ok(queue) = device.cast::<ID3D12InfoQueue>() else {
        return String::new();
    };
    let mut out = Vec::new();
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
        let text = String::from_utf8_lossy(&text[..text.len().saturating_sub(1)]).trim().to_string();
        if !text.is_empty() {
            out.push(text);
        }
    }
    out.join(" | ")
}

/// A field for a CSV line: quotes around it, its own quotes doubled.
fn csv(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}
