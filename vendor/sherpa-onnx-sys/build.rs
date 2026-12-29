//! Links sherpa-onnx's ready-made speech library.
//!
//! Written for handsfree in place of the build.rs of sherpa-onnx-sys 2.0.4, which
//! doesn't check what it downloads. This one is for Linux only. Each time it runs,
//! it holds the archive in memory, compares its SHA-256 with the published one, and
//! unpacks the libraries anew from that same copy into this build's own folder.
//! Nothing that was unpacked before is used, whatever it looks like.

use sha2::{Digest, Sha256};
use std::{
    env,
    error::Error,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const RELEASE: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4";

/// What's downloaded for each processor, with its SHA-256 from that release's checksum.txt.
const PUBLISHED: &[(&str, &str, &str)] = &[
    (
        "x86_64",
        "sherpa-onnx-v2.0.4-linux-x64-static-lib.tar.bz2",
        "26b2dcc7d07885bf3d0662c656bd6f8bdd24f83dad024fead68b1571aba052ed",
    ),
    (
        "aarch64",
        "sherpa-onnx-v2.0.4-linux-aarch64-static-lib.tar.bz2",
        "c0bf26fb6bee71201992fed8b331d5788041f95c5a38697f10d4926787502916",
    ),
];

/// Both archives are about 25 MB.
const LARGEST: u64 = 64 << 20;

/// In the order the linker needs them.
const LIBRARIES: &[&str] = &[
    "sherpa-onnx-c-api",
    "sherpa-onnx-core",
    "kaldi-hmm-gmm-core",
    "kaldi-native-io-core",
    "kaldi-decoder-core",
    "sherpa-onnx-kaldifst-core",
    "sherpa-onnx-fstfar",
    "sherpa-onnx-fstlookahead",
    "sherpa-onnx-fstngram",
    "sherpa-onnx-fst",
    "kaldi-native-fbank-core",
    "kissfft-float",
    "onnxruntime",
    "ssentencepiece_core",
    "utf8proc",
];

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() {
    if let Err(why) = run() {
        println!("cargo::error={why}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=SHERPA_ONNX_ARCHIVE_DIR");
    if env::var_os("CARGO_FEATURE_SHARED").is_some() {
        return Err("handsfree's copy of sherpa-onnx-sys only links statically".into());
    }
    let (os, arch) = (env::var("CARGO_CFG_TARGET_OS")?, env::var("CARGO_CFG_TARGET_ARCH")?);
    let known = PUBLISHED.iter().find(|(a, ..)| os == "linux" && *a == arch);
    let Some((_, name, sha256)) = known else {
        return Err(format!("there is no speech library for {os} on {arch}; --no-default-features leaves voice out").into());
    };

    let out = PathBuf::from(env::var("OUT_DIR")?);
    let archive = archive(&out.join(name), name, sha256)?;
    let folder = out.join("lib");
    unpack(&archive, &folder)?;

    println!("cargo::rustc-link-search=native={}", folder.display());
    for library in LIBRARIES {
        println!("cargo::rustc-link-lib=static={library}");
        // Unpacked with the dates in the archive, so any change since is newer.
        println!("cargo::rerun-if-changed={}", folder.join(file(library)).display());
    }
    for library in ["stdc++", "m", "pthread", "dl"] {
        println!("cargo::rustc-link-lib=dylib={library}");
    }
    Ok(())
}

fn file(library: &str) -> String {
    format!("lib{library}.a")
}

/// The archive, once its SHA-256 is right: from SHERPA_ONNX_ARCHIVE_DIR for a build
/// without a network, from the last time this ran, or from the release.
fn archive(kept: &Path, name: &str, sha256: &str) -> Result<Vec<u8>> {
    if let Some(dir) = env::var_os("SHERPA_ONNX_ARCHIVE_DIR") {
        let path = Path::new(&dir).join(name);
        let bytes = read(fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?)?;
        check(&bytes, name, sha256)?;
        return Ok(bytes);
    }
    if let Ok(bytes) = fs::File::open(kept).map_err(Into::into).and_then(read) {
        if check(&bytes, name, sha256).is_ok() {
            return Ok(bytes);
        }
    }
    let url = format!("{RELEASE}/{name}");
    let answer = ureq::builder().try_proxy_from_env(true).build().get(&url).call();
    let bytes = read(answer.map_err(|e| format!("downloading {url}: {e}"))?.into_reader())?;
    check(&bytes, name, sha256)?;
    fs::write(kept, &bytes)?;
    Ok(bytes)
}

fn read(from: impl Read) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    from.take(LARGEST + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LARGEST { Err("the speech library's archive is far too large".into()) } else { Ok(bytes) }
}

fn check(bytes: &[u8], name: &str, sha256: &str) -> Result<()> {
    let found: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    if found == sha256 { Ok(()) } else { Err(format!("{name} isn't the published file: its SHA-256 is {found}, not {sha256}").into()) }
}

/// Take out the libraries that get linked, and only those, into a new folder.
fn unpack(archive: &[u8], folder: &Path) -> Result<()> {
    if folder.symlink_metadata().is_ok() {
        fs::remove_dir_all(folder)?;
    }
    fs::create_dir(folder)?;
    let wanted: Vec<String> = LIBRARIES.iter().map(|l| file(l)).collect();
    let mut found = 0;
    for entry in tar::Archive::new(bzip2::read::BzDecoder::new(archive)).entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).filter(|n| wanted.iter().any(|w| w == n)) else { continue };
        let to = folder.join(name);
        if !entry.header().entry_type().is_file() || to.exists() {
            return Err(format!("{} in the archive isn't as expected", path.display()).into());
        }
        entry.unpack(&to)?;
        found += 1;
    }
    if found == wanted.len() { Ok(()) } else { Err(format!("the archive has {found} of {} libraries", wanted.len()).into()) }
}
