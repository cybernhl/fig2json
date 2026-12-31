//! fig2json desktop UI (pure Rust, egui/eframe).
//!
//! Operation console only: pick a `.fig` file (or an existing index
//! bundle directory), choose platforms/options, run unpack + emit on a
//! worker thread, and show the report. All conversion logic lives in the
//! `fig2json` core crate shared with the CLI.

use eframe::egui;
use fig2json::emit::{emit, EmitOptions, Platform};
use fig2json::unpack::unpack;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

enum JobMsg {
    Log(String),
    Done(Result<String, String>),
}

struct App {
    input: String,
    output: String,
    platforms: [bool; 6],
    scale: f64,
    rem_base: f64,
    exclude_candidates: bool,
    running: bool,
    log: Vec<String>,
    result: Option<String>,
    rx: Option<Receiver<JobMsg>>,
}

impl Default for App {
    fn default() -> Self {
        App {
            input: String::new(),
            output: String::new(),
            platforms: [true; 6],
            scale: 1.0,
            rem_base: 16.0,
            exclude_candidates: false,
            running: false,
            log: Vec::new(),
            result: None,
            rx: None,
        }
    }
}

impl App {
    fn start(&mut self) {
        let input = PathBuf::from(self.input.trim());
        let output = PathBuf::from(self.output.trim());
        if self.input.trim().is_empty() || self.output.trim().is_empty() {
            self.log.push("請先選輸入（.fig 或索引包目錄）與輸出目錄".into());
            return;
        }
        let platforms: Vec<Platform> = Platform::all()
            .into_iter()
            .zip(self.platforms)
            .filter(|(_, on)| *on)
            .map(|(p, _)| p)
            .collect();
        if platforms.is_empty() {
            self.log.push("至少勾一個平台".into());
            return;
        }
        let opts = EmitOptions {
            platforms,
            scale: self.scale,
            rem_base: self.rem_base,
            exclude_candidates: self.exclude_candidates,
        };
        let (tx, rx): (Sender<JobMsg>, Receiver<JobMsg>) = channel();
        self.rx = Some(rx);
        self.running = true;
        self.result = None;
        self.log.clear();
        std::thread::spawn(move || {
            let run = |tx: &Sender<JobMsg>| -> anyhow::Result<String> {
                let bundle = if input.is_dir() {
                    let _ = tx.send(JobMsg::Log(format!(
                        "輸入是目錄，當索引包掛載：{}",
                        input.display()
                    )));
                    input.clone()
                } else {
                    let bundle = output.join("bundle");
                    let _ = tx.send(JobMsg::Log(format!(
                        "拆包 {} → {}",
                        input.display(),
                        bundle.display()
                    )));
                    let r = unpack(&input, &bundle)?;
                    let _ = tx.send(JobMsg::Log(format!(
                        "拆包完成：fig v{}，節點 {}，blobs {}，圖片 {}（{} bytes），文字節點 {}，visible=false {}",
                        r.fig_version, r.nodes, r.blobs, r.images, r.image_bytes,
                        r.text_nodes, r.visible_false
                    )));
                    bundle
                };
                let _ = tx.send(JobMsg::Log("產生平台 emitter JSON…".into()));
                let e = emit(&bundle, &output, &opts)?;
                let mut s = format!(
                    "完成：節點 {} → {}（排除 {}），tokens {}\n",
                    e.nodes_in, e.nodes_out, e.excluded, e.tokens
                );
                for (name, path, bytes) in &e.files {
                    s.push_str(&format!(
                        "  {}  {:.2} MB  {}\n",
                        name,
                        *bytes as f64 / 1_048_576.0,
                        path.display()
                    ));
                }
                Ok(s)
            };
            let _ = tx.send(JobMsg::Done(run(&tx).map_err(|e| format!("{e:#}"))));
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    JobMsg::Log(l) => self.log.push(l),
                    JobMsg::Done(Ok(s)) => {
                        self.running = false;
                        self.result = Some(s);
                    }
                    JobMsg::Done(Err(e)) => {
                        self.running = false;
                        self.log.push(format!("失敗：{e}"));
                    }
                }
            }
            if self.running {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
    }
}

fn open_dir(path: &str) {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(target_os = "windows")]
    let cmd = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let cmd = "xdg-open";
    let _ = std::process::Command::new(cmd).arg(path).spawn();
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        // Drag & drop: .fig file or bundle directory.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if let Some(p) = dropped.into_iter().next() {
            self.input = p.display().to_string();
            if self.output.is_empty() {
                if let Some(parent) = p.parent() {
                    self.output = parent.join("fig2json-out").display().to_string();
                }
            }
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("fig2json");
            ui.label("把 .fig 拆成索引包，再產生各平台 emitter JSON 給 MCP 掛載。拖放檔案也可以。");
            ui.separator();

            ui.horizontal(|ui| {
                ui.label("輸入");
                ui.text_edit_singleline(&mut self.input);
                if ui.button("選 .fig…").clicked() {
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter("Figma", &["fig"])
                        .pick_file()
                    {
                        self.input = p.display().to_string();
                    }
                }
                if ui.button("選索引包目錄…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.input = p.display().to_string();
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("輸出");
                ui.text_edit_singleline(&mut self.output);
                if ui.button("選目錄…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.output = p.display().to_string();
                    }
                }
                if ui.button("開啟輸出目錄").clicked() && !self.output.is_empty() {
                    open_dir(&self.output);
                }
            });

            ui.separator();
            ui.label("平台");
            ui.horizontal_wrapped(|ui| {
                for (i, p) in Platform::all().into_iter().enumerate() {
                    ui.checkbox(&mut self.platforms[i], p.name());
                }
            });
            ui.horizontal(|ui| {
                ui.label("scale");
                ui.add(egui::DragValue::new(&mut self.scale).speed(0.05).range(0.05..=8.0));
                ui.label("rem-base");
                ui.add(egui::DragValue::new(&mut self.rem_base).speed(0.5).range(1.0..=64.0));
                ui.checkbox(&mut self.exclude_candidates, "排除廢棄候選子樹");
            });

            ui.separator();
            if ui
                .add_enabled(!self.running, egui::Button::new(if self.running {
                    "執行中…"
                } else {
                    "拆包 + 產生平台 JSON"
                }))
                .clicked()
            {
                self.start();
            }
            if self.running {
                ui.spinner();
            }

            if let Some(r) = &self.result {
                ui.separator();
                ui.label(r);
            }
            if !self.log.is_empty() {
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        for l in &self.log {
                            ui.label(l);
                        }
                    });
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    // CLI escape hatch: `fig2json-ui <in.fig|bundle> <outdir>` runs headless,
    // same pipeline as the GUI button (useful for scripts/CI smoke tests).
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 {
        let input = PathBuf::from(&args[1]);
        let output = PathBuf::from(&args[2]);
        let bundle = if input.is_dir() {
            input
        } else {
            let b = output.join("bundle");
            let r = unpack(&input, &b).expect("unpack");
            println!("unpacked {} nodes", r.nodes);
            b
        };
        let e = emit(&bundle, &output, &EmitOptions::default()).expect("emit");
        println!("emitted {} nodes, {} files", e.nodes_out, e.files.len());
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([760.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "fig2json",
        options,
        Box::new(|_cc| Ok(Box::new(App::default()))),
    )
}
