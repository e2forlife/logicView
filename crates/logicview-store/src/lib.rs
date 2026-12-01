//! Native `.lvcap` captures and the `.dsl` zip this tool writes.
//!
//! A capture is either a directory or a zip file the tool owns:
//! `manifest.json`, `logic/<channel>.bin` (LSB-first bits), and `analog/0.f32`.
//! A `.dsl` zip is a separate container: header text, session JSON, and
//! `L-<n>/0` blocks. The header text itself is rendered by `logicview-proto`.
//!
//! # Restoring a capture
//!
//! [`ArchiveData`] separates file handling from the live engine. Readers restore
//! metadata and streams; the capture stores validate the sample lengths when
//! the engine installs them. Native captures preserve logic and optional analog
//! data. The supported DSL subset contains logic data and should not be treated
//! as a general reader for every session file produced by another application.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::Path;

use logicview_serial::{MonitorMode, SerialEvent};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Native capture format version understood by this reader and writer.
pub const MANIFEST_VERSION: u32 = 1;

/// A capture archive could not be read, written, or recognized.
#[derive(Debug, Error)]
pub enum StoreError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("unsupported capture version {0}")]
    Version(u32),
    #[error("manifest is missing logic channel {0}")]
    MissingChannel(u32),
    #[error("analog samples are not a whole number of f32 values")]
    BadAnalog,
    #[error("not a capture file")]
    NotCapture,
}

/// Metadata needed to restore capture timing, channels, and trigger display.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub version: u32,
    pub software: String,
    pub device: String,
    pub mode: String,
    pub sample_rate_hz: u64,
    pub sample_count: u64,
    pub duration_secs: f64,
    pub threshold_volts: f64,
    pub trigger: TriggerManifest,
    pub channels: Vec<ChannelManifest>,
    pub analog_channels: u32,
}

/// Trigger information retained with a saved capture.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TriggerManifest {
    pub enabled: bool,
    pub position_samples: Option<u64>,
    pub instant: bool,
}

/// Stable channel index and display properties retained in a native capture.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChannelManifest {
    pub index: u32,
    pub name: String,
    pub color: String,
}

/// Optional host serial log persisted beside logic samples.
///
/// Older captures omit this member; readers treat a missing file as `None`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SerialLogData {
    pub selected_ports: Vec<String>,
    #[serde(default)]
    pub mode: MonitorMode,
    pub capture_origin_ns: Option<u64>,
    #[serde(default)]
    pub events: Vec<SerialEvent>,
}

/// Transport-neutral capture contents shared by archive readers and writers.
#[derive(Clone, Debug)]
pub struct ArchiveData {
    pub manifest: Manifest,
    pub logic: Vec<Vec<u8>>,
    pub analog: Vec<f32>,
    /// Present when the session recorded host serial traffic.
    pub serial: Option<SerialLogData>,
}

/// Saves capture metadata and sample streams as a native capture directory.
///
/// Files with matching names are overwritten; callers choose the destination
/// and remain responsible for avoiding unrelated existing contents.
pub fn write_directory(path: &Path, data: &ArchiveData) -> Result<(), StoreError> {
    fs::create_dir_all(path)?;
    fs::create_dir_all(path.join("logic"))?;
    fs::write(
        path.join("manifest.json"),
        serde_json::to_vec_pretty(&data.manifest)?,
    )?;
    for (index, bytes) in data.logic.iter().enumerate() {
        fs::write(path.join("logic").join(format!("{index}.bin")), bytes)?;
    }
    if !data.analog.is_empty() {
        fs::create_dir_all(path.join("analog"))?;
        fs::write(path.join("analog/0.f32"), f32_bytes(&data.analog))?;
    }
    if let Some(serial) = &data.serial {
        fs::create_dir_all(path.join("serial"))?;
        fs::write(
            path.join("serial/log.json"),
            serde_json::to_vec_pretty(serial)?,
        )?;
    }
    Ok(())
}

/// Loads native capture files after checking the manifest version and required channel files.
pub fn read_directory(path: &Path) -> Result<ArchiveData, StoreError> {
    let manifest: Manifest = serde_json::from_slice(&fs::read(path.join("manifest.json"))?)?;
    check_version(&manifest)?;
    let mut logic = Vec::with_capacity(manifest.channels.len());
    for channel in &manifest.channels {
        let file = path.join("logic").join(format!("{}.bin", channel.index));
        if !file.exists() {
            return Err(StoreError::MissingChannel(channel.index));
        }
        logic.push(fs::read(file)?);
    }
    let analog_path = path.join("analog/0.f32");
    let analog = if analog_path.exists() {
        decode_f32(&fs::read(analog_path)?)?
    } else {
        Vec::new()
    };
    let serial = read_serial_file(&path.join("serial/log.json"))?;
    Ok(ArchiveData {
        manifest,
        logic,
        analog,
        serial,
    })
}

/// Saves a native capture archive to disk, creating parent directories as needed.
pub fn write_zip(path: &Path, data: &ArchiveData) -> Result<(), StoreError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let file = File::create(path)?;
    let mut writer = write_zip_to(file, data)?;
    writer.flush()?;
    Ok(())
}

/// Builds a native capture archive in memory for downloads or automation responses.
pub fn write_zip_bytes(data: &ArchiveData) -> Result<Vec<u8>, StoreError> {
    let cursor = write_zip_to(Cursor::new(Vec::new()), data)?;
    Ok(cursor.into_inner())
}

/// Wrap one worksheet in a minimal spreadsheet package.
pub fn write_xlsx(sheet_xml: &str) -> Result<Vec<u8>, StoreError> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let files = [
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
    ];
    for (name, body) in files {
        zip.start_file(name, opts)?;
        zip.write_all(body.as_bytes())?;
    }
    zip.start_file("xl/worksheets/sheet1.xml", opts)?;
    zip.write_all(sheet_xml.as_bytes())?;
    let cursor = zip.finish()?;
    Ok(cursor.into_inner())
}

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#;

const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

const WORKBOOK: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="Capture" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;

const WORKBOOK_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

/// Loads a native capture archive from a file.
pub fn read_zip(path: &Path) -> Result<ArchiveData, StoreError> {
    let file = File::open(path)?;
    read_zip_reader(file)
}

/// Loads a native capture archive from uploaded or in-memory bytes.
pub fn read_zip_bytes(bytes: &[u8]) -> Result<ArchiveData, StoreError> {
    read_zip_reader(Cursor::new(bytes.to_vec()))
}

/// Loads a native capture from either its directory or ZIP representation.
pub fn read_any(path: &Path) -> Result<ArchiveData, StoreError> {
    if path.is_dir() {
        read_directory(path)
    } else {
        read_zip(path)
    }
}

/// Writes the shared native archive layout to a seekable output stream.
fn write_zip_to<W: Write + std::io::Seek>(writer: W, data: &ArchiveData) -> Result<W, StoreError> {
    let mut zip = ZipWriter::new(writer);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("manifest.json", opts)?;
    zip.write_all(&serde_json::to_vec_pretty(&data.manifest)?)?;
    for (index, bytes) in data.logic.iter().enumerate() {
        zip.start_file(format!("logic/{index}.bin"), opts)?;
        zip.write_all(bytes)?;
    }
    if !data.analog.is_empty() {
        zip.start_file("analog/0.f32", opts)?;
        zip.write_all(&f32_bytes(&data.analog))?;
    }
    if let Some(serial) = &data.serial {
        zip.start_file("serial/log.json", opts)?;
        zip.write_all(&serde_json::to_vec_pretty(serial)?)?;
    }
    Ok(zip.finish()?)
}

/// Reads native archive members and checks that the declared channel files are present.
///
/// Sample lengths are checked when the capture is restored into its stores.
fn read_zip_reader<R: Read + std::io::Seek>(reader: R) -> Result<ArchiveData, StoreError> {
    let mut archive = ZipArchive::new(reader)?;
    let manifest: Manifest = {
        let mut file = archive.by_name("manifest.json")?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        serde_json::from_str(&text)?
    };
    check_version(&manifest)?;
    let mut logic = Vec::with_capacity(manifest.channels.len());
    for channel in &manifest.channels {
        let name = format!("logic/{}.bin", channel.index);
        let mut file = archive
            .by_name(&name)
            .map_err(|_| StoreError::MissingChannel(channel.index))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        logic.push(bytes);
    }
    let analog = match archive.by_name("analog/0.f32") {
        Ok(mut file) => {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            decode_f32(&bytes)?
        }
        Err(_) => Vec::new(),
    };
    let serial = match archive.by_name("serial/log.json") {
        Ok(mut file) => {
            let mut text = String::new();
            file.read_to_string(&mut text)?;
            Some(serde_json::from_str(&text)?)
        }
        Err(_) => None,
    };
    Ok(ArchiveData {
        manifest,
        logic,
        analog,
        serial,
    })
}

/// Rejects manifests whose format version this reader does not understand.
fn check_version(manifest: &Manifest) -> Result<(), StoreError> {
    if manifest.version != MANIFEST_VERSION {
        Err(StoreError::Version(manifest.version))
    } else {
        Ok(())
    }
}

/// Pieces of a version-3 `.dsl` zip: header text, session JSON, and one
/// bit-packed block per logic channel.
pub struct DslParts {
    pub header: String,
    pub session_json: String,
    pub channels: Vec<Vec<u8>>,
}

/// Packages header metadata, session settings, and channel blocks into the supported DSL layout.
pub fn write_dsl_bytes(parts: &DslParts) -> Result<Vec<u8>, StoreError> {
    let cursor = Cursor::new(Vec::new());
    let mut zip = ZipWriter::new(cursor);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("header", opts)?;
    zip.write_all(parts.header.as_bytes())?;
    zip.start_file("decoders", opts)?;
    zip.write_all(br#"{"version":2,"decoders":[]}"#)?;
    zip.start_file("session", opts)?;
    zip.write_all(parts.session_json.as_bytes())?;
    for (index, bytes) in parts.channels.iter().enumerate() {
        zip.start_file(format!("L-{index}/0"), opts)?;
        zip.write_all(bytes)?;
    }
    let cursor = zip.finish()?;
    Ok(cursor.into_inner())
}

/// Read a `.dsl` zip written by this tool back into a capture archive.
///
/// The container has no analog block, so `analog` is empty. Channel colors
/// are a display palette because the header only stores names.
pub fn read_dsl_bytes(bytes: &[u8]) -> Result<ArchiveData, StoreError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes.to_vec()))?;
    let header = {
        let mut file = archive
            .by_name("header")
            .map_err(|_| StoreError::NotCapture)?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        text
    };
    let (fields, probe_names) = parse_dsl_header(&header);
    let samples: u64 = fields
        .get("samples")
        .and_then(|value| value.parse().ok())
        .ok_or(StoreError::NotCapture)?;
    let rate = fields
        .get("samplerate")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(1)
        .max(1);
    let trigger_pos: u64 = fields
        .get("trigger_pos")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let probes: usize = fields
        .get("probes")
        .and_then(|value| value.parse().ok())
        .unwrap_or(probe_names.len());
    if probes == 0 || samples == 0 || !samples.is_multiple_of(8) {
        return Err(StoreError::NotCapture);
    }
    let expect = (samples / 8) as usize;
    let mut logic = Vec::with_capacity(probes);
    for index in 0..probes {
        let mut file = archive
            .by_name(&format!("L-{index}/0"))
            .map_err(|_| StoreError::MissingChannel(index as u32))?;
        let mut packed = Vec::new();
        file.read_to_end(&mut packed)?;
        if packed.len() != expect {
            return Err(StoreError::NotCapture);
        }
        logic.push(packed);
    }
    const PALETTE: [&str; 8] = [
        "#e2b340", "#3dcc8e", "#5aa2ff", "#c58bff", "#ff8a5b", "#f2f2f2", "#7dcea0", "#f1948a",
    ];
    let channels = (0..probes)
        .map(|index| ChannelManifest {
            index: index as u32,
            name: probe_names
                .get(&(index as u32))
                .cloned()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| format!("D{index}")),
            color: PALETTE[index % PALETTE.len()].to_string(),
        })
        .collect();
    Ok(ArchiveData {
        manifest: Manifest {
            version: MANIFEST_VERSION,
            software: "logicview".into(),
            device: "file".into(),
            mode: fields
                .get("mode")
                .cloned()
                .unwrap_or_else(|| "logic".into()),
            sample_rate_hz: rate,
            sample_count: samples,
            duration_secs: samples as f64 / rate as f64,
            threshold_volts: 1.6,
            trigger: TriggerManifest {
                enabled: trigger_pos > 0,
                position_samples: (trigger_pos > 0).then_some(trigger_pos),
                instant: false,
            },
            channels,
            analog_channels: 0,
        },
        logic,
        analog: Vec::new(),
        serial: None,
    })
}

/// Loads an optional serial log next to a native capture directory.
fn read_serial_file(path: &Path) -> Result<Option<SerialLogData>, StoreError> {
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(path)?;
    Ok(Some(serde_json::from_str(&text)?))
}

/// Extracts capture metadata and probe names from the supported session header text.
fn parse_dsl_header(text: &str) -> (BTreeMap<String, String>, BTreeMap<u32, String>) {
    let mut fields = BTreeMap::new();
    let mut probes = BTreeMap::new();
    let mut section = String::new();
    let mut probe_index: Option<u32> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            section = name.to_string();
            probe_index = section.strip_prefix("probe").and_then(|n| n.parse().ok());
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if section == "header" {
            fields.insert(key.to_string(), value.to_string());
        } else if key == "name" {
            if let Some(index) = probe_index {
                probes.insert(index, value.to_string());
            }
        }
    }
    (fields, probes)
}

/// Reads one packed channel block from the supported DSL container for inspection and tests.
pub fn read_dsl_channel(bytes: &[u8], channel: usize) -> Result<Vec<u8>, StoreError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes.to_vec()))?;
    let mut file = archive
        .by_name(&format!("L-{channel}/0"))
        .map_err(|_| StoreError::MissingChannel(channel as u32))?;
    let mut out = Vec::new();
    file.read_to_end(&mut out)?;
    Ok(out)
}

/// Encodes analog samples in the portable byte order used by native captures.
fn f32_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 4);
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// Restores analog values while rejecting an incomplete final sample.
fn decode_f32(bytes: &[u8]) -> Result<Vec<f32>, StoreError> {
    let (chunks, rest) = bytes.as_chunks::<4>();
    if !rest.is_empty() {
        return Err(StoreError::BadAnalog);
    }
    Ok(chunks
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect())
}

#[cfg(test)]
mod tests {
    //! Checks native capture persistence and supported interchange packaging.

    use super::*;

    /// Builds a small native archive fixture with logic, analog, and display metadata.
    fn sample() -> ArchiveData {
        ArchiveData {
            manifest: Manifest {
                version: 1,
                software: "logicview 0.1.0".into(),
                device: "demo".into(),
                mode: "logic".into(),
                sample_rate_hz: 1_000_000,
                sample_count: 64,
                duration_secs: 0.000064,
                threshold_volts: 1.6,
                trigger: TriggerManifest {
                    enabled: false,
                    position_samples: None,
                    instant: false,
                },
                channels: vec![ChannelManifest {
                    index: 0,
                    name: "CLK".into(),
                    color: "#e2b340".into(),
                }],
                analog_channels: 1,
            },
            logic: vec![vec![0x0F, 0xF0, 0x00, 0xFF, 0x01, 0x02, 0x03, 0x04]],
            analog: vec![0.0, 0.5, -0.25, 1.0],
            serial: None,
        }
    }

    /// Checks that an optional serial log round-trips and that older archives stay loadable.
    #[test]
    fn serial_log_is_optional_and_round_trips() {
        let mut data = sample();
        data.serial = Some(SerialLogData {
            selected_ports: vec!["demo-serial".into()],
            mode: MonitorMode::Injector,
            capture_origin_ns: Some(1_000),
            events: vec![logicview_serial::SerialEvent {
                id: 1,
                port: "demo-serial".into(),
                direction: logicview_serial::SerialDirection::Sent,
                host_time_ns: 2_000,
                payload: logicview_serial::SerialPayload::bytes(b"Hi"),
            }],
        });
        let bytes = write_zip_bytes(&data).unwrap();
        let loaded = read_zip_bytes(&bytes).unwrap();
        assert_eq!(loaded.serial, data.serial);

        let mut old = sample();
        old.serial = None;
        let old_bytes = write_zip_bytes(&old).unwrap();
        let old_loaded = read_zip_bytes(&old_bytes).unwrap();
        assert!(old_loaded.serial.is_none());
        assert_eq!(old_loaded.logic, old.logic);
    }

    /// Checks that both native storage forms preserve metadata and sample values.
    #[test]
    fn directory_and_zip_round_trip() {
        let dir = std::env::temp_dir().join(format!("lvcap-dir-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let data = sample();
        write_directory(&dir, &data).unwrap();
        let loaded = read_directory(&dir).unwrap();
        assert_eq!(loaded.manifest, data.manifest);
        assert_eq!(loaded.logic, data.logic);
        assert_eq!(loaded.analog, data.analog);
        let _ = fs::remove_dir_all(&dir);

        let bytes = write_zip_bytes(&data).unwrap();
        assert_eq!(&bytes[..2], b"PK");
        let from_zip = read_zip_bytes(&bytes).unwrap();
        assert_eq!(from_zip.manifest.sample_count, 64);
        assert_eq!(from_zip.logic, data.logic);
        assert_eq!(from_zip.analog, data.analog);
    }

    /// Checks the named archive members required by the supported DSL writer.
    #[test]
    fn dsl_zip_keeps_the_header_and_channel_block() {
        let bytes = write_dsl_bytes(&DslParts {
            header: "[header]\nversion=3\n".into(),
            session_json: "{\"depth\":\"buffer\"}".into(),
            channels: vec![vec![0xAA, 0x55]],
        })
        .unwrap();
        assert_eq!(&bytes[..2], b"PK");
        let mut archive = ZipArchive::new(Cursor::new(bytes.clone())).unwrap();
        let mut header = String::new();
        archive
            .by_name("header")
            .unwrap()
            .read_to_string(&mut header)
            .unwrap();
        assert!(header.contains("version=3"));
        assert_eq!(read_dsl_channel(&bytes, 0).unwrap(), vec![0xAA, 0x55]);
    }

    /// Checks that supported DSL metadata and channel data restore into a native capture
    /// representation.
    #[test]
    fn dsl_zip_round_trips_into_an_archive() {
        let header = "\
[header]
version=3
driver=logicview
mode=logic
samples=16
probes=1
blocks=1
samplerate=1000000
trigger_pos=0
trigger_time=0.000000

[probe0]
name=CLK
trigger=
";
        let bytes = write_dsl_bytes(&DslParts {
            header: header.into(),
            session_json: "{}".into(),
            channels: vec![vec![0x0F, 0xF0]],
        })
        .unwrap();
        let data = read_dsl_bytes(&bytes).unwrap();
        assert_eq!(data.manifest.sample_count, 16);
        assert_eq!(data.manifest.sample_rate_hz, 1_000_000);
        assert_eq!(data.manifest.channels[0].name, "CLK");
        assert_eq!(data.logic, vec![vec![0x0F, 0xF0]]);
        assert!(data.analog.is_empty());
    }

    /// Checks that spreadsheet packaging includes the worksheet and required workbook members.
    #[test]
    fn xlsx_package_contains_the_worksheet() {
        let bytes = write_xlsx(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c t="inlineStr" r="A1"><is><t>time_s</t></is></c></row></sheetData></worksheet>"#,
        )
        .unwrap();
        assert_eq!(&bytes[..2], b"PK");
        let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut sheet = String::new();
        archive
            .by_name("xl/worksheets/sheet1.xml")
            .unwrap()
            .read_to_string(&mut sheet)
            .unwrap();
        assert!(sheet.contains("time_s"));
        assert!(archive.by_name("xl/workbook.xml").is_ok());
    }
}
