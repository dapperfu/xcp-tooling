//! Session file for xcp-client: `xcp-client --config session.toml`.
//!
//! Every section and key is optional. A file can say only what it needs:
//!
//! ```toml
//! headless = true            # no window; log to stdout and exit when done
//!
//! [connection]
//! transport = "tcp"          # simulator | tcp | serial | socketcan
//! target    = "127.0.0.1:5555"
//! a2l       = "demo.a2l"     # A2L, MAP or SYM; relative to this file
//! connect   = true           # connect at startup
//!
//! [measure]
//! signals      = ["*"]       # measurement names; "*" = all
//! calibrations = true        # also sample every characteristic via DAQ
//! start        = true        # start DAQ once connected
//!
//! [record]
//! file = "{date}_{time}_run.mf4"   # set => record DAQ to MDF 4
//!
//! [[write]]                  # calibration writes after connecting
//! name  = "demo_gain"
//! value = 2.5
//!
//! [stop]
//! after_s = 60               # stop DAQ, close the file, then exit (headless)
//! ```

use serde::Deserialize;
use std::path::{Path, PathBuf};
use xcp_a2l::{Measurement, Module};

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub headless: bool,
    #[serde(default)]
    pub connection: Connection,
    #[serde(default)]
    pub measure: Measure,
    pub record: Option<Record>,
    #[serde(default)]
    pub write: Vec<Write>,
    #[serde(default)]
    pub stop: Stop,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub transport: Option<String>,
    pub target: Option<String>,
    pub a2l: Option<PathBuf>,
    #[serde(default)]
    pub connect: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Measure {
    pub signals: Vec<String>,
    pub calibrations: bool,
    pub start: bool,
}

impl Default for Measure {
    fn default() -> Self {
        Measure {
            signals: vec!["*".into()],
            calibrations: false,
            start: false,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub file: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Write {
    pub name: String,
    pub value: f64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    pub after_s: Option<f64>,
}

impl Config {
    /// Read and check a session file. Relative paths resolve against its folder.
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut cfg: Config =
            toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let dir = path.parent().unwrap_or(Path::new("."));
        if let Some(a2l) = cfg.connection.a2l.as_mut()
            && a2l.is_relative()
        {
            *a2l = dir.join(&*a2l);
        }
        if let Some(r) = cfg.record.as_mut()
            && Path::new(&r.file).is_relative()
        {
            r.file = dir.join(&r.file).display().to_string();
        }
        if let Some(kind) = cfg.connection.transport.as_deref() {
            transport_kind(kind)?;
        }
        if cfg.headless && !cfg.connection.connect {
            return Err("headless = true needs [connection] connect = true".into());
        }
        Ok(cfg)
    }

    /// The GUI transport name for `[connection] transport`.
    pub fn kind(&self) -> Option<&'static str> {
        self.connection
            .transport
            .as_deref()
            .and_then(|k| transport_kind(k).ok())
    }
}

fn transport_kind(name: &str) -> Result<&'static str, String> {
    match name.to_ascii_lowercase().as_str() {
        "simulator" | "sim" => Ok("Simulator"),
        "tcp" => Ok("TCP"),
        "serial" => Ok("Serial"),
        "socketcan" | "can" => Ok("SocketCAN"),
        other => Err(format!(
            "unknown transport {other:?}: use simulator, tcp, serial or socketcan"
        )),
    }
}

/// Append each characteristic as a measurement so DAQ samples it too.
pub fn add_calibrations(module: &mut Module) {
    let extra: Vec<Measurement> = module
        .characteristics
        .iter()
        .filter(|c| !module.measurements.iter().any(|m| m.name == c.name))
        .map(|c| Measurement {
            name: c.name.clone(),
            description: c.description.clone(),
            datatype: c.datatype.clone(),
            compu: c.compu.clone(),
            address: c.address,
            length: xcp_a2l::datatype_size(&c.datatype),
            lower: c.lower,
            upper: c.upper,
            ..Default::default()
        })
        .collect();
    module.measurements.extend(extra);
}

/// Indices of the measurements named by `[measure] signals`, in module order.
pub fn select(module: &Module, names: &[String]) -> Result<Vec<usize>, String> {
    if names.iter().any(|n| n == "*") {
        return Ok((0..module.measurements.len()).collect());
    }
    if let Some(missing) = names
        .iter()
        .find(|n| !module.measurements.iter().any(|m| &m.name == *n))
    {
        return Err(format!("signal {missing:?} is not in the A2L"));
    }
    Ok(module
        .measurements
        .iter()
        .enumerate()
        .filter(|(_, m)| names.contains(&m.name))
        .map(|(i, _)| i)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_is_gui_defaults() {
        let c: Config = toml::from_str("").unwrap();
        assert!(!c.headless && !c.connection.connect && c.record.is_none());
        assert_eq!(c.measure.signals, ["*"]);
    }

    #[test]
    fn full_file_parses() {
        let c: Config = toml::from_str(
            r#"
            headless = true
            [connection]
            transport = "TCP"
            target = "10.0.0.2:5555"
            connect = true
            [measure]
            signals = ["a", "b"]
            calibrations = true
            start = true
            [record]
            file = "x.mf4"
            [[write]]
            name = "gain"
            value = 2
            [stop]
            after_s = 60
            "#,
        )
        .unwrap();
        assert_eq!(c.kind(), Some("TCP"));
        assert_eq!(c.write[0].value, 2.0);
        assert_eq!(c.stop.after_s, Some(60.0));
    }

    #[test]
    fn typo_is_rejected() {
        assert!(toml::from_str::<Config>("[conection]\nconnect = true").is_err());
    }
}
