//! egui user interface.

use egui::{Align, Color32, Layout, RichText};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use crate::config::{Paths, Settings, load_json, save_json};
use crate::game::{self, GameInstall};
use crate::i18n::{self, Lang, t, tf};
use crate::manager::{self, AckTarget, Conflict, Ctx, InstallRequest, Shared, lock};
use crate::providers::Release;
use crate::registry::{self, ModEntry, SourceRef};
use crate::selfupdate::{self, AppRelease};
use crate::state::{Impact, State};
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
    TogglePak(String, usize, bool),
    Move(String, isize),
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
    expanded: HashSet<String>,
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
            expanded: HashSet::new(),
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
            Action::Move(key, delta) => self.spawn_op(t("job.applying"), move |ctx, sh, _| {
                manager::apply(ctx, sh, |st| {
                    if let Some(i) = st.mods.iter().position(|m| m.key == key) {
                        let j = i as isize + delta;
                        if j >= 0 && (j as usize) < st.mods.len() {
                            st.mods.swap(i, j as usize);
                        }
                    }
                })?;
                Ok(None)
            }),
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
            ui.heading("Foxhole Mod Manager");
            ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).weak());
            ui.separator();
            let n_mods = lock(&self.shared).mods.len();
            ui.selectable_value(&mut self.tab, Tab::Mods, format!("{} ({n_mods})", t("tab.mods")));
            ui.selectable_value(&mut self.tab, Tab::Browse, t("tab.browse"));
            ui.selectable_value(&mut self.tab, Tab::Settings, t("tab.settings"));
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
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let label = ui.label(RichText::new(tf("banner.app_update", &[("version", &rel.version)])).strong());
                    if !rel.notes.trim().is_empty() {
                        label.on_hover_text(&rel.notes);
                    }
                    if rel.asset_url.is_some() && ui.button(t("btn.update_app")).clicked() {
                        self.actions.push(Action::ApplyAppUpdate);
                    }
                    if ui.link(t("btn.release_notes")).clicked() {
                        self.actions.push(Action::OpenUrl(rel.page.clone()));
                    }
                });
            });
        }
        if self.game.is_none() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(t("banner.no_game")).color(ui.visuals().warn_fg_color));
                    if ui.button(t("btn.set_game_dir")).clicked() {
                        self.tab = Tab::Settings;
                    }
                });
            });
        }
        if self.impact_affected > 0 {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tf("banner.game_updated", &[("n", &self.impact_affected)]))
                            .color(ui.visuals().warn_fg_color),
                    );
                    if self.tab != Tab::Mods && ui.button(t("btn.review")).clicked() {
                        self.tab = Tab::Mods;
                    }
                });
            });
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
                    ui.label(RichText::new(format!("+{}", self.worker.jobs.len() - 1)).weak());
                }
            } else if let Some((time, msg, err)) = self.logs.last() {
                let color = if *err { ui.visuals().error_fg_color } else { ui.visuals().weak_text_color() };
                ui.label(RichText::new(format!("{time}  {}", first_line(msg))).color(color));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.toggle_value(&mut self.show_log, t("btn.log"));
            });
        });
        if self.show_log {
            egui::ScrollArea::vertical()
                .max_height(160.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for (time, msg, err) in &self.logs {
                        let color = if *err { ui.visuals().error_fg_color } else { ui.visuals().text_color() };
                        ui.label(RichText::new(format!("{time}  {msg}")).color(color).monospace());
                    }
                });
        }
    }

    fn mods_tab(&mut self, ui: &mut egui::Ui) {
        let st = lock(&self.shared).clone();
        let conflicts = manager::conflicts(&st);
        let n_updates = st.mods.iter().filter(|m| m.update.is_some()).count();

        ui.horizontal(|ui| {
            if ui
                .add_enabled(n_updates > 0, egui::Button::new(tf("btn.update_all", &[("n", &n_updates)])))
                .clicked()
            {
                self.actions.push(Action::UpdateAll);
            }
            if let Some(g) = &self.game
                && ui.button(t("btn.open_paks")).clicked() {
                    self.actions.push(Action::OpenPath(g.paks_dir()));
                }
            if ui.button(t("btn.rescan")).clicked() {
                self.actions.push(Action::Rescan);
            }
            if ui.button(t("btn.add_mod")).clicked() {
                self.tab = Tab::Browse;
            }
        });
        ui.label(RichText::new(t("hint.load_order")).weak().small());
        ui.add_space(4.0);

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if st.mods.is_empty() {
                ui.label(t("mods.empty"));
            }
            let n = st.mods.len();
            for (i, m) in st.mods.iter().enumerate() {
                let affected: usize = m.paks.iter().filter(|p| !p.impact.changed.is_empty()).count();
                let mod_conflicts: usize = m
                    .paks
                    .iter()
                    .filter_map(|p| p.deployed.as_ref())
                    .filter_map(|d| conflicts.get(d))
                    .map(Vec::len)
                    .sum();
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let mut on = m.enabled;
                        if ui.checkbox(&mut on, "").on_hover_text(t("hint.enable")).changed() {
                            self.actions.push(Action::ToggleMod(m.key.clone(), on));
                        }
                        ui.label(RichText::new(&m.name).strong());
                        ui.label(RichText::new(&m.version).weak());
                        ui.label(RichText::new(m.source.kind()).small().weak());
                        if let Some(u) = &m.update {
                            ui.label(
                                RichText::new(tf("badge.update", &[("version", &u.version)]))
                                    .color(Color32::from_rgb(90, 170, 255)),
                            );
                        }
                        if affected > 0 {
                            ui.label(RichText::new(t("badge.game_changed")).color(ui.visuals().warn_fg_color))
                                .on_hover_text(t("hint.game_changed"));
                        }
                        if mod_conflicts > 0 {
                            ui.label(RichText::new(t("badge.conflicts")).color(ui.visuals().warn_fg_color));
                        }
                        if is_imported(m, &self.paths)
                            && ui
                                .small_button(t("badge.no_source"))
                                .on_hover_text(t("hint.link_source"))
                                .clicked()
                        {
                            self.actions.push(Action::OpenLink(m.key.clone()));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let open = self.expanded.contains(&m.key);
                            if ui.selectable_label(open, if open { "⏶" } else { "⏷" }).clicked() {
                                if open {
                                    self.expanded.remove(&m.key);
                                } else {
                                    self.expanded.insert(m.key.clone());
                                }
                            }
                            if ui.add_enabled(i + 1 < n, egui::Button::new("⬇")).on_hover_text(t("hint.down")).clicked() {
                                self.actions.push(Action::Move(m.key.clone(), 1));
                            }
                            if ui.add_enabled(i > 0, egui::Button::new("⬆")).on_hover_text(t("hint.up")).clicked() {
                                self.actions.push(Action::Move(m.key.clone(), -1));
                            }
                            if m.update.is_some() && ui.button(t("btn.update")).clicked() {
                                self.actions.push(Action::Update(m.key.clone()));
                            }
                        });
                    });
                    if let Some(a) = &m.attention {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(format!("⚠ {a}")).color(ui.visuals().warn_fg_color));
                            if ui.small_button(t("btn.choose_variants")).clicked() {
                                let entry = manager::entry_for(m, &self.all_entries());
                                self.actions.push(Action::OpenInstall(entry, true));
                            }
                        });
                    }
                    if self.expanded.contains(&m.key) {
                        ui.separator();
                        if let Some(u) = &m.update {
                            if !u.changed_files.is_empty() {
                                ui.label(tf("mods.changed_files", &[("files", &u.changed_files.join(", "))]));
                            }
                            if let Some(notes) = u.release.notes.as_ref().filter(|n| !n.trim().is_empty()) {
                                ui.collapsing(t("mods.release_notes"), |ui| ui.label(notes));
                            }
                        }
                        for (j, p) in m.paks.iter().enumerate() {
                            ui.horizontal_wrapped(|ui| {
                                let mut on = p.enabled;
                                if ui.checkbox(&mut on, &p.name).changed() {
                                    self.actions.push(Action::TogglePak(m.key.clone(), j, on));
                                }
                                if m.paks.iter().map(|x| &x.from_file).collect::<HashSet<_>>().len() > 1 {
                                    ui.label(RichText::new(format!("({})", p.from_file)).weak().small());
                                }
                                impact_label(ui, &p.impact);
                                if let Some(d) = &p.deployed {
                                    conflict_label(ui, conflicts.get(d), &st);
                                }
                            });
                        }
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(tf("mods.installed_at", &[("date", &m.installed_at)])).weak().small());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button(t("btn.uninstall")).clicked() {
                                    let key = if is_imported(m, &self.paths) { "confirm.uninstall_imported" } else { "confirm.uninstall" };
                                    self.actions.push(Action::Confirm(
                                        tf(key, &[("name", &m.name)]),
                                        Box::new(Action::Uninstall(m.key.clone())),
                                    ));
                                }
                                if matches!(m.source, SourceRef::Local { .. })
                                    && ui.button(t("btn.link_source")).on_hover_text(t("hint.link_source")).clicked()
                                {
                                    self.actions.push(Action::OpenLink(m.key.clone()));
                                }
                                if affected > 0 && ui.button(t("btn.mark_ok")).on_hover_text(t("hint.mark_ok")).clicked() {
                                    self.actions.push(Action::Ack(AckTarget::Mod(m.key.clone())));
                                }
                                if ui.button(t("btn.choose_variants")).clicked() {
                                    let entry = manager::entry_for(m, &self.all_entries());
                                    self.actions.push(Action::OpenInstall(entry, true));
                                }
                                if let Some(url) = m.source.page_url()
                                    && ui.button(t("btn.open_page")).clicked() {
                                        self.actions.push(Action::OpenUrl(url));
                                    }
                            });
                        });
                    }
                });
            }

            if !st.manual.is_empty() {
                ui.add_space(10.0);
                ui.heading(t("mods.manual_title"));
                ui.label(RichText::new(t("mods.manual_hint")).weak().small());
                let any_changed = st.manual.values().any(|m| !m.impact.changed.is_empty());
                ui.horizontal(|ui| {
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
                    if any_changed && ui.button(t("btn.mark_all_ok")).clicked() {
                        self.actions.push(Action::Ack(AckTarget::All));
                    }
                });
                for (name, mp) in &st.manual {
                    ui.horizontal_wrapped(|ui| {
                        let mut on = !mp.parked;
                        if ui.checkbox(&mut on, name).changed() {
                            self.actions.push(Action::ManualToggle(name.clone(), on));
                        }
                        impact_label(ui, &mp.impact);
                        if !mp.parked {
                            conflict_label(ui, conflicts.get(name), &st);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("🗑").on_hover_text(t("btn.delete")).clicked() {
                                self.actions.push(Action::Confirm(
                                    tf("confirm.delete_manual", &[("name", name)]),
                                    Box::new(Action::ManualDelete(name.clone())),
                                ));
                            }
                            if ui.small_button(t("btn.import")).on_hover_text(t("hint.import")).clicked() {
                                self.actions.push(Action::Import(vec![name.clone()]));
                            }
                            if !mp.impact.changed.is_empty() && ui.small_button(t("btn.mark_ok")).clicked() {
                                self.actions.push(Action::Ack(AckTarget::Manual(name.clone())));
                            }
                        });
                    });
                }
            }
        });
    }

    fn browse_tab(&mut self, ui: &mut egui::Ui) {
        let entries = self.all_entries();
        let installed: HashMap<String, String> = lock(&self.shared)
            .mods
            .iter()
            .map(|m| (m.key.clone(), m.version.clone()))
            .collect();
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text(t("browse.search"))
                    .desired_width(240.0),
            );
            ui.selectable_value(&mut self.filter, BrowseFilter::All, t("browse.all"));
            ui.selectable_value(&mut self.filter, BrowseFilter::Installed, t("browse.installed"));
            ui.selectable_value(&mut self.filter, BrowseFilter::NotInstalled, t("browse.not_installed"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(t("btn.add_source")).clicked() {
                    self.add_source = Some(AddSourceDialog {
                        input: String::new(),
                        name: String::new(),
                        author: String::new(),
                        error: None,
                    });
                }
                if ui.button(t("btn.refresh_list")).clicked() {
                    self.actions.push(Action::RefreshCatalog);
                }
            });
        });
        if !self.catalog_warnings.is_empty() {
            ui.label(RichText::new(t("browse.list_offline")).color(ui.visuals().warn_fg_color).small());
        }
        ui.add_space(4.0);
        let q = self.search.to_lowercase();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let mut shown = 0;
            for e in &entries {
                let inst = installed.get(&e.key());
                let keep = match self.filter {
                    BrowseFilter::All => true,
                    BrowseFilter::Installed => inst.is_some(),
                    BrowseFilter::NotInstalled => inst.is_none(),
                };
                let text = format!("{} {} {} {}", e.name, e.author, e.description, e.tags.join(" ")).to_lowercase();
                if !keep || (!q.is_empty() && !text.contains(&q)) {
                    continue;
                }
                shown += 1;
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&e.name).strong());
                        if !e.author.is_empty() {
                            ui.label(RichText::new(tf("browse.by", &[("author", &e.author)])).weak());
                        }
                        ui.label(RichText::new(e.source.kind()).small().weak());
                        if e.user {
                            ui.label(RichText::new(t("browse.user_source")).small().color(Color32::from_rgb(90, 170, 255)));
                        }
                        if !e.variants.is_empty() {
                            ui.label(RichText::new(tf("browse.variants", &[("n", &e.variants.len())])).small().weak());
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            match inst {
                                Some(_) => {
                                    ui.label(RichText::new(t("browse.is_installed")).color(Color32::from_rgb(80, 180, 80)));
                                }
                                None => {
                                    if ui
                                        .add_enabled(self.game.is_some(), egui::Button::new(t("btn.install")))
                                        .clicked()
                                    {
                                        self.actions.push(Action::OpenInstall(e.clone(), false));
                                    }
                                }
                            }
                            if let Some(url) = e.source.page_url()
                                && ui.button(t("btn.open_page")).clicked() {
                                    self.actions.push(Action::OpenUrl(url));
                                }
                            if e.user && ui.small_button("🗑").on_hover_text(t("btn.remove_source")).clicked() {
                                self.actions.push(Action::Confirm(
                                    tf("confirm.remove_source", &[("name", &e.name)]),
                                    Box::new(Action::RemoveSource(e.key())),
                                ));
                            }
                        });
                    });
                    if !e.description.is_empty() {
                        ui.label(&e.description);
                    }
                    if !e.tags.is_empty() {
                        ui.label(RichText::new(e.tags.join(" · ")).small().weak());
                    }
                });
            }
            if shown == 0 {
                ui.label(t("browse.empty"));
            }
        });
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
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
                        .color(Color32::from_rgb(80, 180, 80)),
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
                if ui.small_button("↺").on_hover_text(t("btn.reset")).clicked() {
                    self.settings.registry_url = crate::config::DEFAULT_REGISTRY_URL.into();
                    self.actions.push(Action::SaveSettings);
                    self.actions.push(Action::RefreshCatalog);
                }
            });
            let mut remove = None;
            for (i, u) in self.settings.extra_registries.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(u);
                    if ui.small_button("🗑").clicked() {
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

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(2.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(2.0);
            self.status_bar(ui);
            ui.add_space(2.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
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

        for a in std::mem::take(&mut self.actions) {
            self.handle(a);
        }
        if self.worker.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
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
    if d.files.is_empty() && rel.files.len() == 1 {
        d.files.insert(rel.files[0].id.clone());
    }
}

fn impact_label(ui: &mut egui::Ui, imp: &Impact) {
    if let Some(e) = &imp.error {
        ui.label(RichText::new(t("impact.unreadable")).color(ui.visuals().warn_fg_color))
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
            .color(ui.visuals().warn_fg_color),
        )
        .on_hover_text(hover);
    } else if imp.base_version.is_empty() {
        ui.label(RichText::new(t("impact.unknown")).weak().small());
    } else if imp.only_new_assets() {
        ui.label(RichText::new(t("impact.new_only")).weak().small());
    } else {
        ui.label(RichText::new(tf("impact.ok", &[("n", &imp.assets.len())])).color(Color32::from_rgb(80, 180, 80)).small());
    }
}

fn conflict_label(ui: &mut egui::Ui, list: Option<&Vec<Conflict>>, st: &State) {
    let Some(list) = list.filter(|l| !l.is_empty()) else { return };
    let display = |file: &str| -> String {
        for m in &st.mods {
            if m.paks.iter().any(|p| p.deployed.as_deref() == Some(file)) {
                return m.name.clone();
            }
        }
        file.to_string()
    };
    let lines: Vec<String> = list
        .iter()
        .map(|c| {
            let key = if c.wins { "conflict.wins" } else { "conflict.loses" };
            tf(key, &[("other", &display(&c.other)), ("n", &c.assets)])
        })
        .collect();
    ui.label(RichText::new(tf("conflict.count", &[("n", &list.len())])).color(ui.visuals().warn_fg_color).small())
        .on_hover_text(lines.join("\n"));
}
