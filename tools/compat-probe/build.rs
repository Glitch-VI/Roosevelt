fn main() {
    // The probe answers what the driver accepts, so it must load the same
    // runtime the layer does: the Agility SDK in `D3D12\` beside it.
    println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKVersion,DATA");
    println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKPath,DATA");
}
