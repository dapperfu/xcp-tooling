//! egui XCP master: connect, plot measurements, edit calibrations, watch DAQ.

mod config;
mod mdf;

use eframe::egui;
use egui_dock::{DockArea, DockState, TabViewer};
use egui_plot::{Line, Plot, PlotPoint, PlotPoints, Polygon};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use xcp_a2l::{Characteristic, Measurement, Module, datatype_size};
use xcp_proto::daq::{DaqDecoder, DaqPlan, DaqSignal};
use xcp_proto::mock::{MockConfig, MockTransport};
use xcp_proto::transport::{CanTransport, Framing, SerialTransport, TcpTransport, Transport};
use xcp_proto::{SocketCan, XcpMaster};

enum Command {
    Connect {
        kind: String,
        target: String,
        module: Box<Module>,
    },
    Start {
        selected: Vec<usize>,
    },
    Stop,
    Write {
        index: usize,
        text: String,
    },
    Disconnect,
    /// Set (Some) or clear (None) the recording filename pattern.
    Record(Option<String>),
}

struct Shared {
    status: String,
    log: Vec<String>,
    module: Option<Module>,
    samples: HashMap<usize, Vec<[f64; 2]>>,
    values: HashMap<usize, f64>,
    events: Vec<String>,
    daq_lines: Vec<String>,
    daq_running: bool,
    t0: Option<Instant>,
    /// Samples kept per measurement; older ones are dropped.
    max_samples: usize,
    /// File currently being recorded, if any.
    recording: Option<String>,
    /// Description file loaded from the Connect tab, --a2l or --config.
    a2l_path: Option<std::path::PathBuf>,
}

impl Shared {
    fn log(&mut self, line: String) {
        self.log.push(line);
        if self.log.len() > 400 {
            self.log.drain(0..100);
        }
    }
}

struct XcpApp {
    dock: DockState<Tab>,
    shared: Arc<Mutex<Shared>>,
    tx: std::sync::mpsc::Sender<Command>,
    kind: String,
    target: String,
    selected: Vec<bool>,
    cal_text: HashMap<usize, String>,
    /// Keep the plot's time axis on the newest samples.
    auto_scroll: bool,
    /// Seconds of history shown while auto scrolling.
    window_s: f64,
    /// Record DAQ samples to an MDF4 file.
    record: bool,
    /// Recording filename; {date}, {time}, {datetime} are substituted.
    record_file: String,
    /// Folder recordings are saved in; defaults to the working directory the
    /// client was started from.
    record_dir: String,
    /// `[stop] after_s` deadline: stop DAQ and recording then.
    stop_at: Option<Instant>,
    /// What a left-drag on the Measure plot does.
    zoom: ZoomMode,
    /// Plot coordinate where the current zoom drag began.
    zoom_from: Option<PlotPoint>,
    /// Fit the plot to the data on the next frame.
    reset_plot: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum ZoomMode {
    /// Drag pans; the wheel zooms both axes.
    Pan,
    /// Drag a rectangle to zoom both axes.
    Box,
    /// Drag a span to zoom time only; the wheel zooms time only.
    Horizontal,
    /// Drag a span to zoom value only; the wheel zooms value only.
    Vertical,
}

#[derive(Clone, PartialEq)]
enum Tab {
    Connect,
    Measure,
    Calibrate,
    Daq,
    Log,
}

impl Tab {
    fn title(&self) -> &'static str {
        match self {
            Tab::Connect => "Connect",
            Tab::Measure => "Measure",
            Tab::Calibrate => "Calibrate",
            Tab::Daq => "DAQ",
            Tab::Log => "Log",
        }
    }
}

struct Viewer<'a> {
    app: &'a mut XcpApp,
}

impl TabViewer for Viewer<'_> {
    type Tab = Tab;

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        tab.title().into()
    }

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        #[allow(deprecated)]
        egui::Id::new(tab.title())
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        match tab {
            Tab::Connect => connect_ui(ui, self.app),
            Tab::Measure => measure_ui(ui, self.app),
            Tab::Calibrate => cal_ui(ui, self.app),
            Tab::Daq => daq_ui(ui, self.app),
            Tab::Log => log_ui(ui, self.app),
        }
    }
}

fn main() -> eframe::Result {
    if std::env::args().skip(1).any(|a| a == "-h" || a == "--help") {
        println!(
            "Usage: xcp-client [options]

Options:
  --a2l <file>      load this A2L at startup (also --a2l=<file>)
  --config <file>   load a session file (TOML); see examples/*.toml
  --headless        run the session without a window (needs --config)
  -h, --help        show this help"
        );
        return Ok(());
    }
    let cfg = match arg_value("--config").map(|p| config::Config::load(&p)) {
        None => config::Config::default(),
        Some(Ok(c)) => c,
        Some(Err(e)) => {
            eprintln!("xcp-client: {e}");
            std::process::exit(2);
        }
    };
    let headless = cfg.headless || std::env::args().any(|a| a == "--headless");
    let shared = Arc::new(Mutex::new(Shared {
        status: "disconnected".into(),
        log: Vec::new(),
        module: None,
        samples: HashMap::new(),
        values: HashMap::new(),
        events: Vec::new(),
        daq_lines: Vec::new(),
        daq_running: false,
        t0: None,
        max_samples: 500,
        recording: None,
        a2l_path: None,
    }));
    let (tx, rx) = std::sync::mpsc::channel();
    let worker_shared = Arc::clone(&shared);
    thread::spawn(move || worker(rx, worker_shared));
    let mut app = XcpApp {
        dock: DockState::new(vec![
            Tab::Connect,
            Tab::Measure,
            Tab::Calibrate,
            Tab::Daq,
            Tab::Log,
        ]),
        shared,
        tx,
        kind: "Simulator".into(),
        target: "127.0.0.1:5555".into(),
        selected: Vec::new(),
        cal_text: HashMap::new(),
        auto_scroll: true,
        window_s: 5.0,
        record: false,
        record_file: "{date}_{time}_Demo.mf4".into(),
        record_dir: std::env::current_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|_| ".".into()),
        stop_at: None,
        zoom: ZoomMode::Box,
        zoom_from: None,
        reset_plot: false,
    };
    if let Some(kind) = cfg.kind() {
        app.kind = kind.into();
        app.target = list_devices(kind)
            .into_iter()
            .next()
            .unwrap_or_else(|| default_target(kind).into());
    }
    if let Some(t) = &cfg.connection.target {
        app.target = t.clone();
    }
    if let Some(r) = &cfg.record {
        // The session file's record path is already absolute: show it as
        // folder + file name.
        let path = std::path::Path::new(&r.file);
        if let (Some(dir), Some(name)) = (path.parent(), path.file_name()) {
            app.record_dir = dir.display().to_string();
            app.record_file = name.to_string_lossy().into_owned();
        } else {
            app.record_file = r.file.clone();
        }
    }
    if let Some(path) = arg_value("--a2l").or(cfg.connection.a2l.clone()) {
        // A missing or broken file must not leave the simulator's module in
        // place: its addresses would be read from the real server.
        if !path.is_file() {
            eprintln!("xcp-client: --a2l {}: no such file", path.display());
            std::process::exit(2);
        }
        load_module(&mut app, &path);
    }
    if headless {
        std::process::exit(run_headless(&app, &cfg));
    }
    if cfg.connection.connect {
        match startup(&app, &cfg) {
            Ok(selected) => {
                app.selected = selected;
                app.record = cfg.record.is_some();
                app.stop_at = cfg
                    .stop
                    .after_s
                    .map(|s| Instant::now() + Duration::from_secs_f64(s));
            }
            Err(e) => app.shared.lock().unwrap().log(format!("config: {e}")),
        }
    }
    eframe::run_native(
        "xcp-client",
        eframe::NativeOptions::default(),
        Box::new(|_cc| Ok(Box::new(app))),
    )
}

impl eframe::App for XcpApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.ctx().request_repaint_after(Duration::from_millis(50));
        if self.stop_at.is_some_and(|t| Instant::now() >= t) {
            self.stop_at = None;
            self.record = false;
            let _ = self.tx.send(Command::Stop);
            let _ = self.tx.send(Command::Record(None));
        }
        toolbar(ui, self);
        status_bar(ui, self);
        let mut dock = std::mem::replace(&mut self.dock, DockState::new(Vec::new()));
        DockArea::new(&mut dock).show_inside(ui, &mut Viewer { app: self });
        self.dock = dock;
    }
}

fn connect_ui(ui: &mut egui::Ui, app: &mut XcpApp) {
    egui::Grid::new("connect_grid")
        .num_columns(2)
        .spacing([12.0, 8.0])
        .show(ui, |ui| {
            ui.label("Transport:");
            egui::ComboBox::from_id_salt("transport")
                .selected_text(&app.kind)
                .show_ui(ui, |ui| {
                    for kind in ["Simulator", "TCP", "Serial", "SocketCAN"] {
                        if ui
                            .selectable_value(&mut app.kind, kind.into(), kind)
                            .changed()
                        {
                            app.target = list_devices(kind)
                                .into_iter()
                                .next()
                                .unwrap_or_else(|| default_target(kind).into());
                        }
                    }
                });
            ui.end_row();

            ui.label(match app.kind.as_str() {
                "Serial" => "Serial port:",
                "SocketCAN" => "CAN interface:",
                "Simulator" => "Connection:",
                _ => "Host:port:",
            });
            match app.kind.as_str() {
                "Simulator" => {
                    ui.weak("built-in slave");
                }
                "TCP" => {
                    ui.text_edit_singleline(&mut app.target);
                }
                kind => {
                    let devices = list_devices(kind);
                    if devices.is_empty() {
                        ui.text_edit_singleline(&mut app.target);
                    } else {
                        egui::ComboBox::from_id_salt("device")
                            .selected_text(&app.target)
                            .show_ui(ui, |ui| {
                                for dev in &devices {
                                    ui.selectable_value(&mut app.target, dev.clone(), dev);
                                }
                            });
                    }
                }
            }
            ui.end_row();

            if app.kind == "SocketCAN" {
                ui.label("CAN IDs:");
                ui.weak("command 0x7E0, response 0x7E1");
                ui.end_row();
            }

            ui.label("Description:");
            if ui.button("Open A2L or MAP").clicked()
                && let Some(path) = rfd::FileDialog::new().pick_file()
            {
                load_module(app, &path);
            }
            ui.end_row();
        });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button("Connect").clicked() {
            connect(app);
        }
        if ui.button("Disconnect").clicked() {
            let _ = app.tx.send(Command::Disconnect);
        }
    });
}

fn connect(app: &mut XcpApp) {
    let module = app
        .shared
        .lock()
        .unwrap()
        .module
        .clone()
        .unwrap_or_else(simulator_module);
    app.selected = vec![true; module.measurements.len()];
    let _ = app.tx.send(Command::Connect {
        kind: app.kind.clone(),
        target: app.target.clone(),
        module: Box::new(module),
    });
}

fn start_selected(app: &XcpApp) {
    let selected: Vec<usize> = app
        .selected
        .iter()
        .enumerate()
        .filter(|(_, on)| **on)
        .map(|(i, _)| i)
        .collect();
    let _ = app.tx.send(Command::Start { selected });
}

/// Top bar: connection and DAQ controls, then the Measure plot's zoom mode.
fn toolbar(ui: &mut egui::Ui, app: &mut XcpApp) {
    egui::Panel::top("toolbar")
        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 4)))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (connected, running) = {
                    let g = app.shared.lock().unwrap();
                    (g.status.starts_with("connected"), g.daq_running)
                };
                if connected {
                    if ui.button("⏏ Disconnect").clicked() {
                        let _ = app.tx.send(Command::Disconnect);
                    }
                } else if ui.button("🔗 Connect").clicked() {
                    connect(app);
                }
                ui.add_enabled_ui(connected, |ui| {
                    if running {
                        if ui.button("⏹ Stop DAQ").clicked() {
                            let _ = app.tx.send(Command::Stop);
                        }
                    } else if ui.button("▶ Start DAQ").clicked() {
                        start_selected(app);
                    }
                });
                ui.separator();
                ui.label("Zoom:");
                for (mode, text, tip) in [
                    (
                        ZoomMode::Box,
                        "⬚ Box",
                        "Drag a rectangle to zoom time and value",
                    ),
                    (
                        ZoomMode::Horizontal,
                        "↔ Time",
                        "Drag to zoom the time axis only",
                    ),
                    (
                        ZoomMode::Vertical,
                        "↕ Value",
                        "Drag to zoom the value axis only",
                    ),
                    (ZoomMode::Pan, "✋ Pan", "Drag to pan"),
                ] {
                    ui.selectable_value(&mut app.zoom, mode, text)
                        .on_hover_text(tip);
                }
                if ui
                    .button("⟲ Fit")
                    .on_hover_text("Fit to the data and follow new samples")
                    .clicked()
                {
                    app.reset_plot = true;
                    app.auto_scroll = true;
                }
            });
        });
}

fn status_bar(ui: &mut egui::Ui, app: &XcpApp) {
    let status = app.shared.lock().unwrap().status.clone();
    let connected = status.starts_with("connected");
    let fill = if connected {
        egui::Color32::from_rgb(0x1F, 0x5E, 0x3B) // evergreen
    } else {
        egui::Color32::from_rgb(0x8A, 0x2B, 0x1A) // burnt red
    };
    egui::Panel::bottom("status_bar")
        .frame(
            egui::Frame::new()
                .fill(fill)
                .inner_margin(egui::Margin::symmetric(8, 4)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let icon = if connected { "🔗" } else { "⛔" };
                ui.colored_label(egui::Color32::WHITE, icon)
                    .on_hover_text(if connected {
                        "connected"
                    } else {
                        "disconnected"
                    });
                ui.colored_label(egui::Color32::WHITE, &status);
                ui.separator();
                let a2l = app.shared.lock().unwrap().a2l_path.clone();
                let name = a2l.as_ref().map_or_else(
                    || "built-in demo".to_string(),
                    |p| {
                        p.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    },
                );
                let label = ui.colored_label(egui::Color32::WHITE, format!("A2L: {name}"));
                if let Some(p) = a2l {
                    label.on_hover_text(p.display().to_string());
                }
            });
        });
}

fn measure_ui(ui: &mut egui::Ui, app: &mut XcpApp) {
    let module = app.shared.lock().unwrap().module.clone();
    let Some(module) = module else {
        ui.label("Connect and load an A2L first.");
        return;
    };
    if app.selected.len() != module.measurements.len() {
        app.selected = vec![true; module.measurements.len()];
    }
    ui.horizontal(|ui| {
        let running = app.shared.lock().unwrap().daq_running;
        if running {
            if ui.button("Stop DAQ").clicked() {
                let _ = app.tx.send(Command::Stop);
            }
        } else if ui.button("Start DAQ").clicked() {
            start_selected(app);
        }
        ui.separator();
        ui.checkbox(&mut app.auto_scroll, "Auto scroll");
        ui.add_enabled(
            app.auto_scroll,
            egui::DragValue::new(&mut app.window_s)
                .range(0.5..=600.0)
                .speed(0.5)
                .suffix(" s"),
        );
        ui.separator();
        ui.label("Samples");
        let mut g = app.shared.lock().unwrap();
        ui.add(
            egui::DragValue::new(&mut g.max_samples)
                .range(10..=1_000_000)
                .speed(10),
        )
        .on_hover_text("Samples kept per measurement");
        drop(g);
        ui.separator();
        let recording = app.shared.lock().unwrap().recording.clone();
        if ui
            .checkbox(&mut app.record, "Record")
            .on_hover_text("Log DAQ samples to an MDF 4 file")
            .changed()
        {
            let _ = app
                .tx
                .send(Command::Record(app.record.then(|| record_path(app))));
        }
        ui.label("Folder");
        ui.add_enabled(
            !app.record,
            egui::TextEdit::singleline(&mut app.record_dir).desired_width(220.0),
        )
        .on_hover_text("Save folder; defaults to where xcp-client was started");
        ui.add_enabled(
            !app.record,
            egui::TextEdit::singleline(&mut app.record_file).desired_width(220.0),
        )
        .on_hover_text("{date} {time} {datetime} are substituted when recording starts");
        if let Some(f) = recording {
            ui.colored_label(egui::Color32::RED, format!("● {f}"));
        }
    });
    egui::ScrollArea::vertical()
        .max_height(160.0)
        .show(ui, |ui| {
            for (i, m) in module.measurements.iter().enumerate() {
                let value = app.shared.lock().unwrap().values.get(&i).copied();
                ui.horizontal(|ui| {
                    ui.checkbox(&mut app.selected[i], &m.name);
                    ui.label(format!("0x{:08X} {}", m.address, m.datatype));
                    if let Some(v) = value {
                        ui.label(format!("{v:.4} {}", m.unit));
                    }
                });
            }
        });
    let samples = app.shared.lock().unwrap().samples.clone();
    let latest = samples
        .iter()
        .filter(|(i, _)| app.selected.get(**i).copied().unwrap_or(false))
        .filter_map(|(_, pts)| pts.last().map(|p| p[0]))
        .fold(None, |acc: Option<f64>, t| {
            Some(acc.map_or(t, |a| a.max(t)))
        });
    let auto_scroll = app.auto_scroll;
    let window_s = app.window_s;
    let zoom = app.zoom;
    let mut plot_cfg = Plot::new("meas")
        .height(280.0)
        .allow_boxed_zoom(false)
        .allow_drag(zoom == ZoomMode::Pan)
        .allow_zoom(match zoom {
            ZoomMode::Horizontal => [true, false],
            ZoomMode::Vertical => [false, true],
            _ => [true, true],
        });
    if std::mem::take(&mut app.reset_plot) {
        plot_cfg = plot_cfg.reset();
    }
    let mut zoom_from = app.zoom_from;
    let mut zoomed = false;
    let shown = plot_cfg.show(ui, |plot| {
        for (i, m) in module.measurements.iter().enumerate() {
            if !app.selected[i] {
                continue;
            }
            if let Some(pts) = samples.get(&i) {
                plot.line(Line::new(&m.name, PlotPoints::from(pts.clone())));
            }
        }
        if auto_scroll && let Some(t) = latest {
            // Follow the newest sample; keep the y axis fitted to the data.
            plot.set_plot_bounds_x((t - window_s).max(0.0)..=t.max(window_s));
            plot.set_auto_bounds([false, true]);
        }
        if zoom != ZoomMode::Pan {
            zoomed = drag_zoom(plot, zoom, &mut zoom_from);
        }
    });
    app.zoom_from = zoom_from;
    if zoomed {
        app.auto_scroll = false;
    }
    // Panning or zooming the time axis by hand stops following the clock.
    let r = &shown.response;
    if r.dragged() || (r.hovered() && ui.input(|i| i.smooth_scroll_delta != egui::Vec2::ZERO)) {
        app.auto_scroll = false;
    }
}

/// Left-drag zoom on the plot: draw the selection while dragging and apply
/// it on release. Returns true when the view was zoomed.
fn drag_zoom(plot: &mut egui_plot::PlotUi, mode: ZoomMode, from: &mut Option<PlotPoint>) -> bool {
    let (started, dragging, stopped) = {
        let r = plot.response();
        (
            r.drag_started_by(egui::PointerButton::Primary),
            r.dragged_by(egui::PointerButton::Primary),
            r.drag_stopped_by(egui::PointerButton::Primary),
        )
    };
    if started {
        // egui reports the drag only after the pointer has moved; anchor the
        // selection where the button went down, not where the drag was noticed.
        let origin = plot.ctx().input(|i| i.pointer.press_origin());
        *from = origin
            .map(|p| plot.transform().value_from_position(p))
            .or_else(|| plot.pointer_coordinate());
    }
    let (Some(a), Some(b)) = (*from, plot.pointer_coordinate()) else {
        if stopped {
            *from = None;
        }
        return false;
    };
    let view = plot.plot_bounds();
    let (x0, x1) = match mode {
        ZoomMode::Vertical => (view.min()[0], view.max()[0]),
        _ => (a.x.min(b.x), a.x.max(b.x)),
    };
    let (y0, y1) = match mode {
        ZoomMode::Horizontal => (view.min()[1], view.max()[1]),
        _ => (a.y.min(b.y), a.y.max(b.y)),
    };
    if dragging {
        // Hold the view still: auto-fit would chase the selection polygon.
        plot.set_auto_bounds([false, false]);
        plot.polygon(
            Polygon::new(
                "zoom",
                PlotPoints::from(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]),
            )
            .fill_color(egui::Color32::from_rgba_unmultiplied(120, 160, 255, 40))
            .allow_hover(false),
        );
    }
    if !stopped {
        return false;
    }
    *from = None;
    // Ignore clicks and slivers: need a few pixels of drag on the zoomed axis.
    let px = plot.transform().dpos_dvalue();
    let wide = ((x1 - x0) * px[0]).abs() > 4.0;
    let tall = ((y1 - y0) * px[1]).abs() > 4.0;
    let ok = match mode {
        ZoomMode::Horizontal => wide,
        ZoomMode::Vertical => tall,
        _ => wide && tall,
    };
    if ok {
        plot.set_plot_bounds_x(x0..=x1);
        plot.set_plot_bounds_y(y0..=y1);
        plot.set_auto_bounds([false, false]);
    }
    ok
}

fn cal_ui(ui: &mut egui::Ui, app: &mut XcpApp) {
    let chars: Vec<Characteristic> = app
        .shared
        .lock()
        .unwrap()
        .module
        .as_ref()
        .map(|m| m.characteristics.clone())
        .unwrap_or_default();
    if chars.is_empty() {
        ui.label("No characteristics in the A2L.");
        return;
    }
    for (i, c) in chars.iter().enumerate() {
        let text = app.cal_text.entry(i).or_insert_with(|| "0".into());
        ui.horizontal(|ui| {
            ui.label(format!("{} ({})", c.name, c.datatype));
            ui.text_edit_singleline(text);
            if ui.button("Write").clicked() {
                let _ = app.tx.send(Command::Write {
                    index: i,
                    text: text.clone(),
                });
            }
        });
        if c.length > datatype_size(&c.datatype) {
            ui.label(format!(
                "array of {} bytes at 0x{:08X}; the value writes the first element",
                c.length, c.address
            ));
        }
    }
}

fn daq_ui(ui: &mut egui::Ui, app: &mut XcpApp) {
    let g = app.shared.lock().unwrap();
    ui.label("Events");
    for ev in &g.events {
        ui.label(ev);
    }
    ui.separator();
    for line in &g.daq_lines {
        ui.label(line);
    }
}

fn log_ui(ui: &mut egui::Ui, app: &mut XcpApp) {
    let log = app.shared.lock().unwrap().log.clone();
    egui::ScrollArea::vertical().show(ui, |ui| {
        for line in log.iter().rev().take(200) {
            ui.label(line);
        }
    });
}

fn simulator_module() -> Module {
    xcp_a2l::Module::parse(
        r#"
        /begin MEASUREMENT demo_counter "tick" ULONG NO_COMPU_METHOD 0 0 0 1
          ECU_ADDRESS 0x20000000
        /end MEASUREMENT
        /begin MEASUREMENT demo_sine "sine" FLOAT32_IEEE NO_COMPU_METHOD 0 0 -1 1
          ECU_ADDRESS 0x20000008
        /end MEASUREMENT
        /begin CHARACTERISTIC demo_gain "gain" VALUE 0x20000004 RL_F32 0 NO_COMPU_METHOD -10 10
        /end CHARACTERISTIC
        /begin RECORD_LAYOUT RL_F32 FNC_VALUES 1 FLOAT32_IEEE ROW_DIR DIRECT /end RECORD_LAYOUT
        /begin EVENT "10ms" "10ms" 0 DAQ 0xFF 10 6 0 /end EVENT
        "#,
    )
    .expect("built-in A2L")
}

/// The recording file: the file name pattern inside the save folder (an
/// absolute file name is used as it is).
fn record_path(app: &XcpApp) -> String {
    let dir = app.record_dir.trim();
    if dir.is_empty() {
        return app.record_file.clone();
    }
    std::path::Path::new(dir)
        .join(&app.record_file)
        .display()
        .to_string()
}

/// Default target text for a transport with no enumerable devices.
fn default_target(kind: &str) -> &'static str {
    match kind {
        "TCP" | "Simulator" => "127.0.0.1:5555",
        "Serial" => "/dev/ttyUSB0",
        "SocketCAN" => "can0",
        _ => "",
    }
}

/// Devices present on this host for the selected transport, sorted by name.
/// SocketCAN lists every CAN-type netdev (ARPHRD_CAN = 280), vcan included;
/// Serial lists USB, ACM and on-board UART tty nodes.
fn list_devices(kind: &str) -> Vec<String> {
    let mut out: Vec<String> = match kind {
        "SocketCAN" => std::fs::read_dir("/sys/class/net")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                std::fs::read_to_string(e.path().join("type")).is_ok_and(|t| t.trim() == "280")
            })
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        "Serial" => std::fs::read_dir("/dev")
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| {
                ["ttyUSB", "ttyACM", "ttyAMA", "ttyTHS", "rfcomm"]
                    .iter()
                    .any(|p| n.starts_with(p))
            })
            .map(|n| format!("/dev/{n}"))
            .collect(),
        _ => Vec::new(),
    };
    out.sort();
    out
}

/// Load an A2L, MAP or SYM file into the shared module and log the result.
fn load_module(app: &mut XcpApp, path: &std::path::Path) {
    let path_s = path.display().to_string();
    let loaded = if path_s.ends_with(".map") || path_s.ends_with(".sym") {
        xcp_a2l::load_paths(
            path_s.ends_with(".map").then_some(path),
            None,
            path_s.ends_with(".sym").then_some(path),
            None,
        )
    } else {
        xcp_a2l::load_paths(None, None, None, Some(path))
    };
    match loaded {
        Ok(module) => {
            app.selected = vec![true; module.measurements.len()];
            app.cal_text.clear();
            let mut g = app.shared.lock().unwrap();
            g.log(format!(
                "loaded {} measurements from {path_s}",
                module.measurements.len()
            ));
            g.module = Some(module);
            g.a2l_path = Some(path.to_path_buf());
        }
        Err(e) => app.shared.lock().unwrap().log(format!("A2L: {e}")),
    }
}

/// Parse `--<name>=<value>` or `--<name> <value>` from the command line.
fn arg_value(name: &str) -> Option<std::path::PathBuf> {
    let mut args = std::env::args().skip(1);
    let prefix = format!("{name}=");
    while let Some(a) = args.next() {
        if let Some(p) = a.strip_prefix(&prefix) {
            return Some(p.into());
        }
        if a == name {
            return args.next().map(Into::into);
        }
    }
    None
}

/// Queue the session's connect, writes, recording and DAQ start on the
/// worker; it runs them in order. Returns the selection as GUI checkboxes.
fn startup(app: &XcpApp, cfg: &config::Config) -> Result<Vec<bool>, String> {
    let mut module = app
        .shared
        .lock()
        .unwrap()
        .module
        .clone()
        .unwrap_or_else(simulator_module);
    if cfg.measure.calibrations {
        config::add_calibrations(&mut module);
    }
    let selected = config::select(&module, &cfg.measure.signals)?;
    let mut writes = Vec::new();
    for w in &cfg.write {
        let index = module
            .characteristics
            .iter()
            .position(|c| c.name == w.name)
            .ok_or_else(|| format!("characteristic {:?} is not in the A2L", w.name))?;
        writes.push(Command::Write {
            index,
            text: w.value.to_string(),
        });
    }
    let mut mask = vec![false; module.measurements.len()];
    for i in &selected {
        mask[*i] = true;
    }
    let _ = app.tx.send(Command::Connect {
        kind: app.kind.clone(),
        target: app.target.clone(),
        module: Box::new(module),
    });
    for w in writes {
        let _ = app.tx.send(w);
    }
    if let Some(r) = &cfg.record {
        let _ = app.tx.send(Command::Record(Some(r.file.clone())));
    }
    if cfg.measure.start {
        let _ = app.tx.send(Command::Start { selected });
    }
    Ok(mask)
}

/// Run the session without a window, printing the log. Returns the exit code.
fn run_headless(app: &XcpApp, cfg: &config::Config) -> i32 {
    let mut printed = 0;
    let print_log = |printed: &mut usize| {
        let g = app.shared.lock().unwrap();
        // The log drops its oldest lines when long; never index past it.
        *printed = (*printed).min(g.log.len());
        for line in &g.log[*printed..] {
            println!("{line}");
        }
        *printed = g.log.len();
    };
    print_log(&mut printed);
    let selected: Vec<usize> = match startup(app, cfg) {
        Ok(mask) => (0..mask.len()).filter(|i| mask[*i]).collect(),
        Err(e) => {
            eprintln!("xcp-client: {e}");
            return 2;
        }
    };
    // SIGINT/SIGTERM end the run like [stop] after_s, so the MDF is finished;
    // SIGHUP closes the current MDF and restarts DAQ into a new one.
    let quit = Arc::new(AtomicBool::new(false));
    let hup = Arc::new(AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        let _ = signal_hook::flag::register(sig, Arc::clone(&quit));
    }
    let _ = signal_hook::flag::register(signal_hook::consts::SIGHUP, Arc::clone(&hup));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        thread::sleep(Duration::from_millis(100));
        print_log(&mut printed);
        let g = app.shared.lock().unwrap();
        if g.status.starts_with("connected") {
            break;
        }
        if Instant::now() >= deadline
            || g.log
                .iter()
                .any(|l| l.contains("failed") || l.starts_with("transport:"))
        {
            eprintln!(
                "xcp-client: could not connect to {} {}",
                app.kind, app.target
            );
            return 1;
        }
    }
    let end = cfg
        .stop
        .after_s
        .map(|s| Instant::now() + Duration::from_secs_f64(s));
    if end.is_none() {
        println!("running until Ctrl-C ([stop] after_s not set)");
    }
    while end.is_none_or(|t| Instant::now() < t) {
        if quit.load(Ordering::Relaxed) {
            println!("interrupted; stopping");
            break;
        }
        if hup.swap(false, Ordering::Relaxed) {
            println!("SIGHUP: restarting DAQ and recording");
            let _ = app.tx.send(Command::Stop);
            let _ = app.tx.send(Command::Record(None));
            if let Some(r) = &cfg.record {
                let _ = app.tx.send(Command::Record(Some(r.file.clone())));
            }
            let _ = app.tx.send(Command::Start {
                selected: selected.clone(),
            });
        }
        thread::sleep(Duration::from_millis(100));
        print_log(&mut printed);
    }
    let _ = app.tx.send(Command::Stop);
    let _ = app.tx.send(Command::Record(None));
    let _ = app.tx.send(Command::Disconnect);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && app.shared.lock().unwrap().status != "disconnected" {
        thread::sleep(Duration::from_millis(50));
    }
    print_log(&mut printed);
    0
}

fn open_transport(kind: &str, target: &str) -> Result<Box<dyn Transport>, String> {
    match kind {
        "TCP" => TcpTransport::connect(target, Duration::from_secs(2))
            .map(|t| Box::new(t) as Box<dyn Transport>)
            .map_err(|e| e.to_string()),
        "Serial" => SerialTransport::open(target, 115200, Framing::SXI_LEN_CTR_WORD)
            .map(|t| Box::new(t) as Box<dyn Transport>)
            .map_err(|e| e.to_string()),
        "SocketCAN" => {
            let driver = SocketCan::open(target).map_err(|e| e.to_string())?;
            let t = CanTransport {
                driver,
                tx_id: 0x7E0,
                rx_id: 0x7E1,
                extended: false,
                pad: true,
            };
            Ok(Box::new(t))
        }
        _ => Ok(Box::new(MockTransport::new(MockConfig::default()))),
    }
}

fn worker(rx: std::sync::mpsc::Receiver<Command>, shared: Arc<Mutex<Shared>>) {
    let mut master: Option<XcpMaster> = None;
    let mut decoder: Option<DaqDecoder> = None;
    let mut module: Option<Module> = None;
    let mut record: Option<String> = None;
    let mut rec = Recorder::default();
    let mut running: Vec<usize> = Vec::new();
    loop {
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Command::Disconnect => {
                    if let Some(m) = master.as_mut() {
                        let _ = m.disconnect();
                    }
                    master = None;
                    decoder = None;
                    rec.stop(&shared);
                    shared.lock().unwrap().daq_running = false;
                    shared.lock().unwrap().status = "disconnected".into();
                }
                Command::Connect {
                    kind,
                    target,
                    module: loaded,
                } => {
                    module = Some((*loaded).clone());
                    decoder = None;
                    match open_transport(&kind, &target) {
                        Ok(transport) => {
                            let mut m = XcpMaster::new(transport);
                            match m.connect() {
                                Ok(info) => {
                                    let id = m.get_id(0).unwrap_or_default();
                                    let events = m
                                        .get_daq_info()
                                        .ok()
                                        .map(|d| m.get_daq_events(&d))
                                        .unwrap_or_default();
                                    let mut g = shared.lock().unwrap();
                                    g.status = format!(
                                        "connected {kind} CTO {} DTO {} id {id}",
                                        info.max_cto, info.max_dto
                                    );
                                    let status = g.status.clone();
                                    g.log(format!(
                                        "CONNECT resource 0x{:02X} {status}",
                                        info.resource
                                    ));
                                    g.events = events
                                        .iter()
                                        .map(|e| {
                                            format!(
                                                "{} ch {} {}",
                                                e.name,
                                                e.channel,
                                                e.cycle_seconds()
                                                    .map(|s| format!("{s:.4}s"))
                                                    .unwrap_or_default()
                                            )
                                        })
                                        .collect();
                                    g.module = Some(*loaded);
                                    g.daq_running = false;
                                    g.t0 = None;
                                    g.samples.clear();
                                }
                                Err(e) => {
                                    shared.lock().unwrap().log(format!("CONNECT failed: {e}"))
                                }
                            }
                            master = Some(m);
                        }
                        Err(e) => shared.lock().unwrap().log(format!("transport: {e}")),
                    }
                }
                Command::Start { selected } => {
                    let Some(m) = master.as_mut() else { continue };
                    let Some(module) = module.as_ref() else {
                        continue;
                    };
                    match start_daq(m, module, &selected) {
                        Ok((built, lines)) => {
                            let mut g = shared.lock().unwrap();
                            g.daq_lines = lines;
                            g.daq_running = true;
                            g.log(format!("DAQ started, {} list(s)", built.lists.len()));
                            decoder = Some(DaqDecoder::new(built));
                            drop(g);
                            running = selected.clone();
                            if let Some(p) = record.as_deref() {
                                rec.start(p, module, &selected, &shared);
                            }
                        }
                        Err(e) => shared.lock().unwrap().log(format!("DAQ: {e}")),
                    }
                }
                Command::Stop => {
                    let Some(m) = master.as_mut() else { continue };
                    let result = DaqPlan::stop(m);
                    decoder = None;
                    rec.stop(&shared);
                    let mut g = shared.lock().unwrap();
                    g.daq_running = false;
                    match result {
                        Ok(()) => g.log("DAQ stopped".into()),
                        Err(e) => g.log(format!("DAQ stop: {e}")),
                    }
                }
                Command::Record(pattern) => {
                    record = pattern;
                    match (&record, decoder.is_some(), module.as_ref()) {
                        (None, _, _) => rec.stop(&shared),
                        (Some(p), true, Some(m)) if rec.writer.is_none() => {
                            rec.start(p, m, &running, &shared);
                        }
                        _ => {}
                    }
                }
                Command::Write { index, text } => {
                    let Some(m) = master.as_mut() else { continue };
                    let Some(module) = module.as_ref() else {
                        continue;
                    };
                    let Some(c) = module.characteristics.get(index) else {
                        continue;
                    };
                    match encode_value(&text, &c.datatype, module.little_endian) {
                        Ok(bytes) => match m.write_memory(c.address as u32, 0, &bytes) {
                            Ok(()) => shared
                                .lock()
                                .unwrap()
                                .log(format!("DOWNLOAD {} = {text}", c.name)),
                            Err(e) => shared
                                .lock()
                                .unwrap()
                                .log(format!("DOWNLOAD {}: {e}", c.name)),
                        },
                        Err(e) => shared.lock().unwrap().log(e),
                    }
                }
            }
        }
        if let (Some(m), Some(plan)) = (master.as_mut(), decoder.as_mut()) {
            if m.poll(Duration::from_millis(20)).is_ok() {
                let mut samples = Vec::new();
                while let Some((when, pkt)) = m.pop_dto() {
                    plan.decode(&pkt, &mut samples);
                    let _ = when;
                }
                if !samples.is_empty() {
                    let mut g = shared.lock().unwrap();
                    let t0 = *g.t0.get_or_insert_with(Instant::now);
                    let module = g.module.clone();
                    for s in samples {
                        let t = t0.elapsed().as_secs_f64();
                        let dtype = module
                            .as_ref()
                            .and_then(|mod_| mod_.measurements.get(s.id))
                            .map(|m| m.datatype.clone())
                            .unwrap_or_else(|| "ULONG".into());
                        let le = module.as_ref().map(|m| m.little_endian).unwrap_or(true);
                        let v = decode_value(&s.data, &dtype, le);
                        g.values.insert(s.id, v);
                        rec.write(s.id, t, v, &mut g);
                        let max = g.max_samples;
                        let series = g.samples.entry(s.id).or_default();
                        series.push([t, v]);
                        if series.len() > max {
                            series.drain(0..series.len() - max);
                        }
                    }
                }
            }
        } else {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// The open MDF recording and the measurement id -> channel group map.
#[derive(Default)]
struct Recorder {
    writer: Option<mdf::MdfWriter>,
    index: HashMap<usize, usize>,
    /// Plot time of the first recorded sample; MDF time is relative to it.
    t_start: Option<f64>,
}

impl Recorder {
    fn start(
        &mut self,
        pattern: &str,
        module: &Module,
        selected: &[usize],
        shared: &Mutex<Shared>,
    ) {
        self.stop(shared);
        let now = chrono::Local::now();
        let file = mdf::expand_filename(pattern, &now);
        let signals: Vec<mdf::MdfSignal> = selected
            .iter()
            .filter_map(|i| module.measurements.get(*i))
            .map(|m| mdf::MdfSignal {
                name: m.name.clone(),
                unit: m.unit.clone(),
            })
            .collect();
        let start_ns = now.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
        let tz_min = (now.offset().local_minus_utc() / 60) as i16;
        let mut g = shared.lock().unwrap();
        match mdf::MdfWriter::create(std::path::Path::new(&file), &signals, start_ns, tz_min) {
            Ok(w) => {
                self.writer = Some(w);
                self.index = selected.iter().enumerate().map(|(k, i)| (*i, k)).collect();
                self.t_start = None;
                g.log(format!("recording to {file}"));
                g.recording = Some(file);
            }
            Err(e) => g.log(format!("record {file}: {e}")),
        }
    }

    fn write(&mut self, id: usize, t: f64, v: f64, g: &mut Shared) {
        let (Some(w), Some(k)) = (self.writer.as_mut(), self.index.get(&id)) else {
            return;
        };
        let t0 = *self.t_start.get_or_insert(t);
        if let Err(e) = w.write(*k, t - t0, v) {
            g.log(format!("record: {e}"));
            self.writer = None;
            g.recording = None;
        }
    }

    fn stop(&mut self, shared: &Mutex<Shared>) {
        let Some(w) = self.writer.take() else { return };
        let mut g = shared.lock().unwrap();
        let file = g.recording.take().unwrap_or_default();
        match w.finish() {
            Ok(n) => g.log(format!("recorded {n} samples to {file}")),
            Err(e) => g.log(format!("record {file}: {e}")),
        }
    }
}

fn start_daq(
    m: &mut XcpMaster,
    module: &Module,
    selected: &[usize],
) -> Result<(DaqPlan, Vec<String>), String> {
    let info = m.get_daq_info().map_err(|e| e.to_string())?;
    let mut signals = Vec::new();
    for id in selected {
        let meas: &Measurement = module.measurements.get(*id).ok_or("measurement missing")?;
        let event = module
            .events
            .iter()
            .find(|e| e.name == meas.event)
            .map(|e| e.channel)
            .unwrap_or(0);
        signals.push(DaqSignal {
            id: *id,
            addr: meas.address as u32,
            ext: 0,
            size: meas.length.max(datatype_size(&meas.datatype)),
            event,
            prescaler: 1,
        });
    }
    let mut plan = DaqPlan::build(
        &signals,
        &info,
        m.info.max_dto as usize,
        !module.little_endian,
    )
    .map_err(|e| e.to_string())?;
    plan.start(m).map_err(|e| e.to_string())?;
    let lines = plan
        .lists
        .iter()
        .enumerate()
        .map(|(i, l)| {
            format!(
                "list {i} event {} odts {} pid {}",
                l.event,
                l.odts.len(),
                l.first_pid
            )
        })
        .collect();
    Ok((plan, lines))
}

fn encode_value(text: &str, datatype: &str, little: bool) -> Result<Vec<u8>, String> {
    let v: f64 = text
        .trim()
        .parse()
        .map_err(|_| format!("not a number: {text}"))?;
    let mut bytes = match datatype {
        "SBYTE" => vec![v as i8 as u8],
        "UBYTE" => vec![v as u8],
        "SWORD" => (v as i16).to_le_bytes().to_vec(),
        "UWORD" => (v as u16).to_le_bytes().to_vec(),
        "SLONG" => (v as i32).to_le_bytes().to_vec(),
        "ULONG" => (v as u32).to_le_bytes().to_vec(),
        "FLOAT32_IEEE" => (v as f32).to_le_bytes().to_vec(),
        "FLOAT64_IEEE" => v.to_le_bytes().to_vec(),
        _ => vec![v as u8],
    };
    if !little {
        bytes.reverse();
    }
    Ok(bytes)
}

fn decode_value(data: &[u8], datatype: &str, little: bool) -> f64 {
    let mut b = data.to_vec();
    if !little {
        b.reverse();
    }
    match datatype {
        "SBYTE" => *b.first().unwrap_or(&0) as i8 as f64,
        "UBYTE" => *b.first().unwrap_or(&0) as f64,
        "SWORD" => i16::from_le_bytes([*b.first().unwrap_or(&0), *b.get(1).unwrap_or(&0)]) as f64,
        "UWORD" => u16::from_le_bytes([*b.first().unwrap_or(&0), *b.get(1).unwrap_or(&0)]) as f64,
        "SLONG" => i32::from_le_bytes(pad4(&b)) as f64,
        "FLOAT32_IEEE" => f32::from_le_bytes(pad4(&b)) as f64,
        "FLOAT64_IEEE" => f64::from_le_bytes(pad8(&b)),
        _ => u32::from_le_bytes(pad4(&b)) as f64,
    }
}

fn pad4(b: &[u8]) -> [u8; 4] {
    let mut a = [0u8; 4];
    for (i, v) in b.iter().take(4).enumerate() {
        a[i] = *v;
    }
    a
}
fn pad8(b: &[u8]) -> [u8; 8] {
    let mut a = [0u8; 8];
    for (i, v) in b.iter().take(8).enumerate() {
        a[i] = *v;
    }
    a
}
