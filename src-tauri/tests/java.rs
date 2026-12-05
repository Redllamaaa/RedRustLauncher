//! Adoptium mapping and archive extraction.

use redlauncher_lib::java::{api_url, extract, pick};
use redlauncher_lib::rules::Os;
use std::io::Write;

fn fixture(name: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(p).unwrap()
}

#[test]
fn urls_map_os_arch_and_major() {
    let u = api_url(25, Os::Linux, "x86_64").unwrap();
    assert!(u.contains("/25/hotspot") && u.contains("architecture=x64") && u.contains("os=linux"));
    assert!(u.contains("image_type=jre"));
    let u = api_url(21, Os::Windows, "aarch64").unwrap();
    assert!(u.contains("/21/") && u.contains("architecture=aarch64") && u.contains("os=windows"));
    assert!(api_url(25, Os::Linux, "riscv64").is_err());
}

#[test]
fn linux_picks_the_tarball() {
    let p = pick(&fixture("adoptium-25-linux-x64.json"), Os::Linux).unwrap();
    assert!(p.name.ends_with(".tar.gz") && p.link.starts_with("https://"));
    assert_eq!(p.checksum.len(), 64);
}

#[test]
fn windows_picks_the_zip_not_the_msi() {
    let p = pick(&fixture("adoptium-25-windows-x64.json"), Os::Windows).unwrap();
    assert!(p.name.ends_with(".zip"), "{}", p.name);
}

#[test]
fn pick_fails_when_no_usable_package() {
    // The Windows response has a zip but no tarball.
    assert!(pick(&fixture("adoptium-25-windows-x64.json"), Os::Linux).is_err());
    assert!(pick("not json", Os::Linux).is_err());
}

fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("rl-java-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[cfg(unix)]
#[test]
fn tarball_extracts_stripping_the_top_dir_and_keeping_exec_bit() {
    use std::os::unix::fs::PermissionsExt;
    let d = scratch("tar");
    let archive = d.join("jre.tar.gz");
    {
        let gz = flate2::write::GzEncoder::new(
            std::fs::File::create(&archive).unwrap(),
            flate2::Compression::fast(),
        );
        let mut b = tar::Builder::new(gz);
        let mut h = tar::Header::new_gnu();
        let data = b"#!/bin/sh\n";
        h.set_size(data.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        b.append_data(&mut h, "jdk-25-jre/bin/java", &data[..])
            .unwrap();
        b.into_inner().unwrap().finish().unwrap();
    }
    let dest = d.join("25");
    extract(&archive, &dest).unwrap();
    let java = dest.join("bin/java");
    assert!(java.exists() && dest.join(".ok").exists());
    assert_ne!(
        std::fs::metadata(&java).unwrap().permissions().mode() & 0o111,
        0
    );
    assert!(!d.join("25.tmp").exists());
}

#[test]
fn zip_extracts_stripping_the_top_dir() {
    let d = scratch("zip");
    let archive = d.join("jre.zip");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        z.start_file(
            "jdk-25-jre/bin/java.exe",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        z.write_all(b"MZ").unwrap();
        z.finish().unwrap();
    }
    let dest = d.join("25");
    extract(&archive, &dest).unwrap();
    assert!(dest.join("bin/java.exe").exists() && dest.join(".ok").exists());
}

#[test]
fn zip_slip_is_rejected() {
    let d = scratch("slip");
    let archive = d.join("evil.zip");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        z.start_file("../escaped.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(b"x").unwrap();
        z.finish().unwrap();
    }
    let _ = extract(&archive, &d.join("25"));
    assert!(!d.join("escaped.txt").exists());
}
