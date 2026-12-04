//! Background jobs. Each job runs on its own thread and reports through a channel;
//! the UI drains the channel every frame.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender, channel};

use crate::manager::{ModPhase, Report, Step};
use crate::providers::Release;
use crate::registry::ModEntry;
use crate::selfupdate::AppRelease;

pub enum Event {
    Log(String),
    Progress(u64, Option<f32>),
    /// Detailed progress of a job that installs or updates mods.
    Step(u64, Step),
    Catalog(Vec<ModEntry>, Vec<String>),
    Release(String, Result<Release, String>),
    AppUpdate(Option<AppRelease>),
    /// Presentation images of a mod page were downloaded (page url, local files).
    Media(String, Result<Vec<std::path::PathBuf>, String>),
    /// Name / author / description of a source being added (source key, info).
    SourceInfo(String, Result<crate::providers::info::SourceInfo, String>),
    /// Info fetched at startup for a user source that had none (source key, info).
    SourceInfoFill(String, crate::providers::info::SourceInfo),
    /// Result of the background check of the sources.
    SourceChecks(std::collections::BTreeMap<String, crate::sourcecheck::Check>),
    /// The game impact check finished: number of affected paks.
    Impact(usize),
    /// Index of the base game assets, for comparisons.
    BaseAssets(Result<std::sync::Arc<crate::baseassets::BaseAssets>, String>),
    /// The app must close (self-update started).
    Exit,
    Done(u64, Result<Option<String>, String>),
}

#[derive(Clone)]
pub struct Emitter {
    tx: Sender<Event>,
    ctx: egui::Context,
    pub id: u64,
}

impl Emitter {
    pub fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        self.ctx.request_repaint();
    }
    pub fn log(&self, s: String) {
        self.send(Event::Log(s));
    }
    pub fn progress(&self, p: Option<f32>) {
        self.send(Event::Progress(self.id, p));
    }
    pub fn step(&self, s: Step) {
        self.send(Event::Step(self.id, s));
    }
    /// Report the end of the work on a mod, passing its result through.
    pub fn finish<T>(&self, key: &str, r: anyhow::Result<T>) -> anyhow::Result<T> {
        let phase = match &r {
            Ok(_) => ModPhase::Done,
            Err(e) => ModPhase::Failed(format!("{e:#}")),
        };
        self.step(Step::Mod(key.to_string(), phase));
        r
    }
    /// Run `f` with a [`Report`] bound to this emitter.
    pub fn with_report<R>(&self, f: impl FnOnce(&Report) -> R) -> R {
        let log = |s: String| self.log(s);
        let progress = |p: Option<f32>| self.progress(p);
        let step = |s: Step| self.step(s);
        f(&Report {
            log: &log,
            progress: &progress,
            step: &step,
        })
    }
}

pub struct Job {
    pub label: String,
    pub progress: Option<f32>,
}

pub struct Worker {
    tx: Sender<Event>,
    pub rx: Receiver<Event>,
    ctx: egui::Context,
    next: u64,
    pub jobs: BTreeMap<u64, Job>,
}

impl Worker {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        Self {
            tx,
            rx,
            ctx,
            next: 1,
            jobs: BTreeMap::new(),
        }
    }

    pub fn busy(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// Spawn a job. `f` returns an optional success message.
    pub fn spawn(
        &mut self,
        label: impl Into<String>,
        f: impl FnOnce(&Emitter) -> anyhow::Result<Option<String>> + Send + 'static,
    ) {
        let id = self.next;
        self.next += 1;
        self.jobs.insert(
            id,
            Job {
                label: label.into(),
                progress: None,
            },
        );
        let em = Emitter {
            tx: self.tx.clone(),
            ctx: self.ctx.clone(),
            id,
        };
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&em)));
            let r = match r {
                Ok(Ok(msg)) => Ok(msg),
                Ok(Err(e)) => Err(format!("{e:#}")),
                Err(_) => Err("internal error (panic)".to_string()),
            };
            em.send(Event::Done(id, r));
        });
    }
}
