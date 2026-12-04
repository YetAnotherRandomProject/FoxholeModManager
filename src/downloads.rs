//! Downloads panel: the mods being installed or updated, those waiting their turn,
//! and the progress of each of their files (and of the variants those files belong to).

use egui::{Align, Color32, Layout, RichText, Sense, vec2};
use std::collections::HashMap;
use std::time::Instant;

use crate::i18n::{self, Lang, t, tf};
use crate::manager::{FileInfo, FilePhase, ModPhase, Step};
use crate::theme::{self, Icon};

#[derive(Default)]
pub struct Downloads {
    /// One batch per job, oldest first.
    pub batches: Vec<Batch>,
    pub open: bool,
    /// Rows the user opened or closed by hand (job, mod key).
    expanded: HashMap<(u64, String), bool>,
}

pub struct Batch {
    pub job: u64,
    pub label: String,
    pub started: chrono::DateTime<chrono::Local>,
    pub finished: bool,
    pub mods: Vec<ModTask>,
}

pub struct ModTask {
    pub key: String,
    pub name: String,
    pub version: Option<String>,
    pub phase: Phase,
    pub files: Vec<FileTask>,
    started: Option<Instant>,
    took: Option<std::time::Duration>,
}

#[derive(Clone, PartialEq)]
pub enum Phase {
    Queued,
    Fetching,
    Downloading,
    Installing,
    Done,
    Failed(String),
}

impl Phase {
    fn active(&self) -> bool {
        matches!(self, Phase::Fetching | Phase::Downloading | Phase::Installing)
    }
    fn ended(&self) -> bool {
        matches!(self, Phase::Done | Phase::Failed(_))
    }
}

pub struct FileTask {
    pub info: FileInfo,
    pub done: u64,
    pub total: Option<u64>,
    pub state: FileState,
    pub retries: u32,
    /// Bytes per second, smoothed.
    speed: f64,
    sample: Option<(Instant, u64)>,
}

#[derive(Clone, PartialEq)]
pub enum FileState {
    Waiting,
    Downloading,
    Retry { attempt: u32, of: u32, error: String },
    Extracting,
    Done { kept: usize, found: usize },
    Failed(String),
}

impl FileTask {
    fn total(&self) -> Option<u64> {
        self.total.or(self.info.size)
    }
    fn fraction(&self) -> f32 {
        match self.state {
            FileState::Extracting | FileState::Done { .. } => 1.0,
            _ => self
                .total()
                .map(|t| (self.done as f64 / t.max(1) as f64).min(1.0) as f32)
                .unwrap_or(0.0),
        }
    }
    fn finished(&self) -> bool {
        matches!(self.state, FileState::Done { .. })
    }
    fn running(&self) -> bool {
        matches!(self.state, FileState::Downloading | FileState::Retry { .. } | FileState::Extracting)
    }
}

impl ModTask {
    fn new(key: String, name: String) -> Self {
        Self {
            key,
            name,
            version: None,
            phase: Phase::Queued,
            files: vec![],
            started: None,
            took: None,
        }
    }
    /// Progress of the mod in 0..=1 (by bytes when the sizes are known).
    fn fraction(&self) -> f32 {
        match self.phase {
            Phase::Done | Phase::Installing => return 1.0,
            Phase::Queued | Phase::Fetching => return 0.0,
            _ => {}
        }
        if self.files.is_empty() {
            return 0.0;
        }
        if self.files.iter().all(|f| f.total().is_some()) {
            let total: u64 = self.files.iter().filter_map(|f| f.total()).sum();
            let done: f64 = self
                .files
                .iter()
                .map(|f| f.fraction() as f64 * f.total().unwrap_or(0) as f64)
                .sum();
            (done / total.max(1) as f64) as f32
        } else {
            self.files.iter().map(|f| f.fraction()).sum::<f32>() / self.files.len() as f32
        }
    }
    fn speed(&self) -> f64 {
        self.files
            .iter()
            .filter(|f| f.state == FileState::Downloading)
            .map(|f| f.speed)
            .sum()
    }
    fn bytes(&self) -> (u64, Option<u64>) {
        let done = self
            .files
            .iter()
            .map(|f| if f.fraction() >= 1.0 { f.total().unwrap_or(f.done) } else { f.done })
            .sum();
        let total = self.files.iter().map(|f| f.total()).sum::<Option<u64>>();
        (done, total)
    }
}

impl Downloads {
    pub fn active(&self) -> bool {
        self.batches.iter().any(|b| !b.finished)
    }

    /// Apply a step reported by job `job` (labelled `label`).
    pub fn apply(&mut self, job: u64, label: &str, step: Step) {
        let batch = match self.batches.iter().position(|b| b.job == job) {
            Some(i) => &mut self.batches[i],
            None => {
                self.open = true;
                self.batches.push(Batch {
                    job,
                    label: label.to_string(),
                    started: chrono::Local::now(),
                    finished: false,
                    mods: vec![],
                });
                self.batches.last_mut().expect("batch")
            }
        };
        let find = |b: &mut Batch, key: &str| -> usize {
            match b.mods.iter().position(|m| m.key == key) {
                Some(i) => i,
                None => {
                    b.mods.push(ModTask::new(key.to_string(), key.to_string()));
                    b.mods.len() - 1
                }
            }
        };
        match step {
            Step::Queue(list) => {
                for (key, name) in list {
                    let i = find(batch, &key);
                    batch.mods[i].name = name;
                }
            }
            Step::Mod(key, phase) => {
                let i = find(batch, &key);
                let m = &mut batch.mods[i];
                if m.started.is_none() {
                    m.started = Some(Instant::now());
                }
                m.phase = match phase {
                    ModPhase::Fetching => Phase::Fetching,
                    ModPhase::Downloading => Phase::Downloading,
                    ModPhase::Installing => Phase::Installing,
                    ModPhase::Done => Phase::Done,
                    ModPhase::Failed(e) => Phase::Failed(e),
                };
                if m.phase.ended() {
                    m.took = m.started.map(|s| s.elapsed());
                    for f in &mut m.files {
                        if f.running() || f.state == FileState::Waiting {
                            f.state = match &m.phase {
                                Phase::Done => FileState::Done { kept: 0, found: 0 },
                                _ => FileState::Waiting,
                            };
                        }
                    }
                }
            }
            Step::Files(key, version, files) => {
                let i = find(batch, &key);
                let m = &mut batch.mods[i];
                m.version = Some(version);
                if m.started.is_none() {
                    m.started = Some(Instant::now());
                }
                m.files = files
                    .into_iter()
                    .map(|info| FileTask {
                        info,
                        done: 0,
                        total: None,
                        state: FileState::Waiting,
                        retries: 0,
                        speed: 0.0,
                        sample: None,
                    })
                    .collect();
            }
            Step::File(key, idx, phase) => {
                let i = find(batch, &key);
                let Some(f) = batch.mods[i].files.get_mut(idx) else { return };
                match phase {
                    FilePhase::Bytes(done, total) => {
                        let now = Instant::now();
                        match f.sample {
                            Some((at, before)) if done >= before => {
                                let dt = now.duration_since(at).as_secs_f64();
                                if dt > 0.05 {
                                    let v = (done - before) as f64 / dt;
                                    f.speed = if f.speed == 0.0 { v } else { f.speed * 0.7 + v * 0.3 };
                                    f.sample = Some((now, done));
                                }
                            }
                            _ => f.sample = Some((now, done)),
                        }
                        f.done = done;
                        f.total = total.or(f.total);
                        f.state = FileState::Downloading;
                    }
                    FilePhase::Retry { attempt, of, error } => {
                        f.retries += 1;
                        f.speed = 0.0;
                        f.sample = None;
                        f.state = FileState::Retry { attempt, of, error };
                    }
                    FilePhase::Extracting => f.state = FileState::Extracting,
                    FilePhase::Done { kept, found } => f.state = FileState::Done { kept, found },
                    FilePhase::Failed(e) => f.state = FileState::Failed(e),
                }
            }
        }
    }

    /// The job ended: whatever it did not get to is marked as failed.
    pub fn finish_job(&mut self, job: u64, error: Option<&str>) {
        let Some(b) = self.batches.iter_mut().find(|b| b.job == job) else { return };
        b.finished = true;
        for m in &mut b.mods {
            if !m.phase.ended() {
                m.phase = Phase::Failed(error.map(first_line).unwrap_or_else(|| t("dl.interrupted")));
                m.took = m.started.map(|s| s.elapsed());
            }
        }
    }

    fn counts(&self) -> (usize, usize, usize, usize) {
        let mods = self.batches.iter().flat_map(|b| &b.mods);
        let (mut active, mut queued, mut done, mut failed) = (0, 0, 0, 0);
        for m in mods {
            match m.phase {
                Phase::Queued => queued += 1,
                Phase::Done => done += 1,
                Phase::Failed(_) => failed += 1,
                _ => active += 1,
            }
        }
        (active, queued, done, failed)
    }

    /// Progress of the unfinished batches, in 0..=1.
    pub fn overall(&self) -> Option<f32> {
        let mods: Vec<&ModTask> = self.batches.iter().filter(|b| !b.finished).flat_map(|b| &b.mods).collect();
        if mods.is_empty() {
            return None;
        }
        let sum: f32 = mods.iter().map(|m| if m.phase.ended() { 1.0 } else { m.fraction() }).sum();
        Some(sum / mods.len() as f32)
    }

    /// One line for the status bar, while something downloads.
    pub fn status_line(&self) -> Option<String> {
        if !self.active() {
            return None;
        }
        let mods: Vec<&ModTask> = self.batches.iter().filter(|b| !b.finished).flat_map(|b| &b.mods).collect();
        let ended = mods.iter().filter(|m| m.phase.ended()).count();
        let mut s = tf("dl.status", &[("done", &ended), ("n", &mods.len())]);
        let speed: f64 = mods.iter().map(|m| m.speed()).sum();
        if speed > 0.0 {
            s.push_str(&format!("  ·  {}/s", size(speed as u64)));
        }
        Some(s)
    }

    /// Show the panel. Returns the keys of failed mods the user wants to try again.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Vec<String> {
        let mut retry = vec![];
        let (active, queued, done, failed) = self.counts();
        ui.horizontal(|ui| {
            ui.label(theme::semibold(t("dl.title").to_uppercase(), 12.5).color(theme::TEXT).extra_letter_spacing(0.8));
            ui.add_space(10.0);
            let mut chip = |n: usize, key: &str, color: Color32| {
                if n > 0 {
                    theme::chip(ui, &tf(key, &[("n", &n)]), color);
                }
            };
            chip(active, "dl.count_active", theme::ACCENT);
            chip(queued, "dl.count_queued", theme::TEXT_WEAK);
            chip(done, "dl.count_done", theme::OK);
            chip(failed, "dl.count_failed", theme::ERROR);
            if let Some(p) = self.overall() {
                ui.add_space(8.0);
                ui.add(egui::ProgressBar::new(p).desired_width(220.0).show_percentage());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::icon_button(ui, Icon::Close, &t("dl.hide")).clicked() {
                    self.open = false;
                }
                if self.batches.iter().any(|b| b.finished) && ui.button(t("dl.clear")).clicked() {
                    let gone: Vec<u64> = self.batches.iter().filter(|b| b.finished).map(|b| b.job).collect();
                    self.batches.retain(|b| !b.finished);
                    self.expanded.retain(|(j, _), _| !gone.contains(j));
                }
            });
        });
        ui.add_space(4.0);
        if self.batches.is_empty() {
            ui.label(theme::weak(t("dl.empty")));
            return retry;
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            // newest first
            for b in self.batches.iter().rev() {
                ui.horizontal(|ui| {
                    ui.label(theme::weak(format!("{}  ·  {}", b.started.format("%H:%M"), b.label)).small());
                });
                let mut queue_pos = 0;
                for m in &b.mods {
                    if m.phase == Phase::Queued {
                        queue_pos += 1;
                    }
                    let id = (b.job, m.key.clone());
                    let default_open = m.phase.active() || matches!(m.phase, Phase::Failed(_)) && !m.files.is_empty();
                    let open = self.expanded.get(&id).copied().unwrap_or(default_open);
                    let (toggled, again) = mod_row(ui, m, open, queue_pos);
                    if toggled {
                        self.expanded.insert(id, !open);
                    }
                    if again {
                        retry.push(m.key.clone());
                    }
                    if open && !m.files.is_empty() {
                        files_ui(ui, b.job, m);
                    }
                }
                ui.add_space(6.0);
            }
        });
        retry
    }
}

/// Header row of a mod. Returns (expand toggled, retry clicked).
fn mod_row(ui: &mut egui::Ui, m: &ModTask, open: bool, queue_pos: usize) -> (bool, bool) {
    let mut toggled = false;
    let mut again = false;
    let (color, status) = phase_look(&m.phase);
    egui::Frame::new()
        .fill(theme::SURFACE_HI)
        .corner_radius(2)
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let chevron = if open { Icon::ChevronDown } else { Icon::ChevronRight };
                if m.files.is_empty() {
                    ui.add_space(20.0);
                } else {
                    let (rect, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
                    let c = if resp.hovered() { theme::TEXT } else { theme::TEXT_WEAK };
                    theme::paint_icon(ui, rect.shrink(5.0), chevron, c);
                    toggled = resp.clicked();
                }
                // status dot
                let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.0, color);
                let name = ui.add(
                    egui::Label::new(theme::semibold(&m.name, 14.0).color(theme::TEXT))
                        .truncate()
                        .sense(Sense::click()),
                );
                if name.clicked() && !m.files.is_empty() {
                    toggled = true;
                }
                if let Some(v) = &m.version {
                    ui.label(theme::weak(v).small());
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    match &m.phase {
                        Phase::Queued => {
                            ui.label(theme::weak(tf("dl.queued_pos", &[("n", &queue_pos)])));
                        }
                        Phase::Fetching | Phase::Installing => {
                            ui.label(RichText::new(status).color(color));
                            ui.spinner();
                        }
                        Phase::Downloading => {
                            let (done, total) = m.bytes();
                            let mut text = match total {
                                Some(t) => format!("{} / {}", size(done), size(t)),
                                None => size(done),
                            };
                            let speed = m.speed();
                            if speed > 0.0 {
                                text.push_str(&format!("  ·  {}/s", size(speed as u64)));
                                if let Some(t) = total {
                                    let left = t.saturating_sub(done) as f64 / speed;
                                    text.push_str(&format!("  ·  {}", tf("dl.left", &[("time", &duration(left))])));
                                }
                            }
                            let current = m.files.iter().filter(|f| f.finished()).count() + 1;
                            if m.files.len() > 1 {
                                text.push_str(&format!(
                                    "  ·  {}",
                                    tf("dl.file_n", &[("i", &current.min(m.files.len())), ("n", &m.files.len())])
                                ));
                            }
                            ui.add(
                                egui::ProgressBar::new(m.fraction())
                                    .desired_width(ui.available_width().clamp(120.0, 520.0))
                                    .fill(theme::ACCENT)
                                    .text(RichText::new(text).color(theme::TEXT).small()),
                            );
                        }
                        Phase::Done => {
                            let took = m.took.map(|d| duration(d.as_secs_f64())).unwrap_or_default();
                            ui.label(RichText::new(tf("dl.done_in", &[("time", &took)])).color(color));
                        }
                        Phase::Failed(e) => {
                            if theme::tinted(ui, &t("dl.retry"), theme::ACCENT).clicked() {
                                again = true;
                            }
                            ui.add(
                                egui::Label::new(RichText::new(first_line(e)).color(color))
                                    .truncate(),
                            )
                            .on_hover_text(e);
                        }
                    }
                });
            });
        });
    ui.add_space(2.0);
    (toggled, again)
}

/// Variants summary and one line per file of a mod.
fn files_ui(ui: &mut egui::Ui, job: u64, m: &ModTask) {
    ui.indent((job, &m.key), |ui| {
        // progress of each chosen variant (files done / files)
        let mut variants: Vec<(&str, usize, usize, bool)> = vec![];
        for f in &m.files {
            for v in &f.info.variants {
                let i = match variants.iter().position(|(n, ..)| *n == v.as_str()) {
                    Some(i) => i,
                    None => {
                        variants.push((v.as_str(), 0, 0, false));
                        variants.len() - 1
                    }
                };
                variants[i].2 += 1;
                if f.finished() {
                    variants[i].1 += 1;
                }
                if f.running() {
                    variants[i].3 = true;
                }
            }
        }
        if !variants.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::weak(t("dl.variants")).small());
                for (name, done, n, running) in &variants {
                    let color = if done == n {
                        theme::OK
                    } else if *running {
                        theme::ACCENT
                    } else {
                        theme::TEXT_WEAK
                    };
                    theme::chip(ui, &format!("{name}  {done}/{n}"), color);
                }
            });
        }
        egui::Grid::new(("dl-files", job, &m.key))
            .num_columns(3)
            .spacing(vec2(10.0, 3.0))
            .striped(false)
            .show(ui, |ui| {
                for f in &m.files {
                    file_row(ui, f);
                    ui.end_row();
                }
            });
    });
    ui.add_space(4.0);
}

fn file_row(ui: &mut egui::Ui, f: &FileTask) {
    let (color, text) = match &f.state {
        FileState::Waiting => (theme::TEXT_WEAK, t("dl.file_waiting")),
        FileState::Downloading => {
            let mut s = match f.total() {
                Some(t) => format!("{} / {}", size(f.done), size(t)),
                None => size(f.done),
            };
            if f.speed > 0.0 {
                s.push_str(&format!("  ·  {}/s", size(f.speed as u64)));
            }
            if f.retries > 0 {
                s.push_str(&format!("  ·  {}", tf("dl.retries", &[("n", &f.retries)])));
            }
            (theme::ACCENT, s)
        }
        FileState::Retry { attempt, of, .. } => {
            (theme::WARN, tf("dl.file_retry", &[("attempt", attempt), ("of", of)]))
        }
        FileState::Extracting => (theme::INFO, t("dl.file_extracting")),
        FileState::Done { kept, found } if *found == 0 => (theme::OK, t("dl.file_done_plain")),
        FileState::Done { kept, found } if kept < found => (
            theme::OK,
            tf("dl.file_done_filtered", &[("kept", kept), ("found", found)]),
        ),
        FileState::Done { kept, .. } => (theme::OK, tf("dl.file_done", &[("n", kept)])),
        FileState::Failed(_) => (theme::ERROR, t("dl.file_failed")),
    };

    // name + variant chips
    ui.horizontal(|ui| {
        ui.set_max_width(420.0);
        ui.add(egui::Label::new(RichText::new(&f.info.name).color(theme::TEXT).small()).truncate())
            .on_hover_text(&f.info.name);
        for v in &f.info.variants {
            theme::chip(ui, v, theme::INFO);
        }
    });

    let bar = egui::ProgressBar::new(f.fraction())
        .desired_width(200.0)
        .desired_height(8.0)
        .fill(color);
    let bar = if matches!(f.state, FileState::Extracting) { bar.animate(true) } else { bar };
    ui.add(bar);

    let label = ui.label(RichText::new(text).color(color).small());
    match &f.state {
        FileState::Retry { error, .. } | FileState::Failed(error) => {
            label.on_hover_text(error);
        }
        _ => {}
    }
}

fn phase_look(p: &Phase) -> (Color32, String) {
    match p {
        Phase::Queued => (theme::TEXT_WEAK, t("dl.queued")),
        Phase::Fetching => (theme::INFO, t("dl.fetching")),
        Phase::Downloading => (theme::ACCENT, t("dl.downloading")),
        Phase::Installing => (theme::INFO, t("dl.installing")),
        Phase::Done => (theme::OK, t("dl.done")),
        Phase::Failed(_) => (theme::ERROR, t("dl.failed")),
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or_default().to_string()
}

/// Human-readable size.
pub fn size(b: u64) -> String {
    let (v, unit) = if b >= 1 << 30 {
        (b as f64 / (1u64 << 30) as f64, "dl.unit_gb")
    } else if b >= 1 << 20 {
        (b as f64 / (1u64 << 20) as f64, "dl.unit_mb")
    } else {
        (b as f64 / 1024.0, "dl.unit_kb")
    };
    let n = if v >= 100.0 { format!("{v:.0}") } else { format!("{v:.1}") };
    let n = if i18n::lang() == Lang::Fr { n.replace('.', ",") } else { n };
    format!("{n} {}", t(unit))
}

fn duration(secs: f64) -> String {
    let s = secs.round().max(0.0) as u64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {:02} s", s / 60, s % 60)
    } else {
        format!("{} h {:02} min", s / 3600, (s % 3600) / 60)
    }
}
