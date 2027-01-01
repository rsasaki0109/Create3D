//! Stamps the crate with a hash of its own code, see `Part::key`.

use std::fs;

fn main() -> std::io::Result<()> {
    let mut files = Vec::new();
    for folder in ["src", "fonts"] {
        println!("cargo:rerun-if-changed={folder}");
        for entry in fs::read_dir(folder)? {
            files.push(entry?.path());
        }
    }
    files.sort();
    // FNV-1a. Nobody has a reason to make these collide.
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for file in files {
        for byte in fs::read(file)? {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    println!("cargo:rustc-env=C3D_SOLID_CODE={hash:016x}");
    Ok(())
}
