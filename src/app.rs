//! egui user interface.

use egui::{Align, Color32, CornerRadius, Layout, RichText, Sense, Stroke, StrokeKind, UiBuilder, pos2, vec2};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use crate::config::{Paths, Settings, load_json, save_json};
use crate::game::{self, GameInstall};
use crate::i18n::{self, Lang, t, tf};
use crate::manager::{self, AckTarget, Conflict, Ctx, InstallRequest, Shared, lock};
use crate::providers::Release;
use crate::registry::{self, ModEntry, SourceRef};
use crate::selfupdate::{self, AppRelease};
use crate::state::{Impact, InstalledMod, State};
use crate::theme::{self, Icon};
use crate::worker::{Emitter, Event, Worker};

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Mods,
    Browse,
    Settings,
}

#[derive(PartialEq, Clone, Copy)]
enum BrowseFilter {
    All,
    Installed,
    NotInstalled,
}

struct InstallDialog {
    entry: ModEntry,
    release: Option<Result<Release, String>>,
    files: HashSet<String>,
    variants: HashSet<String>,
    /// Re-selecting the variants of an installed mod.
    reselect: bool,
    /// Installed mod (an imported local one) that this install replaces.
    replaces: Option<String>,
}

struct LinkDialog {
    key: String,
    mod_name: String,
    paks: Vec<String>,
    search: String,
    input: String,
    error: Option<String>,
}

/// Selected item of the "My mods" tab.
#[derive(Clone, PartialEq)]
enum Sel {
    Mod(String),
    Manual(String),
}

/// Payload of a mod row being dragged.
struct DragMod(String);

enum Media {
    Loading,
    Ready(Vec<PathBuf>),
    Failed(String),
}

struct AddSourceDialog {
    input: String,
    name: String,
    author: String,
    error: Option<String>,
}

enum Action {
    OpenInstall(ModEntry, bool),
    /// Install from a source, replacing an installed (imported) mod.
    OpenLinkInstall(ModEntry, String),
    OpenLink(String),
    Import(Vec<String>),
    DoInstall,
    Update(String),
    UpdateAll,
    Uninstall(String),
    ToggleMod(String, bool),
    /// Enable / disable several mods and manual paks at once.
    SetEnabled(Vec<String>, Vec<String>, bool),
    UpdateMany(Vec<String>),
    UninstallMany(Vec<String>),
    ManualDeleteMany(Vec<String>),
    TogglePak(String, usize, bool),
    /// Move a mod just above (true) or below (false) another one.
    Reorder(String, String, bool),
    Ack(AckTarget),
    ManualToggle(String, bool),
    ManualDelete(String),
    OpenUrl(String),
    OpenPath(PathBuf),
    CheckUpdates,
    RefreshCatalog,
    Rescan,
    AddSource(ModEntry, bool),
    RemoveSource(String),
    CheckAppUpdate,
    ApplyAppUpdate,
    SetGameDir(PathBuf),
    DetectGame,
    Confirm(String, Box<Action>),
    SaveSettings,
}

pub struct App {
    paths: Paths,
    settings: Settings,
    shared: Shared,
    game: Option<GameInstall>,
    game_error: Option<String>,
    client: reqwest::blocking::Client,
    catalog: Vec<ModEntry>,
    catalog_warnings: Vec<String>,
    worker: Worker,
    logs: Vec<(String, String, bool)>,
    show_log: bool,
    tab: Tab,
    search: String,
    filter: BrowseFilter,
    install: Option<InstallDialog>,
    add_source: Option<AddSourceDialog>,
    link: Option<LinkDialog>,
    confirm: Option<(String, Action)>,
    app_update: Option<AppRelease>,
    /// Selected rows of "My mods" (several with Ctrl / Shift + click).
    mods_sel: Vec<Sel>,
    sel_anchor: Option<Sel>,
    /// Rows currently shown in "My mods", in display order (for Shift + click).
    visible_order: Vec<Sel>,
    browse_sel: Option<String>,
    mods_search: String,
    /// Identity of the item shown in the detail panel, to reset its view state.
    detail_id: String,
    asset_filter: String,
    gallery_idx: usize,
    lightbox: Option<PathBuf>,
    media: HashMap<String, Media>,
    show_itch_key: bool,
    new_registry: String,
    game_dir_text: String,
    impact_affected: usize,
    actions: Vec<Action>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, paths: Paths) -> Self {
        let mut settings: Settings = load_json(&paths.settings_file());
        i18n::set_lang(settings.lang);
        let state: State = load_json(&paths.state_file());

        let (game, game_error) = match settings.game_dir.clone() {
            Some(d) => match game::validate_dir(&d) {
                Ok(g) => (Some(g), None),
                Err(e) => (None, Some(format!("{e:#}"))),
            },
            None => match game::detect() {
                Ok(g) => {
                    settings.game_dir = Some(g.root.clone());
                    let _ = save_json(&paths.settings_file(), &settings);
                    (Some(g), None)
                }
                Err(e) => (None, Some(format!("{e:#}"))),
            },
        };

        theme::install(&cc.egui_ctx);
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let catalog = registry::cached(&paths, &registry_urls(&settings));
        let mut app = Self {
            game_dir_text: settings
                .game_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            paths,
            settings,
            shared: std::sync::Arc::new(std::sync::Mutex::new(state)),
            game,
            game_error,
            client: crate::http::client(),
            catalog,
            catalog_warnings: vec![],
            worker: Worker::new(cc.egui_ctx.clone()),
            logs: vec![],
            show_log: false,
            tab: Tab::Mods,
            search: String::new(),
            filter: BrowseFilter::All,
            install: None,
            add_source: None,
            link: None,
            confirm: None,
            app_update: None,
            mods_sel: vec![],
            sel_anchor: None,
            visible_order: vec![],
            browse_sel: None,
            mods_search: String::new(),
            detail_id: String::new(),
            asset_filter: String::new(),
            gallery_idx: 0,
            lightbox: None,
            media: HashMap::new(),
            show_itch_key: false,
            new_registry: String::new(),
            impact_affected: 0,
            actions: vec![],
        };
        app.startup_jobs();
        app
    }

    fn ctx(&self) -> Ctx {
        Ctx {
            paths: self.paths.clone(),
            settings: self.settings.clone(),
            game: self.game.clone(),
            client: self.client.clone(),
        }
    }

    fn startup_jobs(&mut self) {
        self.refresh_catalog();
        self.rescan();
        if self.settings.check_updates_on_start && self.game.is_some() {
            self.check_updates();
        }
        if self.settings.check_app_update {
            self.check_app_update(false);
        }
    }

    fn log(&mut self, msg: String, error: bool) {
        let time = chrono::Local::now().format("%H:%M:%S").to_string();
        if error {
            eprintln!("{msg}");
        }
        self.logs.push((time, msg, error));
        if self.logs.len() > 500 {
            self.logs.remove(0);
        }
    }

    fn all_entries(&self) -> Vec<ModEntry> {
        let st = lock(&self.shared);
        let mut v = self.catalog.clone();
        for u in &st.user_sources {
            if !v.iter().any(|e| e.key() == u.key()) {
                v.push(u.clone());
            }
        }
        v
    }

    // ------------------------------------------------------------ jobs

    fn refresh_catalog(&mut self) {
        let client = self.client.clone();
        let paths = self.paths.clone();
        let urls = registry_urls(&self.settings);
        self.worker.spawn(t("job.refresh_sources"), move |em| {
            let (mods, warnings) = registry::fetch_all(&client, &paths, &urls);
            em.send(Event::Catalog(mods, warnings));
            Ok(None)
        });
    }

    fn rescan(&mut self) {
        if self.game.is_none() {
            return;
        }
        let ctx = self.ctx();
        let shared = self.shared.clone();
        self.worker.spawn(t("job.check_game"), move |em| {
            let n = manager::check_game_impact(&ctx, &shared)?;
            em.send(Event::Impact(n));
            Ok(None)
        });
    }

    fn check_updates(&mut self) {
        let keys: Vec<String> = lock(&self.shared).mods.iter().map(|m| m.key.clone()).collect();
        if keys.is_empty() {
            return;
        }
        let ctx = self.ctx();
        let shared = self.shared.clone();
        let catalog = self.all_entries();
        self.worker.spawn(t("job.check_updates"), move |em| {
            let n = em.with_report(|rep| manager::check_updates(&ctx, &shared, &keys, &catalog, rep));
            Ok(Some(if n == 0 {
                t("msg.no_updates")
            } else {
                tf("msg.updates_found", &[("n", &n)])
            }))
        });
    }

    fn check_app_update(&mut self, verbose: bool) {
        let client = self.client.clone();
        self.worker.spawn(t("job.check_app_update"), move |em| {
            let r = selfupdate::check(&client)?;
            let msg = match (&r, verbose) {
                (None, true) => Some(t("msg.app_up_to_date")),
                _ => None,
            };
            em.send(Event::AppUpdate(r));
            Ok(msg)
        });
    }

    fn fetch_release(&mut self, entry: ModEntry) {
        let ctx = self.ctx();
        self.worker.spawn(tf("job.fetching", &[("name", &entry.name)]), move |em| {
            let key = entry.key();
            let r = manager::fetch_release(&ctx, &entry).map_err(|e| format!("{e:#}"));
            em.send(Event::Release(key, r));
            Ok(None)
        });
    }

    fn spawn_op(
        &mut self,
        label: String,
        f: impl FnOnce(&Ctx, &Shared, &Emitter) -> anyhow::Result<Option<String>> + Send + 'static,
    ) {
        let ctx = self.ctx();
        let shared = self.shared.clone();
        self.worker.spawn(label, move |em| f(&ctx, &shared, em));
    }

    fn set_game(&mut self, g: Result<GameInstall, String>) {
        match g {
            Ok(g) => {
                self.game_dir_text = g.root.display().to_string();
                self.settings.game_dir = Some(g.root.clone());
                self.game = Some(g);
                self.game_error = None;
                self.save_settings();
                self.rescan();
            }
            Err(e) => {
                self.game_error = Some(e.clone());
                self.log(e, true);
            }
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = save_json(&self.paths.settings_file(), &self.settings) {
            self.log(format!("{e:#}"), true);
        }
    }

    fn save_state(&mut self) {
        let r = save_json(&self.paths.state_file(), &*lock(&self.shared));
        if let Err(e) = r {
            self.log(format!("{e:#}"), true);
        }
    }

    // ------------------------------------------------------------ events & actions

    fn drain_events(&mut self) {
        while let Ok(ev) = self.worker.rx.try_recv() {
            match ev {
                Event::Log(s) => self.log(s, false),
                Event::Progress(id, p) => {
                    if let Some(j) = self.worker.jobs.get_mut(&id) {
                        j.progress = p;
                    }
                }
                Event::Catalog(mods, warnings) => {
                    for w in &warnings {
                        self.log(tf("msg.source_list_error", &[("error", w)]), true);
                    }
                    self.catalog = mods;
                    self.catalog_warnings = warnings;
                }
                Event::Release(key, r) => {
                    if let Some(d) = &mut self.install
                        && d.entry.key() == key {
                            if let Ok(rel) = &r {
                                preselect(d, rel, &lock(&self.shared));
                            }
                            d.release = Some(r);
                        }
                }
                Event::AppUpdate(r) => self.app_update = r,
                Event::Media(page, r) => {
                    let m = match r {
                        Ok(files) => Media::Ready(files),
                        Err(e) => Media::Failed(e),
                    };
                    self.media.insert(page, m);
                }
                Event::Impact(n) => self.impact_affected = n,
                Event::Exit => std::process::exit(0),
                Event::Done(id, r) => {
                    let label = self.worker.jobs.remove(&id).map(|j| j.label).unwrap_or_default();
                    match r {
                        Ok(Some(msg)) => self.log(msg, false),
                        Ok(None) => {}
                        Err(e) => self.log(format!("{label}: {e}"), true),
                    }
                }
            }
        }
    }

    fn handle(&mut self, a: Action) {
        match a {
            Action::OpenInstall(entry, reselect) => {
                self.install = Some(InstallDialog {
                    entry: entry.clone(),
                    release: None,
                    files: HashSet::new(),
                    variants: HashSet::new(),
                    reselect,
                    replaces: None,
                });
                self.fetch_release(entry);
            }
            Action::OpenLinkInstall(entry, replaces) => {
                self.install = Some(InstallDialog {
                    entry: entry.clone(),
                    release: None,
                    files: HashSet::new(),
                    variants: HashSet::new(),
                    reselect: false,
                    replaces: Some(replaces),
                });
                self.fetch_release(entry);
            }
            Action::OpenLink(key) => {
                if let Some(m) = lock(&self.shared).get(&key) {
                    self.link = Some(LinkDialog {
                        key: key.clone(),
                        mod_name: m.name.clone(),
                        paks: m.paks.iter().map(|p| p.name.clone()).collect(),
                        search: String::new(),
                        input: String::new(),
                        error: None,
                    });
                }
            }
            Action::Import(names) => {
                let n = names.len();
                self.spawn_op(tf("job.importing", &[("n", &n)]), move |ctx, sh, _| {
                    let done = manager::import_manual(ctx, sh, &names)?;
                    Ok(Some(tf("msg.imported", &[("n", &done)])))
                });
            }
            Action::DoInstall => {
                let Some(d) = self.install.take() else { return };
                let Some(Ok(release)) = d.release else { return };
                let name = d.entry.name.clone();
                let mut files: Vec<String> = d.files.into_iter().collect();
                if !d.entry.variants.is_empty() {
                    files = release
                        .files
                        .iter()
                        .filter(|f| {
                            d.entry.variants.iter().any(|v| {
                                d.variants.contains(&v.id)
                                    && crate::variants::variant_files(v, &release.files).iter().any(|x| x.id == f.id)
                            })
                        })
                        .map(|f| f.id.clone())
                        .collect();
                }
                let req = InstallRequest {
                    entry: d.entry,
                    release,
                    files,
                    variants: d.variants.into_iter().collect(),
                    replaces: d.replaces,
                };
                self.spawn_op(tf("job.installing", &[("name", &name)]), move |ctx, sh, em| {
                    em.with_report(|rep| manager::install(ctx, sh, req, rep))?;
                    Ok(Some(tf("msg.installed", &[("name", &name)])))
                });
                self.tab = Tab::Mods;
            }
            Action::Update(key) => {
                let catalog = self.all_entries();
                let name = lock(&self.shared).get(&key).map(|m| m.name.clone()).unwrap_or_default();
                self.spawn_op(tf("job.updating", &[("name", &name)]), move |ctx, sh, em| {
                    em.with_report(|rep| manager::update(ctx, sh, &key, &catalog, rep))?;
                    Ok(Some(tf("msg.updated", &[("name", &name)])))
                });
            }
            Action::UpdateAll => {
                let keys: Vec<String> = lock(&self.shared)
                    .mods
                    .iter()
                    .filter(|m| m.update.is_some())
                    .map(|m| m.key.clone())
                    .collect();
                self.handle(Action::UpdateMany(keys));
            }
            Action::UpdateMany(keys) => {
                let catalog = self.all_entries();
                self.spawn_op(t("job.update_all"), move |ctx, sh, em| {
                    let mut errors = vec![];
                    for k in &keys {
                        if let Err(e) = em.with_report(|rep| manager::update(ctx, sh, k, &catalog, rep)) {
                            errors.push(format!("{e:#}"));
                        }
                    }
                    if errors.is_empty() {
                        Ok(Some(t("msg.all_updated")))
                    } else {
                        anyhow::bail!(errors.join("\n"))
                    }
                });
            }
            Action::Uninstall(key) => {
                self.spawn_op(t("job.uninstalling"), move |ctx, sh, _| {
                    manager::uninstall(ctx, sh, &key)?;
                    Ok(None)
                });
            }
            Action::SetEnabled(mods, manual, on) => self.spawn_op(t("job.applying"), move |ctx, sh, _| {
                manager::apply(ctx, sh, |st| {
                    for m in st.mods.iter_mut().filter(|m| mods.contains(&m.key)) {
                        m.enabled = on;
                    }
                })?;
                for name in &manual {
                    manager::set_manual_enabled(ctx, sh, name, on)?;
                }
                Ok(None)
            }),
            Action::UninstallMany(keys) => {
                self.mods_sel.clear();
                self.spawn_op(t("job.uninstalling"), move |ctx, sh, _| {
                    for k in &keys {
                        manager::uninstall(ctx, sh, k)?;
                    }
                    Ok(None)
                });
            }
            Action::ManualDeleteMany(names) => {
                self.mods_sel.clear();
                self.spawn_op(t("job.applying"), move |ctx, sh, _| {
                    for n in &names {
                        manager::delete_manual(ctx, sh, n)?;
                    }
                    Ok(Some(tf("msg.deleted", &[("name", &names.join(", "))])))
                });
            }
            Action::ToggleMod(key, on) => self.spawn_op(t("job.applying"), move |ctx, sh, _| {
                manager::apply(ctx, sh, |st| {
                    if let Some(m) = st.get_mut(&key) {
                        m.enabled = on;
                    }
                })?;
                Ok(None)
            }),
            Action::TogglePak(key, i, on) => self.spawn_op(t("job.applying"), move |ctx, sh, _| {
                manager::apply(ctx, sh, |st| {
                    if let Some(p) = st.get_mut(&key).and_then(|m| m.paks.get_mut(i)) {
                        p.enabled = on;
                    }
                    if let Some(m) = st.get_mut(&key) {
                        m.attention = None;
                    }
                })?;
                Ok(None)
            }),
            Action::Reorder(key, target, above) => {
                // Reorder right away so the list does not jump back while files are renamed.
                let reorder = move |st: &mut State| {
                    if key == target {
                        return;
                    }
                    let Some(i) = st.mods.iter().position(|m| m.key == key) else { return };
                    let m = st.mods.remove(i);
                    match st.mods.iter().position(|m| m.key == target) {
                        Some(j) => st.mods.insert(if above { j } else { j + 1 }, m),
                        None => st.mods.insert(i, m),
                    }
                };
                reorder(&mut lock(&self.shared));
                self.spawn_op(t("job.applying"), move |ctx, sh, _| {
                    manager::apply(ctx, sh, |_| {})?;
                    Ok(None)
                });
            }
            Action::Ack(target) => self.spawn_op(t("job.applying"), move |ctx, sh, em| {
                manager::acknowledge(ctx, sh, target)?;
                let n = manager::check_game_impact(ctx, sh)?;
                em.send(Event::Impact(n));
                Ok(None)
            }),
            Action::ManualToggle(name, on) => self.spawn_op(t("job.applying"), move |ctx, sh, _| {
                manager::set_manual_enabled(ctx, sh, &name, on)?;
                Ok(None)
            }),
            Action::ManualDelete(name) => self.spawn_op(t("job.applying"), move |ctx, sh, _| {
                manager::delete_manual(ctx, sh, &name)?;
                Ok(Some(tf("msg.deleted", &[("name", &name)])))
            }),
            Action::OpenUrl(u) => {
                if let Err(e) = open::that(&u) {
                    self.log(format!("{u}: {e}"), true);
                }
            }
            Action::OpenPath(p) => {
                let _ = std::fs::create_dir_all(&p);
                if let Err(e) = open::that(&p) {
                    self.log(format!("{}: {e}", p.display()), true);
                }
            }
            Action::CheckUpdates => self.check_updates(),
            Action::RefreshCatalog => self.refresh_catalog(),
            Action::Rescan => self.rescan(),
            Action::AddSource(entry, install_now) => {
                {
                    let mut st = lock(&self.shared);
                    st.user_sources.retain(|e| e.key() != entry.key());
                    st.user_sources.push(entry.clone());
                }
                self.save_state();
                self.log(tf("msg.source_added", &[("name", &entry.name)]), false);
                if install_now {
                    self.handle(Action::OpenInstall(entry, false));
                }
            }
            Action::RemoveSource(key) => {
                lock(&self.shared).user_sources.retain(|e| e.key() != key);
                self.save_state();
            }
            Action::CheckAppUpdate => self.check_app_update(true),
            Action::ApplyAppUpdate => {
                let Some(rel) = self.app_update.clone() else { return };
                let client = self.client.clone();
                self.worker.spawn(t("job.app_update"), move |em| {
                    let progress = |d: u64, total: Option<u64>| {
                        em.progress(total.map(|t| d as f32 / t.max(1) as f32));
                    };
                    selfupdate::apply(&client, &rel, &progress)?;
                    em.send(Event::Exit);
                    Ok(None)
                });
            }
            Action::SetGameDir(p) => {
                let r = game::validate_dir(&p).map_err(|e| format!("{e:#}"));
                self.set_game(r);
            }
            Action::DetectGame => {
                let r = game::detect().map_err(|e| format!("{e:#}"));
                self.set_game(r);
            }
            Action::Confirm(text, action) => self.confirm = Some((text, *action)),
            Action::SaveSettings => self.save_settings(),
        }
    }

    // ------------------------------------------------------------ UI

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.label(theme::display("FOXHOLE MOD MANAGER", 18.0).color(theme::TEXT));
            ui.label(theme::weak(format!("v{}", env!("CARGO_PKG_VERSION"))).small());
            ui.add_space(18.0);
            let n_mods = lock(&self.shared).mods.len();
            for (tab, label) in [
                (Tab::Mods, format!("{} ({n_mods})", t("tab.mods"))),
                (Tab::Browse, t("tab.browse")),
                (Tab::Settings, t("tab.settings")),
            ] {
                if theme::tab(ui, self.tab == tab, &label).clicked() {
                    self.tab = tab;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(self.game.is_some(), egui::Button::new(t("btn.check_updates")))
                    .clicked()
                {
                    self.actions.push(Action::CheckUpdates);
                }
                if self.worker.busy() {
                    ui.spinner();
                }
            });
        });
    }

    fn banners(&mut self, ui: &mut egui::Ui) {
        if let Some(rel) = &self.app_update {
            theme::banner(ui, theme::INFO, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let label = ui.label(theme::semibold(tf("banner.app_update", &[("version", &rel.version)]), 14.5));
                    if !rel.notes.trim().is_empty() {
                        label.on_hover_text(&rel.notes);
                    }
                    if rel.asset_url.is_some() && theme::primary(ui, &t("btn.update_app")).clicked() {
                        self.actions.push(Action::ApplyAppUpdate);
                    }
                    if ui.link(t("btn.release_notes")).clicked() {
                        self.actions.push(Action::OpenUrl(rel.page.clone()));
                    }
                });
            });
            ui.add_space(6.0);
        }
        if self.game.is_none() {
            theme::banner(ui, theme::WARN, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(t("banner.no_game"));
                    if ui.button(t("btn.set_game_dir")).clicked() {
                        self.tab = Tab::Settings;
                    }
                });
            });
            ui.add_space(6.0);
        }
        if self.impact_affected > 0 {
            theme::banner(ui, theme::WARN, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(tf("banner.game_updated", &[("n", &self.impact_affected)]));
                    if self.tab != Tab::Mods && ui.button(t("btn.review")).clicked() {
                        self.tab = Tab::Mods;
                    }
                });
            });
            ui.add_space(6.0);
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some((_, job)) = self.worker.jobs.iter().next() {
                ui.spinner();
                ui.label(&job.label);
                if let Some(p) = job.progress {
                    ui.add(egui::ProgressBar::new(p).desired_width(200.0).show_percentage());
                }
                if self.worker.jobs.len() > 1 {
                    ui.label(theme::weak(format!("+{}", self.worker.jobs.len() - 1)));
                }
            } else if let Some((time, msg, err)) = self.logs.last() {
                let color = if *err { theme::ERROR } else { theme::TEXT_WEAK };
                ui.label(RichText::new(format!("{time}  {}", first_line(msg))).color(color));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.toggle_value(&mut self.show_log, t("btn.log"));
            });
        });
        if self.show_log {
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for (time, msg, err) in &self.logs {
                        let color = if *err { theme::ERROR } else { theme::TEXT };
                        ui.label(RichText::new(format!("{time}  {msg}")).color(color).monospace());
                    }
                });
        }
    }

    // ------------------------------------------------------------ "My mods" list

    fn mods_tab(&mut self, ui: &mut egui::Ui) {
        let st = lock(&self.shared).clone();
        let conflicts = manager::conflicts(&st);
        let n_updates = st.mods.iter().filter(|m| m.update.is_some()).count();

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.mods_search)
                    .hint_text(t("mods.search"))
                    .desired_width(280.0),
            );
            if !self.mods_search.is_empty() && theme::icon_button(ui, Icon::Close, "").clicked() {
                self.mods_search.clear();
            }
            if n_updates > 0 && theme::primary(ui, &tf("btn.update_all", &[("n", &n_updates)])).clicked() {
                self.actions.push(Action::UpdateAll);
            }
            if ui.button(t("btn.add_mod")).clicked() {
                self.tab = Tab::Browse;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::icon_button(ui, Icon::Refresh, &t("btn.rescan")).clicked() {
                    self.actions.push(Action::Rescan);
                }
                if let Some(g) = &self.game
                    && theme::icon_button(ui, Icon::Folder, &t("btn.open_paks")).clicked()
                {
                    self.actions.push(Action::OpenPath(g.paks_dir()));
                }
            });
        });
        ui.label(theme::weak(t("hint.load_order")).small());
        ui.add_space(2.0);

        let q = self.mods_search.trim().to_lowercase();
        let matches = |name: &str, paks: &[(&str, &Impact)]| -> bool {
            q.is_empty()
                || name.to_lowercase().contains(&q)
                || paks.iter().any(|(n, imp)| {
                    n.to_lowercase().contains(&q) || imp.assets.keys().any(|a| a.to_lowercase().contains(&q))
                })
        };
        let shown_mods: Vec<&InstalledMod> = st
            .mods
            .iter()
            .filter(|m| matches(&m.name, &m.paks.iter().map(|p| (p.name.as_str(), &p.impact)).collect::<Vec<_>>()))
            .collect();
        let shown_manual: Vec<(&String, &crate::state::ManualPak)> = st
            .manual
            .iter()
            .filter(|(n, mp)| matches(n, &[(n.as_str(), &mp.impact)]))
            .collect();
        self.visible_order = shown_mods
            .iter()
            .map(|m| Sel::Mod(m.key.clone()))
            .chain(shown_manual.iter().map(|(n, _)| Sel::Manual((*n).clone())))
            .collect();
        if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::A)) && ui.memory(|m| m.focused().is_none()) {
            self.mods_sel = self.visible_order.clone();
        }

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if st.mods.is_empty() && st.manual.is_empty() {
                ui.add_space(20.0);
                ui.label(theme::weak(t("mods.empty")));
            }
            let dragging = egui::DragAndDrop::payload::<DragMod>(ui.ctx());
            let mut shown = 0;
            for m in &shown_mods {
                let i = st.mods.iter().position(|x| x.key == m.key).unwrap_or(0);
                shown += 1;
                self.mod_row(ui, i, m, &st, &conflicts, dragging.as_deref());
            }
            if let Some(d) = &dragging {
                drag_feedback(ui, st.get(&d.0).map(|m| m.name.as_str()).unwrap_or_default());
            }

            let manual = shown_manual;
            if !manual.is_empty() {
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.label(theme::display(t("mods.manual_title"), 17.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .button(tf("btn.import_all", &[("n", &st.manual.len())]))
                            .on_hover_text(t("hint.import"))
                            .clicked()
                        {
                            self.actions.push(Action::Confirm(
                                tf("confirm.import_all", &[("n", &st.manual.len())]),
                                Box::new(Action::Import(st.manual.keys().cloned().collect())),
                            ));
                        }
                        if st.manual.values().any(|m| !m.impact.changed.is_empty())
                            && ui.button(t("btn.mark_all_ok")).clicked()
                        {
                            self.actions.push(Action::Ack(AckTarget::All));
                        }
                    });
                });
                ui.label(theme::weak(t("mods.manual_hint")).small());
                for (name, mp) in manual {
                    shown += 1;
                    self.manual_row(ui, name, mp, &conflicts);
                }
            }
            if shown == 0 && !q.is_empty() {
                ui.add_space(20.0);
                ui.label(theme::weak(t("mods.no_match")));
            }
            ui.add_space(8.0);
        });
    }

    fn mod_row(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        m: &InstalledMod,
        st: &State,
        conflicts: &BTreeMap<String, Vec<Conflict>>,
        dragging: Option<&DragMod>,
    ) {
        let selected = self.mods_sel.contains(&Sel::Mod(m.key.clone()));
        let (rect, resp) = ui.allocate_exact_size(
            vec2(ui.available_width(), theme::ROW_HEIGHT),
            Sense::click_and_drag(),
        );
        resp.dnd_set_drag_payload(DragMod(m.key.clone()));
        let being_dragged = dragging.is_some_and(|d| d.0 == m.key);
        row_background(ui, rect, selected, resp.hovered(), being_dragged);

        // drop target: insertion line above or below this row
        if let Some(p) = resp.dnd_hover_payload::<DragMod>()
            && p.0 != m.key
            && let Some(pos) = ui.ctx().pointer_interact_pos()
        {
            let above = pos.y < rect.center().y;
            let y = if above { rect.top() - 3.0 } else { rect.bottom() + 3.0 };
            ui.painter().line_segment(
                [pos2(rect.left(), y), pos2(rect.right(), y)],
                Stroke::new(3.0, theme::ACCENT),
            );
        }
        if let Some(p) = resp.dnd_release_payload::<DragMod>()
            && p.0 != m.key
            && let Some(pos) = ui.ctx().pointer_interact_pos()
        {
            self.actions.push(Action::Reorder(p.0.clone(), m.key.clone(), pos.y < rect.center().y));
        }
        if resp.clicked() {
            self.click_select(Sel::Mod(m.key.clone()), click_modifiers(ui));
        }

        let affected = m.paks.iter().filter(|p| !p.impact.changed.is_empty()).count();
        let n_conflicts = mod_conflicts(m, conflicts, st).len();
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(rect.shrink2(vec2(10.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        let ui = &mut child;
        let grip = egui::Rect::from_center_size(pos2(rect.left() + 14.0, rect.center().y), vec2(8.0, 14.0));
        theme::paint_icon(ui, grip, Icon::Grip, if resp.hovered() { theme::TEXT } else { theme::BORDER });
        ui.add_space(16.0);
        if theme::toggle(ui, m.enabled, &t("hint.enable")).clicked() {
            self.actions.push(Action::ToggleMod(m.key.clone(), !m.enabled));
        }
        ui.label(theme::weak(format!("{:>2}", index + 1)).monospace().size(12.0));
        let name_color = if m.enabled { theme::TEXT } else { theme::TEXT_WEAK };
        ui.add(egui::Label::new(theme::semibold(&m.name, 15.0).color(name_color)).selectable(false).truncate());
        if !m.version.is_empty() && !matches!(m.source, SourceRef::Local { .. }) {
            ui.add(egui::Label::new(theme::weak(&m.version).small()).selectable(false));
        }
        if m.paks.len() > 1 {
            let on: Vec<String> = m.paks.iter().filter(|p| p.enabled).map(|p| pak_title(&p.name)).collect();
            let all: Vec<String> = m.paks.iter().map(|p| pak_title(&p.name)).collect();
            theme::chip(ui, &tf("detail.mods_enabled", &[("n", &on.len()), ("total", &m.paks.len())]), theme::TEXT_WEAK)
                .on_hover_text(all.join("\n"));
            let mut text = on.iter().take(4).cloned().collect::<Vec<_>>().join(" · ");
            if on.len() > 4 {
                text.push_str(&format!(" · +{}", on.len() - 4));
            }
            ui.add(egui::Label::new(theme::weak(text).small()).selectable(false));
        }
        if let Some(u) = &m.update {
            theme::chip(ui, &tf("badge.update", &[("version", &u.version)]), theme::INFO);
        }
        if m.attention.is_some() {
            theme::chip(ui, &t("badge.attention"), theme::WARN);
        }
        if affected > 0 {
            theme::chip(ui, &t("badge.game_changed"), theme::WARN).on_hover_text(t("hint.game_changed"));
        }
        if n_conflicts > 0 && theme::chip(ui, &tf("conflict.count", &[("n", &n_conflicts)]), theme::WARN).clicked() {
            self.select_one(Sel::Mod(m.key.clone()));
        }
        if is_imported(m, &self.paths)
            && theme::chip(ui, &t("badge.no_source"), theme::TEXT_WEAK)
                .on_hover_text(t("hint.link_source"))
                .clicked()
        {
            self.actions.push(Action::OpenLink(m.key.clone()));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if m.update.is_some() && ui.button(t("btn.update")).clicked() {
                self.actions.push(Action::Update(m.key.clone()));
            }
        });
        resp.on_hover_text_at_pointer(t("hint.drag"));
        ui.add_space(0.0);
    }

    fn manual_row(
        &mut self,
        ui: &mut egui::Ui,
        name: &str,
        mp: &crate::state::ManualPak,
        conflicts: &BTreeMap<String, Vec<Conflict>>,
    ) {
        let selected = self.mods_sel.contains(&Sel::Manual(name.to_string()));
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), theme::ROW_HEIGHT), Sense::click());
        row_background(ui, rect, selected, resp.hovered(), false);
        if resp.clicked() {
            self.click_select(Sel::Manual(name.to_string()), click_modifiers(ui));
        }
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(rect.shrink2(vec2(10.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        let ui = &mut child;
        ui.add_space(16.0);
        if theme::toggle(ui, !mp.parked, &t("hint.enable")).clicked() {
            self.actions.push(Action::ManualToggle(name.to_string(), mp.parked));
        }
        let color = if mp.parked { theme::TEXT_WEAK } else { theme::TEXT };
        ui.add(egui::Label::new(theme::semibold(name, 14.5).color(color)).selectable(false).truncate());
        if !mp.impact.changed.is_empty() {
            theme::chip(ui, &t("badge.game_changed"), theme::WARN);
        }
        let n = if mp.parked { 0 } else { conflicts.get(name).map_or(0, Vec::len) };
        if n > 0 {
            theme::chip(ui, &tf("conflict.count", &[("n", &n)]), theme::WARN);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button(t("btn.import")).on_hover_text(t("hint.import")).clicked() {
                self.actions.push(Action::Import(vec![name.to_string()]));
            }
        });
    }

    // ------------------------------------------------------------ detail panels

    fn select_one(&mut self, s: Sel) {
        self.mods_sel = vec![s.clone()];
        self.sel_anchor = Some(s);
    }

    /// Click on a row: plain = select (or unselect), Ctrl = add/remove, Shift = range.
    fn click_select(&mut self, s: Sel, mods: egui::Modifiers) {
        if mods.shift
            && let Some(anchor) = &self.sel_anchor
            && let (Some(a), Some(b)) = (
                self.visible_order.iter().position(|x| x == anchor),
                self.visible_order.iter().position(|x| *x == s),
            )
        {
            let (a, b) = (a.min(b), a.max(b));
            for x in &self.visible_order[a..=b] {
                if !self.mods_sel.contains(x) {
                    self.mods_sel.push(x.clone());
                }
            }
        } else if mods.command {
            if let Some(i) = self.mods_sel.iter().position(|x| *x == s) {
                self.mods_sel.remove(i);
            } else {
                self.mods_sel.push(s.clone());
            }
            self.sel_anchor = Some(s);
        } else if self.mods_sel.len() == 1 && self.mods_sel[0] == s {
            self.mods_sel.clear();
        } else {
            self.select_one(s);
        }
    }

    /// Actions on several selected mods.
    fn bulk_detail(&mut self, ui: &mut egui::Ui) {
        let st = lock(&self.shared).clone();
        let mods: Vec<&InstalledMod> = self
            .mods_sel
            .iter()
            .filter_map(|s| match s {
                Sel::Mod(k) => st.get(k),
                Sel::Manual(_) => None,
            })
            .collect();
        let manual: Vec<String> = self
            .mods_sel
            .iter()
            .filter_map(|s| match s {
                Sel::Manual(n) if st.manual.contains_key(n) => Some(n.clone()),
                _ => None,
            })
            .collect();
        let n = mods.len() + manual.len();
        if self.detail_header(ui, &tf("bulk.title", &[("n", &n)]), &t("bulk.hint")) {
            self.mods_sel.clear();
        }
        let mod_keys: Vec<String> = mods.iter().map(|m| m.key.clone()).collect();
        let updatable: Vec<String> = mods.iter().filter(|m| m.update.is_some()).map(|m| m.key.clone()).collect();
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("bulk.enable")).clicked() {
                self.actions.push(Action::SetEnabled(mod_keys.clone(), manual.clone(), true));
            }
            if ui.button(t("bulk.disable")).clicked() {
                self.actions.push(Action::SetEnabled(mod_keys.clone(), manual.clone(), false));
            }
            if !updatable.is_empty() && theme::primary(ui, &tf("btn.update_all", &[("n", &updatable.len())])).clicked() {
                self.actions.push(Action::UpdateMany(updatable.clone()));
            }
            if !manual.is_empty() && ui.button(tf("bulk.import", &[("n", &manual.len())])).clicked() {
                self.actions.push(Action::Import(manual.clone()));
            }
        });
        ui.horizontal_wrapped(|ui| {
            if !mods.is_empty() && theme::tinted(ui, &tf("bulk.uninstall", &[("n", &mods.len())]), theme::ERROR).clicked() {
                let names: Vec<&str> = mods.iter().map(|m| m.name.as_str()).collect();
                self.actions.push(Action::Confirm(
                    tf("confirm.uninstall_many", &[("n", &mods.len()), ("names", &names.join(", "))]),
                    Box::new(Action::UninstallMany(mod_keys.clone())),
                ));
            }
            if !manual.is_empty() && theme::tinted(ui, &tf("bulk.delete", &[("n", &manual.len())]), theme::ERROR).clicked() {
                self.actions.push(Action::Confirm(
                    tf("confirm.delete_many", &[("n", &manual.len()), ("names", &manual.join(", "))]),
                    Box::new(Action::ManualDeleteMany(manual.clone())),
                ));
            }
        });
        ui.horizontal(|ui| {
            if ui.small_button(t("bulk.select_all")).clicked() {
                self.mods_sel = self.visible_order.clone();
            }
            if ui.small_button(t("bulk.clear")).clicked() {
                self.mods_sel.clear();
            }
        });
        theme::section(ui, &t("bulk.selection"));
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for m in &mods {
                ui.horizontal(|ui| {
                    let color = if m.enabled { theme::TEXT } else { theme::TEXT_WEAK };
                    ui.label(theme::semibold(&m.name, 14.0).color(color));
                    if m.paks.len() > 1 {
                        ui.label(theme::weak(tf("detail.mods_in_source", &[("n", &m.paks.len())])).small());
                    }
                });
            }
            for n in &manual {
                ui.label(theme::weak(n));
            }
        });
    }

    /// Reset per-item view state when another item is shown.
    fn detail_for(&mut self, id: String) {
        if self.detail_id != id {
            self.detail_id = id;
            self.asset_filter.clear();
            self.gallery_idx = 0;
        }
    }

    fn mod_detail(&mut self, ui: &mut egui::Ui) {
        if self.mods_sel.len() > 1 {
            self.bulk_detail(ui);
            return;
        }
        let Some(sel) = self.mods_sel.first().cloned() else { return };
        let st = lock(&self.shared).clone();
        let conflicts = manager::conflicts(&st);
        match sel {
            Sel::Mod(key) => {
                let Some(m) = st.get(&key).cloned() else {
                    self.mods_sel.clear();
                    return;
                };
                self.detail_for(format!("mod:{key}"));
                self.mod_detail_body(ui, &m, &st, &conflicts);
            }
            Sel::Manual(name) => {
                let Some(mp) = st.manual.get(&name).cloned() else {
                    self.mods_sel.clear();
                    return;
                };
                self.detail_for(format!("manual:{name}"));
                self.manual_detail_body(ui, &name, &mp, &st, &conflicts);
            }
        }
    }

    fn detail_header(&mut self, ui: &mut egui::Ui, title: &str, subtitle: &str) -> bool {
        let mut close = false;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                close = theme::icon_button(ui, Icon::Close, &t("detail.close")).clicked();
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.add(egui::Label::new(theme::display(title, 22.0).color(theme::TEXT)).wrap());
                    if !subtitle.is_empty() {
                        ui.label(theme::weak(subtitle));
                    }
                });
            });
        });
        close
    }

    fn mod_detail_body(
        &mut self,
        ui: &mut egui::Ui,
        m: &InstalledMod,
        st: &State,
        conflicts: &BTreeMap<String, Vec<Conflict>>,
    ) {
        let entry = manager::entry_for(m, &self.all_entries());
        let mut sub = vec![];
        if !entry.author.is_empty() {
            sub.push(tf("browse.by", &[("author", &entry.author)]));
        }
        if !m.version.is_empty() {
            sub.push(m.version.clone());
        }
        sub.push(m.source.kind().to_string());
        if self.detail_header(ui, &m.name, &sub.join("  ·  ")) {
            self.mods_sel.clear();
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(u) = &m.update
                && theme::primary(ui, &format!("{} → {}", t("btn.update"), u.version)).clicked()
            {
                self.actions.push(Action::Update(m.key.clone()));
            }
            if matches!(m.source, SourceRef::Local { .. }) {
                if ui.button(t("btn.link_source")).on_hover_text(t("hint.link_source")).clicked() {
                    self.actions.push(Action::OpenLink(m.key.clone()));
                }
            } else if ui.button(t("btn.choose_variants")).clicked() {
                self.actions.push(Action::OpenInstall(entry.clone(), true));
            }
            if let Some(url) = m.source.page_url()
                && ui.button(t("btn.open_page")).clicked()
            {
                self.actions.push(Action::OpenUrl(url));
            }
            if theme::tinted(ui, &t("btn.uninstall"), theme::ERROR).clicked() {
                let key = if is_imported(m, &self.paths) { "confirm.uninstall_imported" } else { "confirm.uninstall" };
                self.actions.push(Action::Confirm(
                    tf(key, &[("name", &m.name)]),
                    Box::new(Action::Uninstall(m.key.clone())),
                ));
            }
        });
        ui.label(theme::weak(tf("mods.installed_at", &[("date", &m.installed_at)])).small());

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if let Some(a) = &m.attention {
                theme::banner(ui, theme::WARN, |ui| {
                    ui.label(a);
                    if ui.button(t("btn.choose_variants")).clicked() {
                        self.actions.push(Action::OpenInstall(entry.clone(), true));
                    }
                });
            }
            if m.paks.iter().any(|p| !p.impact.changed.is_empty()) {
                theme::banner(ui, theme::WARN, |ui| {
                    ui.label(t("hint.game_changed"));
                    if ui.button(t("btn.mark_ok")).on_hover_text(t("hint.mark_ok")).clicked() {
                        self.actions.push(Action::Ack(AckTarget::Mod(m.key.clone())));
                    }
                });
            }
            if let Some(u) = &m.update {
                theme::section(ui, &tf("badge.update", &[("version", &u.version)]));
                if !u.changed_files.is_empty() {
                    ui.label(tf("mods.changed_files", &[("files", &u.changed_files.join(", "))]));
                }
                if let Some(notes) = u.release.notes.as_ref().filter(|n| !n.trim().is_empty()) {
                    ui.collapsing(t("mods.release_notes"), |ui| ui.label(notes));
                }
            }
            if !entry.description.is_empty() {
                theme::section(ui, &t("detail.description"));
                ui.label(&entry.description);
            }
            if let SourceRef::Itch { url } = &m.source {
                self.gallery(ui, url);
            }
            let own: HashSet<String> = m.paks.iter().filter_map(|p| p.deployed.clone()).collect();
            let groups = mod_conflicts(m, conflicts, st);
            self.conflicts_section(ui, Some(&m.key), &groups, st);

            if m.paks.len() > 1 {
                theme::section(ui, &tf("detail.mods_in_source", &[("n", &m.paks.len())]));
            } else {
                theme::section(ui, &t("detail.files"));
            }
            self.asset_filter_box(ui);
            let multi_files = m.paks.iter().map(|x| &x.from_file).collect::<HashSet<_>>().len() > 1;
            for (j, p) in m.paks.iter().enumerate() {
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        if theme::toggle(ui, p.enabled, &t("hint.enable")).clicked() {
                            self.actions.push(Action::TogglePak(m.key.clone(), j, !p.enabled));
                        }
                        ui.vertical(|ui| {
                            ui.add(egui::Label::new(theme::semibold(pak_title(&p.name), 14.5)).wrap());
                            ui.add(egui::Label::new(theme::weak(&p.name).small()).wrap());
                        });
                    });
                    ui.horizontal_wrapped(|ui| {
                        if multi_files {
                            ui.label(theme::weak(tf("detail.from_file", &[("file", &p.from_file)])).small());
                        }
                        impact_label(ui, &p.impact);
                    });
                    let pak_conflicts = p.deployed.as_ref().and_then(|d| conflicts.get(d));
                    let notes = asset_notes(pak_conflicts, &own, st);
                    self.assets_view(ui, &format!("{}#{j}", m.key), &p.impact, &notes);
                });
            }
        });
    }

    fn manual_detail_body(
        &mut self,
        ui: &mut egui::Ui,
        name: &str,
        mp: &crate::state::ManualPak,
        st: &State,
        conflicts: &BTreeMap<String, Vec<Conflict>>,
    ) {
        if self.detail_header(ui, name, &t("mods.manual_title")) {
            self.mods_sel.clear();
        }
        ui.horizontal_wrapped(|ui| {
            if theme::primary(ui, &t("btn.import")).on_hover_text(t("hint.import")).clicked() {
                self.actions.push(Action::Import(vec![name.to_string()]));
            }
            if !mp.impact.changed.is_empty() && ui.button(t("btn.mark_ok")).clicked() {
                self.actions.push(Action::Ack(AckTarget::Manual(name.to_string())));
            }
            if theme::tinted(ui, &t("btn.delete"), theme::ERROR).clicked() {
                self.actions.push(Action::Confirm(
                    tf("confirm.delete_manual", &[("name", &name)]),
                    Box::new(Action::ManualDelete(name.to_string())),
                ));
            }
        });
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let list = if mp.parked { None } else { conflicts.get(name) };
            let groups = group_conflicts(list.into_iter().flatten(), &HashSet::from([name.to_string()]), st);
            self.conflicts_section(ui, None, &groups, st);
            theme::section(ui, &t("detail.files"));
            self.asset_filter_box(ui);
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                impact_label(ui, &mp.impact);
                let notes = asset_notes(list, &HashSet::from([name.to_string()]), st);
                self.assets_view(ui, name, &mp.impact, &notes);
            });
        });
    }

    fn conflicts_section(&mut self, ui: &mut egui::Ui, this: Option<&str>, groups: &[ConflictGroup], st: &State) {
        theme::section(ui, &format!("{} ({})", t("detail.conflicts"), groups.len()));
        if groups.is_empty() {
            ui.label(theme::weak(t("detail.no_conflicts")));
            return;
        }
        for g in groups {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    if g.wins {
                        theme::chip(ui, &t("conflict.wins_over"), theme::OK);
                    } else {
                        theme::chip(ui, &t("conflict.loses_to"), theme::WARN);
                    }
                    ui.add(egui::Label::new(theme::semibold(&g.name, 14.5)).truncate());
                });
                let n = g.assets.len();
                let text = if g.wins {
                    tf("conflict.wins_detail", &[("other", &g.name), ("n", &n)])
                } else {
                    tf("conflict.loses_detail", &[("other", &g.name), ("n", &n)])
                };
                ui.label(theme::weak(text));
                ui.horizontal_wrapped(|ui| {
                    match (this, &g.mod_key) {
                        (Some(me), Some(other)) => {
                            let pos = |k: &str| st.mods.iter().position(|m| m.key == k).map_or(0, |i| i + 1);
                            ui.label(theme::weak(format!("#{} / #{}", pos(me), pos(other))).small());
                            if g.wins {
                                if ui.button(tf("btn.place_below", &[("other", &g.name)])).clicked() {
                                    self.actions.push(Action::Reorder(me.to_string(), other.clone(), false));
                                }
                            } else if ui.button(tf("btn.place_above", &[("other", &g.name)])).clicked() {
                                self.actions.push(Action::Reorder(me.to_string(), other.clone(), true));
                            }
                            if ui.small_button(t("detail.show_mod")).clicked() {
                                self.select_one(Sel::Mod(other.clone()));
                            }
                        }
                        (_, None) => {
                            ui.label(theme::weak(tf("conflict.manual_hint", &[("other", &g.name)])).small());
                        }
                        (None, Some(other)) => {
                            ui.label(theme::weak(t("conflict.import_hint")).small());
                            if ui.small_button(t("detail.show_mod")).clicked() {
                                self.select_one(Sel::Mod(other.clone()));
                            }
                        }
                    }
                });
                egui::CollapsingHeader::new(t("conflict.show_assets"))
                    .id_salt(("conflict", &g.name))
                    .show(ui, |ui| {
                        for a in g.assets.iter().take(300) {
                            ui.label(RichText::new(a).monospace().size(12.0));
                        }
                        if g.assets.len() > 300 {
                            ui.label(theme::weak(tf("detail.assets_more", &[("n", &(g.assets.len() - 300))])));
                        }
                    });
            });
        }
    }

    fn asset_filter_box(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::TextEdit::singleline(&mut self.asset_filter)
                .hint_text(t("detail.filter_assets"))
                .desired_width(f32::INFINITY),
        );
    }

    /// Assets of a pak: folder tree, or a flat list when filtering.
    fn assets_view(&mut self, ui: &mut egui::Ui, id: &str, imp: &Impact, notes: &HashMap<String, (String, Color32)>) {
        let mut stems: Vec<String> = imp.assets.keys().map(|a| manager::asset_stem(a)).collect();
        stems.sort();
        stems.dedup();
        let changed: HashSet<String> = imp.changed.iter().map(|a| manager::asset_stem(a).to_lowercase()).collect();
        let note = |stem: &str| -> Option<(String, Color32)> {
            let k = stem.to_lowercase();
            if changed.contains(&k) {
                return Some((t("asset.game_changed"), theme::WARN));
            }
            notes.get(&k).cloned()
        };
        let q = self.asset_filter.trim().to_lowercase();
        if !q.is_empty() {
            let found: Vec<&String> = stems.iter().filter(|s| s.to_lowercase().contains(&q)).collect();
            ui.label(theme::weak(tf("detail.assets", &[("n", &found.len())])).small());
            for s in found.iter().take(400) {
                asset_line(ui, s, note(s));
            }
            return;
        }
        egui::CollapsingHeader::new(tf("detail.assets", &[("n", &stems.len())]))
            .id_salt(("assets", id))
            .default_open(stems.len() <= 12)
            .show(ui, |ui| {
                let tree = AssetNode::build(&stems);
                tree.show(ui, id, &note);
            });
    }

    // ------------------------------------------------------------ images

    fn request_media(&mut self, page: &str) {
        if self.media.contains_key(page) {
            return;
        }
        self.media.insert(page.to_string(), Media::Loading);
        let client = self.client.clone();
        let paths = self.paths.clone();
        let page = page.to_string();
        self.worker.spawn(t("job.media"), move |em| {
            let r = crate::media::fetch(&client, &paths, &page).map_err(|e| format!("{e:#}"));
            em.send(Event::Media(page, r));
            Ok(None)
        });
    }

    fn gallery(&mut self, ui: &mut egui::Ui, page: &str) {
        self.request_media(page);
        let files = match self.media.get(page) {
            Some(Media::Ready(f)) if !f.is_empty() => f.clone(),
            Some(Media::Ready(_)) => return,
            Some(Media::Failed(e)) => {
                theme::section(ui, &t("detail.images"));
                ui.label(theme::weak(t("detail.images_failed"))).on_hover_text(e);
                return;
            }
            _ => {
                theme::section(ui, &t("detail.images"));
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(theme::weak(t("detail.images_loading")));
                });
                return;
            }
        };
        theme::section(ui, &t("detail.images"));
        let idx = self.gallery_idx.min(files.len() - 1);
        let w = ui.available_width();
        let main = ui.add(
            egui::Image::new(file_uri(&files[idx]))
                .max_size(vec2(w, w * 0.62))
                .maintain_aspect_ratio(true)
                .corner_radius(CornerRadius::same(2))
                .sense(Sense::click()),
        );
        if main.on_hover_cursor(egui::CursorIcon::ZoomIn).clicked() {
            self.lightbox = Some(files[idx].clone());
        }
        if files.len() > 1 {
            egui::ScrollArea::horizontal().id_salt("thumbs").show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, f) in files.iter().enumerate() {
                        let r = ui.add(
                            egui::Image::new(file_uri(f))
                                .fit_to_exact_size(vec2(84.0, 52.0))
                                .corner_radius(CornerRadius::same(2))
                                .sense(Sense::click()),
                        );
                        let color = if i == idx { theme::ACCENT } else if r.hovered() { theme::TEXT_WEAK } else { theme::BORDER };
                        ui.painter().rect_stroke(r.rect, CornerRadius::same(2), Stroke::new(if i == idx { 2.0 } else { 1.0 }, color), StrokeKind::Outside);
                        if r.clicked() {
                            self.gallery_idx = i;
                        }
                    }
                });
            });
        }
    }

    fn lightbox_window(&mut self, ctx: &egui::Context) {
        let Some(path) = self.lightbox.clone() else { return };
        let screen = ctx.content_rect();
        let r = egui::Modal::new(egui::Id::unique("lightbox")).show(ctx, |ui| {
            let max = vec2(screen.width() * 0.88, screen.height() * 0.84);
            let img = ui.add(egui::Image::new(file_uri(&path)).max_size(max).maintain_aspect_ratio(true).sense(Sense::click()));
            img.clicked()
        });
        if r.inner || r.should_close() {
            self.lightbox = None;
        }
    }

    // ------------------------------------------------------------ browse

    fn browse_tab(&mut self, ui: &mut egui::Ui) {
        let entries = self.all_entries();
        let installed: HashSet<String> = lock(&self.shared).mods.iter().map(|m| m.key.clone()).collect();
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text(t("browse.search"))
                    .desired_width(280.0),
            );
            for (f, label) in [
                (BrowseFilter::All, t("browse.all")),
                (BrowseFilter::Installed, t("browse.installed")),
                (BrowseFilter::NotInstalled, t("browse.not_installed")),
            ] {
                ui.selectable_value(&mut self.filter, f, label);
            }
            ui.add_space(8.0);
            if ui.button(t("btn.add_source")).clicked() {
                self.add_source = Some(AddSourceDialog {
                    input: String::new(),
                    name: String::new(),
                    author: String::new(),
                    error: None,
                });
            }
            if theme::icon_button(ui, Icon::Refresh, &t("btn.refresh_list")).clicked() {
                self.actions.push(Action::RefreshCatalog);
            }
        });
        if !self.catalog_warnings.is_empty() {
            ui.label(RichText::new(t("browse.list_offline")).color(theme::WARN).small());
        }
        ui.add_space(2.0);
        let q = self.search.to_lowercase();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let mut shown = 0;
            for e in &entries {
                let key = e.key();
                let inst = installed.contains(&key);
                let keep = match self.filter {
                    BrowseFilter::All => true,
                    BrowseFilter::Installed => inst,
                    BrowseFilter::NotInstalled => !inst,
                };
                let text = format!("{} {} {} {}", e.name, e.author, e.description, e.tags.join(" ")).to_lowercase();
                if !keep || (!q.is_empty() && !text.contains(&q)) {
                    continue;
                }
                shown += 1;
                let selected = self.browse_sel.as_deref() == Some(key.as_str());
                let height = if e.description.is_empty() { theme::ROW_HEIGHT } else { 68.0 };
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
                row_background(ui, rect, selected, resp.hovered(), false);
                if resp.clicked() {
                    self.browse_sel = if selected { None } else { Some(key.clone()) };
                }
                let mut child = ui.new_child(
                    UiBuilder::new()
                        .max_rect(rect.shrink2(vec2(14.0, 10.0)))
                        .layout(Layout::top_down(Align::Min)),
                );
                let ui = &mut child;
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(theme::semibold(&e.name, 15.0)).selectable(false).truncate());
                    if !e.author.is_empty() {
                        ui.add(egui::Label::new(theme::weak(tf("browse.by", &[("author", &e.author)]))).selectable(false));
                    }
                    if e.user {
                        theme::chip(ui, &t("browse.user_source"), theme::INFO);
                    }
                    if !e.variants.is_empty() {
                        theme::chip(ui, &tf("browse.variants", &[("n", &e.variants.len())]), theme::TEXT_WEAK);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if inst {
                            ui.label(RichText::new(t("browse.is_installed")).color(theme::OK));
                        } else if ui
                            .add_enabled(self.game.is_some(), egui::Button::new(t("btn.install")))
                            .clicked()
                        {
                            self.actions.push(Action::OpenInstall(e.clone(), false));
                        }
                    });
                });
                if !e.description.is_empty() {
                    ui.add(egui::Label::new(theme::weak(&e.description)).selectable(false).truncate());
                }
            }
            if shown == 0 {
                ui.label(theme::weak(t("browse.empty")));
            }
        });
    }

    fn browse_detail(&mut self, ui: &mut egui::Ui) {
        let Some(key) = self.browse_sel.clone() else { return };
        let Some(e) = self.all_entries().into_iter().find(|e| e.key() == key) else {
            self.browse_sel = None;
            return;
        };
        self.detail_for(format!("entry:{key}"));
        let inst = lock(&self.shared).get(&key).is_some();
        let sub = if e.author.is_empty() {
            e.source.kind().to_string()
        } else {
            format!("{}  ·  {}", tf("browse.by", &[("author", &e.author)]), e.source.kind())
        };
        if self.detail_header(ui, &e.name, &sub) {
            self.browse_sel = None;
        }
        ui.horizontal_wrapped(|ui| {
            if inst {
                ui.label(RichText::new(t("browse.is_installed")).color(theme::OK));
                if ui.button(t("btn.review")).clicked() {
                    self.select_one(Sel::Mod(key.clone()));
                    self.tab = Tab::Mods;
                }
            } else if ui
                .add_enabled(
                    self.game.is_some(),
                    egui::Button::new(theme::semibold(t("btn.install"), 14.5).color(Color32::from_rgb(0x1a, 0x12, 0x05)))
                        .fill(theme::ACCENT),
                )
                .clicked()
            {
                self.actions.push(Action::OpenInstall(e.clone(), false));
            }
            if let Some(url) = e.source.page_url()
                && ui.button(t("btn.open_page")).clicked()
            {
                self.actions.push(Action::OpenUrl(url));
            }
            if e.user && theme::tinted(ui, &t("btn.remove_source"), theme::ERROR).clicked() {
                self.actions.push(Action::Confirm(
                    tf("confirm.remove_source", &[("name", &e.name)]),
                    Box::new(Action::RemoveSource(e.key())),
                ));
            }
        });
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if !e.tags.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for tag in &e.tags {
                        theme::chip(ui, tag, theme::TEXT_WEAK);
                    }
                });
            }
            if !e.description.is_empty() {
                theme::section(ui, &t("detail.description"));
                ui.label(&e.description);
            }
            if let SourceRef::Itch { url } = &e.source {
                self.gallery(ui, url);
            }
            if !e.variants.is_empty() {
                theme::section(ui, &t("detail.variants"));
                for v in &e.variants {
                    theme::card().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(theme::semibold(&v.name, 14.0));
                            if let Some(g) = &v.group {
                                theme::chip(ui, g, theme::TEXT_WEAK);
                            }
                        });
                        if !v.description.is_empty() {
                            ui.label(theme::weak(&v.description));
                        }
                    });
                }
            }
        });
    }
    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(820.0);
            ui.heading(t("settings.game"));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.game_dir_text).desired_width(420.0));
                if ui.button(t("btn.apply")).clicked() {
                    self.actions.push(Action::SetGameDir(PathBuf::from(self.game_dir_text.trim())));
                }
                if ui.button(t("btn.browse")).clicked()
                    && let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.actions.push(Action::SetGameDir(p));
                    }
                if ui.button(t("btn.detect")).clicked() {
                    self.actions.push(Action::DetectGame);
                }
            });
            match (&self.game, &self.game_error) {
                (Some(g), _) => {
                    ui.label(
                        RichText::new(tf(
                            "settings.game_ok",
                            &[("version", &g.version_key()), ("path", &g.paks_dir().display())],
                        ))
                        .color(theme::OK),
                    );
                }
                (None, Some(e)) => {
                    ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
                }
                _ => {}
            }

            ui.add_space(12.0);
            ui.heading(t("settings.accounts"));
            ui.horizontal(|ui| {
                ui.label(t("settings.itch_key"));
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.settings.itch_api_key)
                        .password(!self.show_itch_key)
                        .desired_width(320.0),
                );
                if r.lost_focus() {
                    self.actions.push(Action::SaveSettings);
                }
                ui.toggle_value(&mut self.show_itch_key, "👁");
                ui.hyperlink_to(t("settings.itch_key_link"), "https://itch.io/user/settings/api-keys");
            });
            ui.label(RichText::new(t("settings.itch_key_hint")).weak().small());
            ui.horizontal(|ui| {
                ui.label(t("settings.github_token"));
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.settings.github_token)
                        .password(true)
                        .desired_width(320.0),
                );
                if r.lost_focus() {
                    self.actions.push(Action::SaveSettings);
                }
            });
            ui.label(RichText::new(t("settings.github_token_hint")).weak().small());

            ui.add_space(12.0);
            ui.heading(t("settings.general"));
            ui.horizontal(|ui| {
                ui.label(t("settings.language"));
                let before = self.settings.lang;
                egui::ComboBox::from_id_salt("lang")
                    .selected_text(self.settings.lang.label())
                    .show_ui(ui, |ui| {
                        for l in Lang::ALL {
                            ui.selectable_value(&mut self.settings.lang, l, l.label());
                        }
                    });
                if before != self.settings.lang {
                    i18n::set_lang(self.settings.lang);
                    self.actions.push(Action::SaveSettings);
                }
            });
            if ui.checkbox(&mut self.settings.check_updates_on_start, t("settings.check_on_start")).changed() {
                self.actions.push(Action::SaveSettings);
            }
            if ui.checkbox(&mut self.settings.check_app_update, t("settings.check_app")).changed() {
                self.actions.push(Action::SaveSettings);
            }

            ui.add_space(12.0);
            ui.heading(t("settings.source_lists"));
            ui.label(RichText::new(t("settings.source_lists_hint")).weak().small());
            ui.horizontal(|ui| {
                ui.label(t("settings.main_list"));
                let r = ui.add(egui::TextEdit::singleline(&mut self.settings.registry_url).desired_width(480.0));
                if r.lost_focus() {
                    self.actions.push(Action::SaveSettings);
                    self.actions.push(Action::RefreshCatalog);
                }
                if theme::icon_button(ui, Icon::Refresh, &t("btn.reset")).clicked() {
                    self.settings.registry_url = crate::config::DEFAULT_REGISTRY_URL.into();
                    self.actions.push(Action::SaveSettings);
                    self.actions.push(Action::RefreshCatalog);
                }
            });
            let mut remove = None;
            for (i, u) in self.settings.extra_registries.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(u);
                    if theme::icon_button(ui, Icon::Trash, "").clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                self.settings.extra_registries.remove(i);
                self.actions.push(Action::SaveSettings);
                self.actions.push(Action::RefreshCatalog);
            }
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_registry)
                        .hint_text("https://…/sources.json")
                        .desired_width(480.0),
                );
                if ui.button(t("btn.add")).clicked() && self.new_registry.starts_with("http") {
                    self.settings.extra_registries.push(self.new_registry.trim().to_string());
                    self.new_registry.clear();
                    self.actions.push(Action::SaveSettings);
                    self.actions.push(Action::RefreshCatalog);
                }
            });

            ui.add_space(12.0);
            ui.heading(t("settings.about"));
            ui.horizontal(|ui| {
                ui.label(format!("Foxhole Mod Manager v{}", env!("CARGO_PKG_VERSION")));
                if ui.button(t("btn.check_app_update")).clicked() {
                    self.actions.push(Action::CheckAppUpdate);
                }
                if ui.button(t("btn.open_data")).clicked() {
                    self.actions.push(Action::OpenPath(self.paths.data_dir.clone()));
                }
                ui.hyperlink_to("GitHub", format!("https://github.com/{}/{}", crate::config::REPO_OWNER, crate::config::REPO_NAME));
            });
        });
    }

    fn install_window(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.install else { return };
        let mut open = true;
        let mut do_install = false;
        let title = if d.reselect { t("install.title_reselect") } else { t("install.title") };
        egui::Window::new(format!("{title} — {}", d.entry.name))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(520.0)
            .show(ctx, |ui| match &d.release {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(t("install.loading"));
                    });
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
                }
                Some(Ok(rel)) => {
                    ui.label(tf("install.version", &[("version", &rel.version)]));
                    if let Some(notes) = rel.notes.as_ref().filter(|n| !n.trim().is_empty()) {
                        ui.collapsing(t("mods.release_notes"), |ui| {
                            egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| ui.label(notes));
                        });
                    }
                    ui.separator();
                    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        if d.entry.variants.is_empty() {
                            ui.label(t("install.pick_files"));
                            for f in &rel.files {
                                let mut on = d.files.contains(&f.id);
                                ui.horizontal(|ui| {
                                    if ui.checkbox(&mut on, &f.name).changed() {
                                        if on {
                                            d.files.insert(f.id.clone());
                                        } else {
                                            d.files.remove(&f.id);
                                        }
                                    }
                                    ui.label(RichText::new(f.size_label()).weak());
                                    if let Some(u) = &f.updated {
                                        ui.label(RichText::new(u).weak().small());
                                    }
                                });
                            }
                        } else {
                            ui.label(t("install.pick_variants"));
                            let mut groups: BTreeMap<Option<String>, Vec<&registry::VariantDef>> = BTreeMap::new();
                            for v in &d.entry.variants {
                                groups.entry(v.group.clone()).or_default().push(v);
                            }
                            for (group, vs) in groups {
                                if let Some(g) = &group {
                                    ui.label(RichText::new(g).strong());
                                }
                                for v in vs {
                                    let available = !crate::variants::variant_files(v, &rel.files).is_empty();
                                    let mut on = d.variants.contains(&v.id);
                                    ui.horizontal(|ui| {
                                        let changed = if group.is_some() {
                                            ui.add_enabled(available, egui::RadioButton::new(on, &v.name)).clicked()
                                        } else {
                                            ui.add_enabled(available, egui::Checkbox::new(&mut on, &v.name)).changed()
                                        };
                                        if changed {
                                            if group.is_some() {
                                                on = true;
                                                for other in d.entry.variants.iter().filter(|x| x.group == group) {
                                                    d.variants.remove(&other.id);
                                                }
                                            }
                                            if on {
                                                d.variants.insert(v.id.clone());
                                            } else {
                                                d.variants.remove(&v.id);
                                            }
                                        }
                                        if !available {
                                            ui.label(RichText::new(t("install.unavailable")).weak().small());
                                        }
                                    });
                                    if !v.description.is_empty() {
                                        ui.label(RichText::new(&v.description).weak().small());
                                    }
                                }
                            }
                        }
                    });
                    ui.separator();
                    ui.label(RichText::new(t("install.hint")).weak().small());
                    let ready = if d.entry.variants.is_empty() { !d.files.is_empty() } else { !d.variants.is_empty() };
                    if ui.add_enabled(ready, egui::Button::new(t("btn.install"))).clicked() {
                        do_install = true;
                    }
                }
            });
        if do_install {
            self.actions.push(Action::DoInstall);
        } else if !open {
            self.install = None;
        }
    }

    fn link_window(&mut self, ctx: &egui::Context) {
        if self.link.is_none() {
            return;
        }
        let catalog = self.all_entries();
        let Some(d) = &mut self.link else { return };
        let mut open = true;
        let mut chosen: Option<(ModEntry, bool)> = None;
        egui::Window::new(tf("link.title", &[("name", &d.mod_name)]))
            .open(&mut open)
            .collapsible(false)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.label(t("link.hint"));
                ui.add(
                    egui::TextEdit::singleline(&mut d.search)
                        .hint_text(t("browse.search"))
                        .desired_width(300.0),
                );
                let q = d.search.to_lowercase();
                let suggestions = manager::suggest_sources(&d.mod_name, &d.paks, &catalog);
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    let mut shown = 0;
                    for e in suggestions {
                        let text = format!("{} {} {}", e.name, e.author, e.id).to_lowercase();
                        if !q.is_empty() && !text.contains(&q) {
                            continue;
                        }
                        shown += 1;
                        if shown > 30 {
                            break;
                        }
                        ui.horizontal(|ui| {
                            if ui.button(t("btn.link")).clicked() {
                                chosen = Some((e.clone(), false));
                            }
                            ui.label(RichText::new(&e.name).strong());
                            if !e.author.is_empty() {
                                ui.label(RichText::new(tf("browse.by", &[("author", &e.author)])).weak());
                            }
                            ui.label(RichText::new(e.source.kind()).small().weak());
                        });
                    }
                    if shown == 0 {
                        ui.label(RichText::new(t("browse.empty")).weak());
                    }
                });
                ui.separator();
                ui.label(t("link.other"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut d.input)
                            .hint_text("https://author.itch.io/mod")
                            .desired_width(360.0),
                    );
                    if ui.button(t("btn.link")).clicked() {
                        match SourceRef::parse(&d.input) {
                            Ok(source) => {
                                chosen = Some((
                                    ModEntry {
                                        id: String::new(),
                                        name: d.mod_name.clone(),
                                        author: String::new(),
                                        description: String::new(),
                                        source,
                                        tags: vec![],
                                        variants: vec![],
                                        user: true,
                                    },
                                    true,
                                ))
                            }
                            Err(e) => d.error = Some(format!("{e:#}")),
                        }
                    }
                });
                if let Some(e) = &d.error {
                    ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
                }
                ui.label(RichText::new(t("link.after")).weak().small());
            });
        if let Some((entry, new_source)) = chosen {
            let key = d.key.clone();
            self.link = None;
            if new_source {
                self.actions.push(Action::AddSource(entry.clone(), false));
            }
            self.actions.push(Action::OpenLinkInstall(entry, key));
        } else if !open {
            self.link = None;
        }
    }

    fn add_source_window(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.add_source else { return };
        let mut open = true;
        let mut result: Option<(ModEntry, bool)> = None;
        egui::Window::new(t("add.title"))
            .open(&mut open)
            .collapsible(false)
            .default_width(480.0)
            .show(ctx, |ui| {
                ui.label(t("add.hint"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut d.input)
                            .hint_text("https://author.itch.io/mod")
                            .desired_width(360.0),
                    );
                    if ui.button(t("btn.browse_file")).clicked()
                        && let Some(p) = rfd::FileDialog::new().add_filter("Mod", &["pak", "zip"]).pick_file() {
                            d.input = p.display().to_string();
                        }
                });
                ui.horizontal(|ui| {
                    ui.label(t("add.name"));
                    ui.add(egui::TextEdit::singleline(&mut d.name).hint_text(t("add.name_hint")));
                });
                ui.horizontal(|ui| {
                    ui.label(t("add.author"));
                    ui.text_edit_singleline(&mut d.author);
                });
                if let Ok(s) = SourceRef::parse(&d.input) {
                    ui.label(RichText::new(tf("add.detected", &[("kind", &s.kind())])).weak());
                }
                if let Some(e) = &d.error {
                    ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
                }
                ui.horizontal(|ui| {
                    let mut submit = |install: bool| match SourceRef::parse(&d.input) {
                        Ok(source) => {
                            let name = if d.name.trim().is_empty() { default_name(&source) } else { d.name.trim().to_string() };
                            result = Some((
                                ModEntry {
                                    id: String::new(),
                                    name,
                                    author: d.author.trim().to_string(),
                                    description: String::new(),
                                    source,
                                    tags: vec![],
                                    variants: vec![],
                                    user: true,
                                },
                                install,
                            ));
                        }
                        Err(e) => d.error = Some(format!("{e:#}")),
                    };
                    if ui.button(t("btn.add_and_install")).clicked() {
                        submit(true);
                    }
                    if ui.button(t("btn.add")).clicked() {
                        submit(false);
                    }
                });
            });
        if let Some((entry, install)) = result {
            self.add_source = None;
            self.actions.push(Action::AddSource(entry, install));
        } else if !open {
            self.add_source = None;
        }
    }

    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some((text, _)) = &self.confirm else { return };
        let text = text.clone();
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.label(text);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(t("btn.yes")).clicked() {
                    choice = Some(true);
                }
                if ui.button(t("btn.cancel")).clicked() {
                    choice = Some(false);
                }
            });
        });
        match choice {
            Some(true) => {
                if let Some((_, a)) = self.confirm.take() {
                    self.actions.push(a);
                }
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_events();
        let ctx = ui.ctx().clone();

        let bar = egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::symmetric(12, 4));
        egui::Panel::top("top").frame(bar).show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::symmetric(14, 6)))
            .show(ui, |ui| self.status_bar(ui));

        let modal_open = self.confirm.is_some() || self.lightbox.is_some();
        if !modal_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            match self.tab {
                Tab::Mods => self.mods_sel.clear(),
                Tab::Browse => self.browse_sel = None,
                Tab::Settings => {}
            }
        }
        let show_detail = match self.tab {
            Tab::Mods => !self.mods_sel.is_empty(),
            Tab::Browse => self.browse_sel.is_some(),
            Tab::Settings => false,
        };
        if show_detail {
            egui::Panel::right("detail")
                .resizable(true)
                .default_size(480.0)
                .size_range(360.0..=900.0)
                .frame(egui::Frame::new().fill(theme::SURFACE).inner_margin(egui::Margin::same(18)))
                .show(ui, |ui| match self.tab {
                    Tab::Mods => self.mod_detail(ui),
                    Tab::Browse => self.browse_detail(ui),
                    Tab::Settings => {}
                });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::symmetric(18, 12)))
            .show(ui, |ui| {
                self.banners(ui);
                match self.tab {
                    Tab::Mods => self.mods_tab(ui),
                    Tab::Browse => self.browse_tab(ui),
                    Tab::Settings => self.settings_tab(ui),
                }
            });
        self.install_window(&ctx);
        self.add_source_window(&ctx);
        self.link_window(&ctx);
        self.confirm_window(&ctx);
        self.lightbox_window(&ctx);

        for a in std::mem::take(&mut self.actions) {
            self.handle(a);
        }
        if self.worker.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

// ------------------------------------------------------------ list & detail helpers

fn row_background(ui: &egui::Ui, rect: egui::Rect, selected: bool, hovered: bool, dimmed: bool) {
    let p = ui.painter();
    let fill = if selected {
        theme::SURFACE_HI
    } else if hovered {
        Color32::from_rgb(0x20, 0x23, 0x28)
    } else {
        theme::SURFACE
    };
    let stroke = if selected { theme::ACCENT.gamma_multiply(0.6) } else { theme::BORDER };
    p.rect(rect, CornerRadius::same(2), fill, Stroke::new(1.0, stroke), StrokeKind::Inside);
    if selected {
        p.rect_filled(
            egui::Rect::from_min_max(rect.min, pos2(rect.left() + 3.0, rect.bottom())),
            CornerRadius::ZERO,
            theme::ACCENT,
        );
    }
    if dimmed {
        p.rect_filled(rect, CornerRadius::same(2), theme::BG.gamma_multiply(0.7));
    }
}

/// Floating label under the pointer while a mod is dragged, and auto-scroll near the edges.
fn drag_feedback(ui: &egui::Ui, name: &str) {
    let ctx = ui.ctx();
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    let Some(pos) = ctx.pointer_latest_pos() else { return };
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("drag_ghost")));
    let galley = painter.layout_no_wrap(name.to_string(), egui::FontId::proportional(14.5), theme::TEXT);
    let rect = egui::Rect::from_min_size(pos + vec2(16.0, 8.0), galley.size() + vec2(24.0, 14.0));
    painter.rect(rect, CornerRadius::same(2), theme::SURFACE_HI, Stroke::new(1.0, theme::ACCENT), StrokeKind::Inside);
    painter.galley(rect.min + vec2(12.0, 7.0), galley, theme::TEXT);

    let clip = ui.clip_rect();
    let edge = 48.0;
    if pos.y < clip.top() + edge {
        ui.scroll_with_delta(vec2(0.0, 12.0));
    } else if pos.y > clip.bottom() - edge {
        ui.scroll_with_delta(vec2(0.0, -12.0));
    }
    ctx.request_repaint();
}

/// Conflicts of one mod (all its paks), grouped by the other mod / pak.
struct ConflictGroup {
    name: String,
    /// Installed mod owning the other pak (None = manual pak).
    mod_key: Option<String>,
    /// This mod is loaded after the other one: its assets are used.
    wins: bool,
    assets: Vec<String>,
}

fn owner(st: &State, file: &str) -> (String, String, Option<String>) {
    for m in &st.mods {
        if m.paks.iter().any(|p| p.deployed.as_deref() == Some(file)) {
            return (format!("mod:{}", m.key), m.name.clone(), Some(m.key.clone()));
        }
    }
    (format!("pak:{file}"), file.to_string(), None)
}

fn group_conflicts<'a>(list: impl Iterator<Item = &'a Conflict>, own: &HashSet<String>, st: &State) -> Vec<ConflictGroup> {
    let mut map: BTreeMap<String, ConflictGroup> = BTreeMap::new();
    for c in list {
        if own.contains(&c.other) {
            continue;
        }
        let (id, name, mod_key) = owner(st, &c.other);
        let g = map.entry(id).or_insert_with(|| ConflictGroup { name, mod_key, wins: c.wins, assets: vec![] });
        g.assets.extend(c.assets.iter().cloned());
    }
    let mut v: Vec<ConflictGroup> = map
        .into_values()
        .map(|mut g| {
            g.assets.sort();
            g.assets.dedup();
            g
        })
        .collect();
    v.sort_by(|a, b| b.assets.len().cmp(&a.assets.len()).then_with(|| a.name.cmp(&b.name)));
    v
}

fn mod_conflicts(m: &InstalledMod, conflicts: &BTreeMap<String, Vec<Conflict>>, st: &State) -> Vec<ConflictGroup> {
    let own: HashSet<String> = m.paks.iter().filter_map(|p| p.deployed.clone()).collect();
    let list = own.iter().filter_map(|d| conflicts.get(d)).flatten();
    group_conflicts(list, &own, st)
}

/// Per asset (lowercase stem): which other mod overrides it, or which one it overrides.
fn asset_notes(list: Option<&Vec<Conflict>>, own: &HashSet<String>, st: &State) -> HashMap<String, (String, Color32)> {
    let mut out: HashMap<String, (String, Color32)> = HashMap::new();
    for c in list.into_iter().flatten().filter(|c| !own.contains(&c.other)) {
        let other = owner(st, &c.other).1;
        for a in &c.assets {
            let k = a.to_lowercase();
            if c.wins {
                out.entry(k).or_insert_with(|| (tf("asset.overrides", &[("other", &other)]), theme::OK));
            } else {
                out.insert(k, (tf("asset.overridden_by", &[("other", &other)]), theme::WARN));
            }
        }
    }
    out
}

fn asset_line(ui: &mut egui::Ui, text: &str, note: Option<(String, Color32)>) -> egui::Response {
    ui.horizontal(|ui| {
        let color = if note.as_ref().is_some_and(|(_, c)| *c == theme::WARN) { theme::WARN } else { theme::TEXT };
        let r = ui.label(RichText::new(text).monospace().size(12.0).color(color));
        if let Some((n, c)) = note {
            ui.label(RichText::new(n).small().color(c));
        }
        r
    })
    .inner
}

#[derive(Default)]
struct AssetNode {
    dirs: BTreeMap<String, AssetNode>,
    /// (file name, full stem)
    files: Vec<(String, String)>,
    count: usize,
}

impl AssetNode {
    fn build(stems: &[String]) -> Self {
        let mut root = Self::default();
        for s in stems {
            let parts: Vec<&str> = s.split('/').collect();
            let mut n = &mut root;
            n.count += 1;
            for d in &parts[..parts.len() - 1] {
                n = n.dirs.entry((*d).to_string()).or_default();
                n.count += 1;
            }
            n.files.push((parts[parts.len() - 1].to_string(), s.clone()));
        }
        root
    }

    fn show(&self, ui: &mut egui::Ui, id: &str, note: &dyn Fn(&str) -> Option<(String, Color32)>) {
        for (name, child) in &self.dirs {
            // collapse single-folder chains: UI/Textures/Icons
            let mut label = name.clone();
            let mut c = child;
            while c.files.is_empty() && c.dirs.len() == 1 {
                let (n2, c2) = c.dirs.iter().next().expect("one dir");
                label = format!("{label}/{n2}");
                c = c2;
            }
            egui::CollapsingHeader::new(RichText::new(format!("{label}   {}", c.count)).size(13.0))
                .id_salt((id, &label))
                .show(ui, |ui| c.show(ui, id, note));
        }
        for (name, full) in &self.files {
            asset_line(ui, name, note(full)).on_hover_text(full);
        }
    }
}

/// `file://` URI for egui's image loader: `file:///C:/dir/x.png` on Windows, `file:///dir/x.png` elsewhere.
fn file_uri(p: &std::path::Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

// ------------------------------------------------------------ helpers

fn registry_urls(s: &Settings) -> Vec<String> {
    let mut v = vec![s.registry_url.clone()];
    v.extend(s.extra_registries.iter().cloned());
    v.retain(|u| !u.trim().is_empty());
    v
}

fn default_name(s: &SourceRef) -> String {
    let raw = match s {
        SourceRef::Itch { url } | SourceRef::Url { url } => url.rsplit('/').next().unwrap_or(url).to_string(),
        SourceRef::Github { repo, .. } => repo.rsplit('/').next().unwrap_or(repo).to_string(),
        SourceRef::Local { path } => path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
    };
    let raw = raw.trim_start_matches("War-WindowsNoEditor_").replace(['-', '_'], " ");
    let mut out = String::new();
    for w in raw.split_whitespace() {
        let mut c = w.chars();
        if let Some(f) = c.next() {
            out.extend(f.to_uppercase());
            out.push_str(c.as_str());
            out.push(' ');
        }
    }
    out.trim().to_string()
}

/// A mod taken over from the game folder by "Import" (its only copy is in our data folder).
fn is_imported(m: &crate::state::InstalledMod, paths: &Paths) -> bool {
    match &m.source {
        SourceRef::Local { path } => path.starts_with(paths.data_dir.join("mods").join("imported")),
        _ => false,
    }
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or("")
}

/// Pre-fill the install dialog: previous choices when re-selecting, defaults otherwise.
fn preselect(d: &mut InstallDialog, rel: &Release, st: &State) {
    if let Some(m) = st.get(&d.entry.key()) {
        d.variants = m.variants.iter().cloned().collect();
        if d.entry.variants.is_empty() {
            let (files, _) = manager::files_for_update(m, &d.entry, rel);
            d.files = files.iter().map(|f| f.id.clone()).collect();
        }
    }
    if d.variants.is_empty() {
        d.variants = d
            .entry
            .variants
            .iter()
            .filter(|v| v.default)
            .map(|v| v.id.clone())
            .collect();
    }
    // Linking an imported mod: pick the files that look like its paks.
    if d.entry.variants.is_empty()
        && let Some(old) = d.replaces.as_ref().and_then(|k| st.get(k))
    {
        for p in &old.paks {
            let fname = crate::game::file_name(std::path::Path::new(&p.name));
            if let Some(f) = crate::variants::find_match(&fname, &rel.files, |f| &f.name) {
                d.files.insert(f.id.clone());
            }
        }
    }
    if d.files.is_empty() && rel.files.len() == 1 {
        d.files.insert(rel.files[0].id.clone());
    }
}

fn impact_label(ui: &mut egui::Ui, imp: &Impact) {
    if let Some(e) = &imp.error {
        ui.label(RichText::new(t("impact.unreadable")).color(theme::WARN))
            .on_hover_text(e);
    } else if !imp.changed.is_empty() {
        let list: Vec<&str> = imp.changed.iter().take(25).map(String::as_str).collect();
        let more = imp.changed.len().saturating_sub(25);
        let mut hover = list.join("\n");
        if more > 0 {
            hover.push_str(&format!("\n… +{more}"));
        }
        ui.label(
            RichText::new(tf(
                "impact.changed",
                &[("n", &imp.changed.len()), ("total", &imp.assets.len())],
            ))
            .color(theme::WARN),
        )
        .on_hover_text(hover);
    } else if imp.base_version.is_empty() {
        ui.label(RichText::new(t("impact.unknown")).weak().small());
    } else if imp.only_new_assets() {
        ui.label(RichText::new(t("impact.new_only")).weak().small());
    } else {
        ui.label(RichText::new(tf("impact.ok", &[("n", &imp.assets.len())])).color(theme::OK).small());
    }
}

/// Display name of a pak inside a source: `Tanks/War-WindowsNoEditor_WidowFlag55.pak` -> `WidowFlag55`.
fn pak_title(name: &str) -> String {
    manager::pretty_name(name.rsplit('/').next().unwrap_or(name))
}

/// Modifiers held when the mouse button was released (more reliable than the current state for fast clicks).
fn click_modifiers(ui: &egui::Ui) -> egui::Modifiers {
    ui.input(|i| {
        i.events
            .iter()
            .rev()
            .find_map(|e| match e {
                egui::Event::PointerButton { pressed: false, modifiers, .. } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or(i.modifiers)
    })
}
