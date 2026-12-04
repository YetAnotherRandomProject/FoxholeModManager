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
use crate::thumbs::{Thumb, Thumbs};
use crate::worker::{Emitter, Event, Worker};
use crate::baseassets::BaseAssets;
use std::sync::Arc;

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

/// "Share my sources": the user's sources the main list does not know yet; checked = shared.
struct ShareDialog {
    selected: HashSet<String>,
}

struct LinkDialog {
    key: String,
    mod_name: String,
    paks: Vec<String>,
    search: String,
    input: String,
    error: Option<String>,
}

/// Index of the base game assets, read on first use.
enum BaseLoad {
    Idle,
    Loading,
    Ready(Arc<BaseAssets>),
    Failed(String),
}

/// How an asset of a mod relates to the base game.
#[derive(Clone)]
enum BaseMark {
    /// Not in the base game: the mod adds it.
    New,
    /// Replaces an asset of the base game (its pak), with the same content.
    Same(PathBuf),
    /// Replaces an asset of the base game (its pak) with different content.
    Changed(PathBuf),
}

#[derive(PartialEq, Clone, Copy)]
enum CompareMode {
    SideBySide,
    Wipe,
}

/// One file (.uasset, .uexp...) of the compared asset.
struct CompareFile {
    ext: String,
    mod_size: Option<u64>,
    base_size: Option<u64>,
    same: bool,
}

/// Window comparing the mod's version of an asset with the base game's.
struct Compare {
    /// Display path of the asset.
    title: String,
    /// Path without extension, as in the paks.
    stem: String,
    mod_pak: PathBuf,
    base_pak: PathBuf,
    files: Vec<CompareFile>,
    mode: CompareMode,
    /// Position of the overlay split, 0..1.
    wipe: f32,
    /// Opened from the asset search window (shown there instead of the main window).
    in_search: bool,
}

/// Window searching an asset in every installed mod.
struct AssetSearch {
    query: String,
    include_disabled: bool,
    /// Give the search box the focus on the next frame.
    focus: bool,
}

/// Disabling (or enabling again) assets of a mod that others of the mod depend on.
struct ExcludeDialog {
    key: String,
    pak: usize,
    /// Assets the user picked (paths without extension).
    stems: Vec<String>,
    /// Assets that go with them.
    extra: Vec<String>,
    exclude: bool,
    /// Opened from the asset search window.
    in_search: bool,
}

/// A mod (or manual pak) containing an asset that matches the search.
struct AssetHit {
    owner: String,
    sel: Sel,
    /// Mod key and pak index, for a managed mod (its assets can be disabled).
    pak_ref: Option<(String, usize)>,
    /// The asset is disabled in this mod.
    excluded: bool,
    pak: PathBuf,
    /// Path without extension, as in the pak.
    full: String,
    /// File name in the game folder; None = disabled.
    deployed: Option<String>,
}

/// Selected item of the "My mods" tab.
#[derive(Clone, PartialEq)]
enum Sel {
    Mod(String),
    Manual(String),
}

/// Mod row being dragged in "My mods".
struct DragState {
    key: String,
    /// Pointer offset from the top of the row when the drag started.
    grab: f32,
}

enum Media {
    Loading,
    Ready(Vec<PathBuf>),
    Failed(String),
}

#[derive(Default)]
struct AddSourceDialog {
    input: String,
    name: String,
    author: String,
    description: String,
    error: Option<String>,
    /// Time of the last edit of the address (to wait before fetching the info).
    changed_at: f64,
    /// Source whose info was requested / received.
    requested_key: Option<String>,
    fetched_key: Option<String>,
    loading: bool,
    info_error: Option<String>,
    /// Field filled from the source info (replaced if the address changes), not typed by the user.
    name_auto: bool,
    author_auto: bool,
    description_auto: bool,
}

enum Action {
    /// The user looked at the new files / variants of a mod's source.
    DismissNews(String),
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
    /// Disable (true) or enable again assets of a pak of a mod: key, pak index, stems.
    SetExcluded(String, usize, Vec<String>, bool),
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
    downloads: crate::downloads::Downloads,
    tab: Tab,
    search: String,
    filter: BrowseFilter,
    install: Option<InstallDialog>,
    add_source: Option<AddSourceDialog>,
    link: Option<LinkDialog>,
    share: Option<ShareDialog>,
    confirm: Option<(String, Action)>,
    app_update: Option<AppRelease>,
    /// Selected rows of "My mods" (several with Ctrl / Shift + click).
    mods_sel: Vec<Sel>,
    sel_anchor: Option<Sel>,
    /// Rows currently shown in "My mods", in display order (for Shift + click).
    visible_order: Vec<Sel>,
    browse_sel: Option<String>,
    mods_search: String,
    drag: Option<DragState>,
    /// Identity of the item shown in the detail panel, to reset its view state.
    detail_id: String,
    asset_filter: String,
    gallery_idx: usize,
    /// Full-size image viewer: images of the gallery and the one shown.
    lightbox: Option<(Vec<PathBuf>, usize)>,
    media: HashMap<String, Media>,
    /// Files offered by sources looked at in "Browse" (None = being fetched).
    browse_files: HashMap<String, Option<Result<Release, String>>>,
    /// Which sources offer at least one usable mod file (cached background check).
    source_checks: BTreeMap<String, crate::sourcecheck::Check>,
    thumbs: Thumbs,
    /// Item whose conflicts are shown in the conflicts window.
    conflict_win: Option<Sel>,
    base_assets: BaseLoad,
    /// Asset shown in the comparison window.
    compare: Option<Compare>,
    asset_search: Option<AssetSearch>,
    exclude_dialog: Option<ExcludeDialog>,
    /// References between the assets of a pak, read on demand.
    deps_cache: HashMap<PathBuf, (Option<std::time::SystemTime>, Arc<crate::deps::Deps>)>,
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
        crate::titlebar::apply(cc);
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let catalog = registry::cached(&paths, &registry_urls(&settings));
        let source_checks = crate::sourcecheck::load(&paths);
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
            downloads: Default::default(),
            tab: Tab::Mods,
            search: String::new(),
            filter: BrowseFilter::All,
            install: None,
            add_source: None,
            link: None,
            share: None,
            confirm: None,
            app_update: None,
            mods_sel: vec![],
            sel_anchor: None,
            visible_order: vec![],
            browse_sel: None,
            mods_search: String::new(),
            drag: None,
            detail_id: String::new(),
            asset_filter: String::new(),
            gallery_idx: 0,
            lightbox: None,
            media: HashMap::new(),
            browse_files: HashMap::new(),
            source_checks,
            thumbs: Thumbs::new(cc.egui_ctx.clone()),
            conflict_win: None,
            base_assets: BaseLoad::Idle,
            compare: None,
            asset_search: None,
            exclude_dialog: None,
            deps_cache: HashMap::new(),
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
        self.fill_source_info();
    }

    /// Sources added before the info was fetched automatically (no author or description):
    /// fetch their title, author and description from their page.
    fn fill_source_info(&mut self) {
        let todo: Vec<ModEntry> = lock(&self.shared)
            .user_sources
            .iter()
            .filter(|e| !matches!(e.source, SourceRef::Local { .. }) && (e.author.is_empty() || e.description.is_empty()))
            .cloned()
            .collect();
        if todo.is_empty() {
            return;
        }
        let settings = self.settings.clone();
        let client = self.client.clone();
        self.worker.spawn(t("job.source_info"), move |em| {
            for (i, e) in todo.iter().enumerate() {
                em.progress(Some(i as f32 / todo.len() as f32));
                if let Ok(info) = crate::providers::info::fetch(&e.source, &settings, &client) {
                    em.send(Event::SourceInfoFill(e.key(), info));
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            Ok(None)
        });
    }

    /// Fill the missing fields of a user source. The title is replaced only when the source
    /// never had any info (no author): it was then typed by hand or guessed from a file name.
    fn apply_source_fill(&mut self, key: String, info: crate::providers::info::SourceInfo) {
        let changed = {
            let mut st = lock(&self.shared);
            let Some(e) = st.user_sources.iter_mut().find(|e| e.key() == key) else { return };
            let mut changed = false;
            let new_name = (e.author.is_empty() && !info.name.is_empty() && e.name != info.name).then(|| info.name.clone());
            if let Some(n) = &new_name {
                e.name = n.clone();
                changed = true;
            }
            if e.author.is_empty() && !info.author.is_empty() {
                e.author = info.author;
                changed = true;
            }
            if e.description.is_empty() && !info.description.is_empty() {
                e.description = info.description;
                changed = true;
            }
            if let Some(n) = new_name {
                for m in st.mods.iter_mut().filter(|m| m.key == key) {
                    m.name = n.clone();
                }
            }
            changed
        };
        if changed {
            self.save_state();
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

    /// Check in the background which sources still offer a usable mod.
    fn check_sources(&mut self) {
        let entries = self.all_entries();
        if crate::sourcecheck::stale(&entries, &self.source_checks).is_empty() {
            return;
        }
        let ctx = self.ctx();
        self.worker.spawn(t("job.check_sources"), move |em| {
            let progress = |i: usize, n: usize| em.progress(Some(i as f32 / n.max(1) as f32));
            let checks = crate::sourcecheck::run(&ctx, &entries, &progress);
            em.send(Event::SourceChecks(checks));
            Ok(None)
        });
    }

    /// False when the source is known to offer no usable mod file.
    fn source_ok(&self, key: &str) -> bool {
        self.source_checks.get(key).is_none_or(|c| c.files > 0)
    }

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
            let (n, news) = em.with_report(|rep| manager::check_updates(&ctx, &shared, &keys, &catalog, rep));
            let mut msg = if n == 0 {
                t("msg.no_updates")
            } else {
                tf("msg.updates_found", &[("n", &n)])
            };
            if news > 0 {
                msg.push(' ');
                msg.push_str(&tf("msg.news_found", &[("n", &news)]));
            }
            Ok(Some(msg))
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
                self.reset_base_assets();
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
                Event::Step(id, s) => {
                    let label = self.worker.jobs.get(&id).map(|j| j.label.clone()).unwrap_or_default();
                    self.downloads.apply(id, &label, s);
                }
                Event::Catalog(mods, warnings) => {
                    for w in &warnings {
                        self.log(tf("msg.source_list_error", &[("error", w)]), true);
                    }
                    self.catalog = mods;
                    self.catalog_warnings = warnings;
                    self.check_sources();
                }
                Event::Release(key, r) => {
                    if let Ok(rel) = &r {
                        let files = rel.files.len();
                        let checked = chrono::Utc::now().timestamp();
                        self.source_checks.insert(key.clone(), crate::sourcecheck::Check { checked, files });
                    }
                    if self.browse_files.contains_key(&key) {
                        self.browse_files.insert(key.clone(), Some(r.clone()));
                    }
                    if let Some(d) = &mut self.install
                        && d.entry.key() == key {
                            if let Ok(rel) = &r {
                                preselect(d, rel, &lock(&self.shared));
                            }
                            d.release = Some(r);
                        }
                }
                Event::AppUpdate(r) => self.app_update = r,
                Event::SourceChecks(c) => self.source_checks = c,
                Event::SourceInfo(key, r) => self.apply_source_info(key, r),
                Event::SourceInfoFill(key, info) => self.apply_source_fill(key, info),
                Event::Media(page, r) => {
                    let m = match r {
                        Ok(files) => Media::Ready(files),
                        Err(e) => Media::Failed(e),
                    };
                    self.media.insert(page, m);
                }
                Event::Impact(n) => {
                    self.impact_affected = n;
                    // a game update changes the base assets
                    let outdated = match (&self.base_assets, &self.game) {
                        (BaseLoad::Ready(b), Some(g)) => b.version != g.version_key(),
                        _ => false,
                    };
                    if outdated {
                        self.reset_base_assets();
                    }
                }
                Event::BaseAssets(r) => {
                    self.base_assets = match r {
                        Ok(b) => BaseLoad::Ready(b),
                        Err(e) => BaseLoad::Failed(e),
                    };
                }
                Event::Exit => std::process::exit(0),
                Event::Done(id, r) => {
                    let label = self.worker.jobs.remove(&id).map(|j| j.label).unwrap_or_default();
                    self.downloads.finish_job(id, r.as_ref().err().map(|e| e.as_str()));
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
                    mark_seen: true,
                };
                self.spawn_op(tf("job.installing", &[("name", &name)]), move |ctx, sh, em| {
                    let key = req.entry.key();
                    em.step(manager::Step::Queue(vec![(key.clone(), name.clone())]));
                    em.finish(&key, em.with_report(|rep| manager::install(ctx, sh, req, rep)))?;
                    Ok(Some(tf("msg.installed", &[("name", &name)])))
                });
                self.tab = Tab::Mods;
            }
            Action::DismissNews(key) => {
                if let Some(m) = lock(&self.shared).get_mut(&key) {
                    manager::dismiss_news(m);
                }
                self.save_state();
            }
            Action::Update(key) => {
                let catalog = self.all_entries();
                let name = lock(&self.shared).get(&key).map(|m| m.name.clone()).unwrap_or_default();
                self.spawn_op(tf("job.updating", &[("name", &name)]), move |ctx, sh, em| {
                    em.step(manager::Step::Queue(vec![(key.clone(), name.clone())]));
                    em.finish(&key, em.with_report(|rep| manager::update(ctx, sh, &key, &catalog, rep)))?;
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
                let queue: Vec<(String, String)> = {
                    let st = lock(&self.shared);
                    keys.iter()
                        .map(|k| (k.clone(), st.get(k).map(|m| m.name.clone()).unwrap_or_else(|| k.clone())))
                        .collect()
                };
                self.spawn_op(t("job.update_all"), move |ctx, sh, em| {
                    em.step(manager::Step::Queue(queue));
                    let mut errors = vec![];
                    for k in &keys {
                        let r = em.with_report(|rep| manager::update(ctx, sh, k, &catalog, rep));
                        if let Err(e) = em.finish(k, r) {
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
            Action::SetExcluded(key, i, stems, exclude) => self.spawn_op(t("job.applying"), move |ctx, sh, _| {
                manager::apply(ctx, sh, |st| {
                    if let Some(p) = st.get_mut(&key).and_then(|m| m.paks.get_mut(i)) {
                        p.excluded.retain(|x| !stems.iter().any(|s| s.eq_ignore_ascii_case(x)));
                        if exclude {
                            p.excluded.extend(stems);
                            p.excluded.sort();
                        }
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
                // Already known (main list or own sources): no duplicate, open its mods instead.
                if let Some(existing) = self.all_entries().into_iter().find(|e| e.key() == entry.key()) {
                    let installed = lock(&self.shared).get(&existing.key()).is_some();
                    self.log(tf("msg.source_known", &[("name", &existing.name)]), false);
                    if self.game.is_some() {
                        self.handle(Action::OpenInstall(existing, installed));
                    }
                    return;
                }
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
                    let progress = |dl: crate::http::Dl| {
                        if let crate::http::Dl::Bytes(d, total) = dl {
                            em.progress(total.map(|t| d as f32 / t.max(1) as f32));
                        }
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
            if let Some(line) = self.downloads.status_line() {
                ui.spinner();
                let r = ui.add(egui::Label::new(&line).sense(egui::Sense::click()));
                if let Some(p) = self.downloads.overall() {
                    ui.add(egui::ProgressBar::new(p).desired_width(200.0).show_percentage());
                }
                if r.on_hover_text(t("dl.show")).clicked() {
                    self.downloads.open = !self.downloads.open;
                }
            } else if let Some((_, job)) = self.worker.jobs.iter().next() {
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
                if !self.downloads.batches.is_empty() {
                    ui.toggle_value(&mut self.downloads.open, t("dl.title"));
                }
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
            let with_news: Vec<&InstalledMod> = st.mods.iter().filter(|m| !m.news.is_empty()).collect();
            if !with_news.is_empty() {
                let hover = with_news
                    .iter()
                    .map(|m| format!("{} : {}", m.name, news_lines(&m.news).join(", ")))
                    .collect::<Vec<_>>()
                    .join("
");
                let r = theme::chip(ui, &tf("news.summary", &[("n", &with_news.len())]), theme::ACCENT)
                    .on_hover_text(hover);
                if r.clicked() {
                    let keys: Vec<String> = with_news.iter().map(|m| m.key.clone()).collect();
                    self.select_one(Sel::Mod(keys[0].clone()));
                }
            }
            if ui.button(t("btn.add_mod")).clicked() {
                self.tab = Tab::Browse;
            }
            if ui.button(t("btn.asset_search")).on_hover_text(t("hint.asset_search")).clicked() {
                let query = self.asset_search.take().map(|s| s.query).unwrap_or_default();
                self.asset_search = Some(AssetSearch { query, include_disabled: false, focus: true });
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
            let mut shown = shown_mods.len();
            self.mod_list(ui, &shown_mods, &st, &conflicts);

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

    /// Managed mods, reorderable by drag and drop. While a row is dragged it follows the
    /// pointer and the other rows slide out of its way; the order is applied on release.
    fn mod_list(
        &mut self,
        ui: &mut egui::Ui,
        mods: &[&InstalledMod],
        st: &State,
        conflicts: &BTreeMap<String, Vec<Conflict>>,
    ) {
        if mods.is_empty() {
            return;
        }
        let gap = 6.0;
        let step = theme::ROW_HEIGHT + gap;
        let width = ui.available_width();
        let (block, _) = ui.allocate_exact_size(vec2(width, step * mods.len() as f32 - gap), Sense::hover());
        let ctx = ui.ctx().clone();
        let pointer = ctx.pointer_latest_pos();

        // drag in progress: slot under the pointer, preview order
        let from = self.drag.as_ref().and_then(|d| mods.iter().position(|m| m.key == d.key));
        if from.is_none() {
            self.drag = None;
        }
        let mut order: Vec<usize> = (0..mods.len()).collect();
        let mut drag_y = None;
        if let (Some(d), Some(from), Some(p)) = (&self.drag, from, pointer) {
            let top = (p.y - d.grab).clamp(block.top() - step * 0.5, block.bottom() - theme::ROW_HEIGHT + step * 0.5);
            let slot = (((top - block.top()) / step).round().max(0.0) as usize).min(mods.len() - 1);
            order.remove(from);
            order.insert(slot, from);
            drag_y = Some(top);
            autoscroll(ui, p);
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        }

        let mut drop: Option<usize> = None;
        let mut dragged_row = None;
        for (slot, &i) in order.iter().enumerate() {
            let m = mods[i];
            let id = egui::Id::unique(("mod_row_y", &m.key));
            let target = block.top() + slot as f32 * step;
            let y = match drag_y {
                Some(y) if from == Some(i) => ctx.animate_value_with_time(id, y, 0.0),
                _ => ctx.animate_value_with_time(id, target, 0.16),
            };
            let rect = egui::Rect::from_min_size(pos2(block.left(), y), vec2(width, theme::ROW_HEIGHT));
            if from == Some(i) && self.drag.is_some() {
                // drawn last, on top of the others; leave a placeholder where it will land
                let hole = egui::Rect::from_min_size(pos2(block.left(), target), vec2(width, theme::ROW_HEIGHT));
                ui.painter().rect(
                    hole,
                    CornerRadius::same(2),
                    theme::ACCENT.gamma_multiply(0.06),
                    Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.5)),
                    StrokeKind::Inside,
                );
                dragged_row = Some((slot, m, rect));
                continue;
            }
            let index = st.mods.iter().position(|x| x.key == m.key).unwrap_or(0);
            self.mod_row(ui, rect, index, m, st, conflicts, false);
        }
        if let Some((slot, m, rect)) = dragged_row {
            let index = st.mods.iter().position(|x| x.key == m.key).unwrap_or(0);
            let r = self.mod_row(ui, rect, index, m, st, conflicts, true);
            if r.drag_stopped() || !ctx.input(|i| i.pointer.any_down()) {
                drop = Some(slot);
            }
        }

        if let (Some(slot), Some(from)) = (drop, from) {
            self.drag = None;
            if slot != from {
                // place it relative to its new neighbour in the shown list
                let key = mods[from].key.clone();
                let next = order.get(slot + 1).map(|&i| (mods[i].key.clone(), true));
                let prev = slot.checked_sub(1).map(|s| (mods[order[s]].key.clone(), false));
                if let Some((target, above)) = next.or(prev) {
                    self.actions.push(Action::Reorder(key, target, above));
                }
            }
        }
        if self.drag.is_some() {
            ctx.request_repaint();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mod_row(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        index: usize,
        m: &InstalledMod,
        st: &State,
        conflicts: &BTreeMap<String, Vec<Conflict>>,
        lifted: bool,
    ) -> egui::Response {
        let selected = self.mods_sel.contains(&Sel::Mod(m.key.clone()));
        let resp = ui.interact(rect, egui::Id::unique(("mod_row", &m.key)), Sense::click_and_drag());
        if resp.drag_started()
            && let Some(p) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos())
        {
            self.drag = Some(DragState { key: m.key.clone(), grab: p.y - rect.top() });
        }
        if lifted {
            // shadow under the lifted row
            ui.painter().rect_filled(rect.translate(vec2(0.0, 6.0)).expand(2.0), CornerRadius::same(4), Color32::from_black_alpha(90));
        }
        row_background(ui, rect, selected || lifted, resp.hovered() || lifted, false);
        if resp.clicked() {
            self.click_select(Sel::Mod(m.key.clone()), click_modifiers(ui));
        }

        let affected = m.paks.iter().filter(|p| !p.impact.changed.is_empty()).count();
        let n_conflicts = conflict_count(m, conflicts, st);
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(("mod_row_ui", &m.key))
                .max_rect(rect.shrink2(vec2(10.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        // nothing drawn outside the row
        child.set_clip_rect(rect.shrink(1.0).intersect(ui.clip_rect()));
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
        // mods of a multi-mod source, shown after the badges and cut to the room left
        let mut sub_mods: Option<(String, String)> = None;
        if m.paks.len() > 1 {
            let on: Vec<String> = m.paks.iter().filter(|p| p.enabled).map(|p| pak_title(&p.name)).collect();
            let all: Vec<String> = m.paks.iter().map(|p| pak_title(&p.name)).collect();
            theme::chip(ui, &tf("detail.mods_enabled", &[("n", &on.len()), ("total", &m.paks.len())]), theme::TEXT_WEAK)
                .on_hover_text(all.join("\n"));
            sub_mods = Some((on.join(" · "), all.join("\n")));
        }
        if let Some(u) = &m.update {
            theme::chip(ui, &tf("badge.update", &[("version", &u.version)]), theme::INFO);
        }
        if m.attention.is_some() {
            theme::chip(ui, &t("badge.attention"), theme::WARN);
        }
        if !m.news.is_empty() {
            let hover = news_lines(&m.news).join("\n");
            if theme::chip(ui, &tf("badge.news", &[("n", &m.news.len())]), theme::ACCENT)
                .on_hover_text(hover)
                .clicked()
            {
                self.select_one(Sel::Mod(m.key.clone()));
            }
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
        if let Some((text, all)) = sub_mods {
            let reserve = if m.update.is_some() { 120.0 } else { 0.0 };
            let w = (ui.available_width() - reserve).max(0.0);
            ui.allocate_ui(vec2(w, theme::ROW_HEIGHT), |ui| {
                ui.add(egui::Label::new(theme::weak(text).small()).selectable(false).truncate())
                    .on_hover_text(all);
            });
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if m.update.is_some() && ui.button(t("btn.update")).clicked() {
                self.actions.push(Action::Update(m.key.clone()));
            }
        });
        if lifted { resp } else { resp.on_hover_text_at_pointer(t("hint.drag")) }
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
            if !m.news.is_empty() {
                theme::banner(ui, theme::ACCENT, |ui| {
                    ui.label(theme::semibold(t("news.title"), 14.0));
                    if !m.news.variants.is_empty() {
                        ui.label(theme::weak(t("news.variants")).small());
                        for v in &m.news.variants {
                            let desc = entry
                                .variants
                                .iter()
                                .find(|d| d.id == v.id)
                                .map(|d| d.description.clone())
                                .unwrap_or_default();
                            ui.horizontal_wrapped(|ui| {
                                theme::chip(ui, &t("news.new"), theme::ACCENT);
                                ui.label(&v.name);
                                if !desc.is_empty() {
                                    ui.label(theme::weak(desc).small());
                                }
                            });
                        }
                    }
                    if !m.news.files.is_empty() {
                        ui.label(theme::weak(t("news.files")).small());
                        for f in &m.news.files {
                            ui.horizontal_wrapped(|ui| {
                                theme::chip(ui, &t("news.new"), theme::ACCENT);
                                ui.label(&f.name);
                            });
                        }
                    }
                    ui.horizontal(|ui| {
                        if theme::primary(ui, &t("news.review")).clicked() {
                            self.actions.push(Action::OpenInstall(entry.clone(), true));
                        }
                        if ui.button(t("news.dismiss")).on_hover_text(t("news.dismiss_hint")).clicked() {
                            self.actions.push(Action::DismissNews(m.key.clone()));
                        }
                    });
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
            let sel = Sel::Mod(m.key.clone());
            let groups = self.conflict_groups(&sel, st, conflicts);
            self.conflicts_summary(ui, &sel, &groups);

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
                    if !p.excluded.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(tf("detail.excluded_count", &[("n", &p.excluded.len())])).color(theme::ACCENT));
                            if ui.small_button(t("btn.include_all")).clicked() {
                                self.request_exclude(&m.key, j, p.excluded.clone(), false, false);
                            }
                        });
                    }
                    let pak_conflicts = p.deployed.as_ref().and_then(|d| conflicts.get(d));
                    let notes = asset_notes(pak_conflicts, &own, st);
                    let ctl = PakCtl { key: m.key.clone(), pak: j, excluded: p.excluded.iter().map(|x| x.to_lowercase()).collect() };
                    self.assets_view(ui, &format!("{}#{j}", m.key), &p.stored, &p.impact, &notes, Some(&ctl));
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
            let sel = Sel::Manual(name.to_string());
            let groups = self.conflict_groups(&sel, st, conflicts);
            self.conflicts_summary(ui, &sel, &groups);
            theme::section(ui, &t("detail.files"));
            self.asset_filter_box(ui);
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                impact_label(ui, &mp.impact);
                let notes = asset_notes(list, &HashSet::from([name.to_string()]), st);
                let pak = self.pak_file(st, name).unwrap_or_default();
                self.assets_view(ui, name, &pak, &mp.impact, &notes, None);
            });
        });
    }

    /// File in the game folder (or parked copy) -> pak file on disk.
    fn pak_file(&self, st: &State, file: &str) -> Option<PathBuf> {
        for m in &st.mods {
            if let Some(p) = m.paks.iter().find(|p| p.deployed.as_deref() == Some(file)) {
                return Some(p.stored.clone());
            }
        }
        let mp = st.manual.get(file)?;
        if mp.parked {
            Some(self.paths.parked_dir().join(file))
        } else {
            self.game.as_ref().map(|g| g.paks_dir().join(file))
        }
    }

    /// Conflicts of the selected item, grouped by the other mod.
    fn conflict_groups(&self, sel: &Sel, st: &State, conflicts: &BTreeMap<String, Vec<Conflict>>) -> Vec<ConflictGroup> {
        let (own, pairs): (HashSet<String>, Vec<(String, &Conflict)>) = match sel {
            Sel::Mod(k) => {
                let Some(m) = st.get(k) else { return vec![] };
                let own: HashSet<String> = m.paks.iter().filter_map(|p| p.deployed.clone()).collect();
                let pairs = own
                    .iter()
                    .flat_map(|d| conflicts.get(d).into_iter().flatten().map(move |c| (d.clone(), c)))
                    .collect();
                (own, pairs)
            }
            Sel::Manual(n) => {
                let parked = st.manual.get(n).is_none_or(|m| m.parked);
                let pairs = if parked {
                    vec![]
                } else {
                    conflicts.get(n).into_iter().flatten().map(|c| (n.clone(), c)).collect()
                };
                (HashSet::from([n.clone()]), pairs)
            }
        };
        let side = |file: &str, display: &str| -> Option<(PathBuf, String)> {
            let pak = self.pak_file(st, file)?;
            let full = full_stem(impact_of(st, file)?, display)?;
            Some((pak, full))
        };
        let mut map: BTreeMap<String, ConflictGroup> = BTreeMap::new();
        for (mine, c) in pairs {
            if own.contains(&c.other) {
                continue;
            }
            let (id, name, mod_key) = owner(st, &c.other);
            let g = map.entry(id).or_insert_with(|| ConflictGroup { name, mod_key, wins: c.wins, assets: vec![] });
            for a in &c.assets {
                if !g.assets.iter().any(|x| x.name.eq_ignore_ascii_case(a)) {
                    g.assets.push(SharedAsset { name: a.clone(), mine: side(&mine, a), theirs: side(&c.other, a) });
                }
            }
        }
        let mut v: Vec<ConflictGroup> = map.into_values().collect();
        for g in &mut v {
            g.assets.sort_by(|a, b| a.name.cmp(&b.name));
        }
        v.sort_by(|a, b| b.assets.len().cmp(&a.assets.len()).then_with(|| a.name.cmp(&b.name)));
        v
    }

    /// Short conflict summary in the detail panel; the full view is a separate window.
    fn conflicts_summary(&mut self, ui: &mut egui::Ui, sel: &Sel, groups: &[ConflictGroup]) {
        theme::section(ui, &format!("{} ({})", t("detail.conflicts"), groups.len()));
        if groups.is_empty() {
            ui.label(theme::weak(t("detail.no_conflicts")));
            return;
        }
        for g in groups.iter().take(6) {
            ui.horizontal(|ui| {
                let n = g.assets.len();
                if g.wins {
                    ui.label(RichText::new("▲").color(theme::OK));
                    ui.label(tf("conflict.summary_wins", &[("other", &g.name), ("n", &n)]));
                } else {
                    ui.label(RichText::new("▼").color(theme::WARN));
                    ui.label(tf("conflict.summary_loses", &[("other", &g.name), ("n", &n)]));
                }
            });
        }
        if groups.len() > 6 {
            ui.label(theme::weak(tf("conflict.more", &[("n", &(groups.len() - 6))])));
        }
        if theme::primary(ui, &t("btn.manage_conflicts")).clicked() {
            self.conflict_win = Some(sel.clone());
        }
    }

    fn conflicts_window(&mut self, ctx: &egui::Context) {
        let Some(sel) = self.conflict_win.clone() else { return };
        let st = lock(&self.shared).clone();
        let conflicts = manager::conflicts(&st);
        let (this_name, this_key) = match &sel {
            Sel::Mod(k) => match st.get(k) {
                Some(m) => (m.name.clone(), Some(k.clone())),
                None => {
                    self.conflict_win = None;
                    return;
                }
            },
            Sel::Manual(n) => (n.clone(), None),
        };
        let groups = self.conflict_groups(&sel, &st, &conflicts);
        let pos = |k: &str| st.mods.iter().position(|m| m.key == k).map_or(0, |i| i + 1);
        // A real OS window (egui viewport), not a panel inside the main window.
        let builder = egui::ViewportBuilder::default()
            .with_title(tf("conflicts.title", &[("name", &this_name)]))
            .with_inner_size([900.0, 680.0])
            .with_min_inner_size([520.0, 360.0]);
        let close = ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("conflicts_window"), builder, |ui, _| {
            let frame = egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::same(16));
            egui::CentralPanel::default().frame(frame).show(ui, |ui| {
                ui.label(theme::display(tf("conflicts.title", &[("name", &this_name)]), 20.0).color(theme::TEXT));
                ui.label(theme::weak(t("conflicts.explain")));
                if groups.is_empty() {
                    ui.add_space(8.0);
                    ui.label(t("detail.no_conflicts"));
                    return;
                }
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for (gi, g) in groups.iter().enumerate() {
                        theme::card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let (winner, loser) = if g.wins { (&this_name, &g.name) } else { (&g.name, &this_name) };
                            ui.horizontal(|ui| {
                                if g.wins {
                                    theme::chip(ui, &t("conflict.this_wins"), theme::OK);
                                } else {
                                    theme::chip(ui, &t("conflict.this_loses"), theme::WARN);
                                }
                                ui.add(egui::Label::new(theme::semibold(&g.name, 15.5)).truncate());
                            });
                            ui.label(tf(
                                "conflict.used",
                                &[("winner", winner), ("loser", loser), ("n", &g.assets.len())],
                            ));
                            ui.horizontal_wrapped(|ui| {
                                if let (Some(me), Some(other)) = (&this_key, &g.mod_key) {
                                    ui.label(theme::weak(tf(
                                        "conflict.positions",
                                        &[("this", &this_name), ("a", &pos(me)), ("other", &g.name), ("b", &pos(other))],
                                    )));
                                }
                            });
                            ui.horizontal_wrapped(|ui| {
                                match (&this_key, &g.mod_key) {
                                    (Some(me), Some(other)) => {
                                        let (key, above) = if g.wins { ("btn.place_below", false) } else { ("btn.place_above", true) };
                                        if ui.button(tf(key, &[("this", &this_name), ("other", &g.name)])).clicked() {
                                            self.actions.push(Action::Reorder(me.clone(), other.clone(), above));
                                        }
                                    }
                                    (_, None) => {
                                        ui.label(theme::weak(tf("conflict.manual_hint", &[("other", &g.name)])));
                                    }
                                    (None, Some(_)) => {
                                        ui.label(theme::weak(t("conflict.import_hint")));
                                    }
                                }
                                if let Some(other) = &g.mod_key
                                    && ui.button(tf("btn.open_mod", &[("other", &g.name)])).clicked()
                                {
                                    self.select_one(Sel::Mod(other.clone()));
                                    self.tab = Tab::Mods;
                                }
                            });
                            egui::CollapsingHeader::new(tf("conflict.shared_assets", &[("n", &g.assets.len())]))
                                .id_salt(("conflict_assets", gi, &g.name))
                                .default_open(g.assets.len() <= 6)
                                .show(ui, |ui| {
                                    egui::Grid::new(("conflict_grid", gi, &g.name))
                                        .num_columns(3)
                                        .spacing([16.0, 14.0])
                                        .striped(false)
                                        .show(ui, |ui| {
                                            ui.label(theme::weak(t("conflict.col_asset")).small());
                                            ui.label(theme::weak(&this_name).small());
                                            ui.label(theme::weak(&g.name).small());
                                            ui.end_row();
                                            for a in g.assets.iter().take(300) {
                                                ui.label(RichText::new(&a.name).monospace().size(12.0));
                                                self.thumb_cell(ui, a.mine.as_ref(), g.wins);
                                                self.thumb_cell(ui, a.theirs.as_ref(), !g.wins);
                                                ui.end_row();
                                            }
                                        });
                                    if g.assets.len() > 300 {
                                        ui.label(theme::weak(tf("detail.assets_more", &[("n", &(g.assets.len() - 300))])));
                                    }
                                });
                        });
                        ui.add_space(4.0);
                    }
                });
            });
            ui.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape))
        });
        if close {
            self.conflict_win = None;
        }
    }

    /// One side of a shared asset in the conflicts window: preview + "used" marker.
    fn thumb_cell(&mut self, ui: &mut egui::Ui, side: Option<&(PathBuf, String)>, used: bool) {
        ui.vertical(|ui| {
            match side {
                Some((pak, stem)) => self.thumb(ui, pak, stem, 72.0, used),
                None => {
                    ui.label(theme::weak("—"));
                }
            }
            if used {
                ui.label(RichText::new(t("conflict.in_use")).small().color(theme::OK));
            } else {
                ui.label(RichText::new(t("conflict.ignored")).small().color(theme::TEXT_WEAK));
            }
        });
    }

    /// Texture preview of an asset (spinner while decoding, nothing if it is not a texture).
    fn thumb(&mut self, ui: &mut egui::Ui, pak: &std::path::Path, stem: &str, size: f32, highlight: bool) {
        match self.thumbs.get(pak, stem) {
            Thumb::Pending => {
                ui.add_sized([size, size], egui::Spinner::new().size(size.min(18.0)));
            }
            Thumb::None => {
                ui.add_sized([size, size], egui::Label::new(theme::weak("—")))
                    .on_hover_text(t("asset.not_image"));
            }
            Thumb::Ready { tex, info } => {
                let tex = tex.clone();
                let info = info.clone();
                let tsize = tex.size_vec2();
                let scale = size / tsize.x.max(tsize.y).max(1.0);
                let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
                checkerboard(ui, rect);
                let img = egui::Rect::from_center_size(rect.center(), tsize * scale);
                ui.painter().image(tex.id(), img, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                let stroke = if highlight { Stroke::new(2.0, theme::OK) } else { Stroke::new(1.0, theme::BORDER) };
                ui.painter().rect_stroke(rect, CornerRadius::same(2), stroke, StrokeKind::Outside);
                resp.on_hover_ui(|ui| {
                    let s = tsize * (256.0 / tsize.x.max(tsize.y));
                    let (r, _) = ui.allocate_exact_size(s, Sense::hover());
                    checkerboard(ui, r);
                    ui.painter().image(tex.id(), r, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    ui.label(theme::weak(info));
                });
            }
        }
    }

    fn asset_filter_box(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::TextEdit::singleline(&mut self.asset_filter)
                .hint_text(t("detail.filter_assets"))
                .desired_width(f32::INFINITY),
        );
    }

    /// Assets of a pak with their previews: folder tree, or a flat list when filtering.
    fn assets_view(
        &mut self,
        ui: &mut egui::Ui,
        id: &str,
        pak: &std::path::Path,
        imp: &Impact,
        notes: &HashMap<String, (String, Color32)>,
        ctl: Option<&PakCtl>,
    ) {
        // display stem -> full stem in the pak
        let mut stems: Vec<(String, String)> = imp
            .assets
            .keys()
            .map(|a| (manager::asset_stem(a), a.rsplit_once('.').map_or(a.as_str(), |(s, _)| s).to_string()))
            .collect();
        stems.sort();
        stems.dedup_by(|a, b| a.0 == b.0);
        let changed: HashSet<String> = imp.changed.iter().map(|a| manager::asset_stem(a).to_lowercase()).collect();
        let note = |stem: &str| -> Option<(String, Color32)> {
            let k = stem.to_lowercase();
            if changed.contains(&k) {
                return Some((t("asset.game_changed"), theme::WARN));
            }
            notes.get(&k).cloned()
        };
        // full stem (lowercase) -> files of the asset in the pak, with their fingerprint
        let mut files: HashMap<String, Vec<(&String, &String)>> = HashMap::new();
        for (path, fp) in &imp.assets {
            let stem = path.rsplit_once('.').map_or(path.as_str(), |(s, _)| s).to_lowercase();
            files.entry(stem).or_default().push((path, fp));
        }
        let base = self.base_index();
        match &self.base_assets {
            BaseLoad::Loading => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(theme::weak(t("asset.base_loading")).small());
                });
            }
            BaseLoad::Failed(e) => {
                ui.label(theme::weak(t("asset.base_failed")).small()).on_hover_text(e);
            }
            _ => {}
        }
        let mark = |full: &str| -> Option<BaseMark> {
            let b = base.as_ref()?;
            let Some(bp) = b.pak_of(full) else { return Some(BaseMark::New) };
            let same = files
                .get(&full.to_lowercase())
                .is_some_and(|fs| fs.iter().all(|(p, fp)| b.file(p).is_some_and(|f| &f.fingerprint == *fp)));
            let bp = bp.to_path_buf();
            Some(if same { BaseMark::Same(bp) } else { BaseMark::Changed(bp) })
        };
        let q = self.asset_filter.trim().to_lowercase();
        if !q.is_empty() {
            let found: Vec<&(String, String)> = stems.iter().filter(|s| s.0.to_lowercase().contains(&q)).collect();
            ui.label(theme::weak(tf("detail.assets", &[("n", &found.len())])).small());
            for (display, full) in found.into_iter().take(300) {
                self.asset_line(ui, pak, display, display, full, note(display), mark(full), ctl);
            }
            return;
        }
        egui::CollapsingHeader::new(tf("detail.assets", &[("n", &stems.len())]))
            .id_salt(("assets", id))
            .default_open(stems.len() <= 12)
            .show(ui, |ui| {
                let tree = AssetNode::build(&stems);
                self.asset_tree(ui, &tree, id, pak, &note, &mark, ctl);
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn asset_tree(
        &mut self,
        ui: &mut egui::Ui,
        node: &AssetNode,
        id: &str,
        pak: &std::path::Path,
        note: &dyn Fn(&str) -> Option<(String, Color32)>,
        mark: &dyn Fn(&str) -> Option<BaseMark>,
        ctl: Option<&PakCtl>,
    ) {
        for (name, child) in &node.dirs {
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
                .default_open(c.count <= 12)
                .show(ui, |ui| {
                    if let Some(ctl) = ctl {
                        let all = c.all_full();
                        let all_off = all.iter().all(|f| ctl.excluded.contains(&f.to_lowercase()));
                        let (key, exclude) = if all_off { ("btn.include_folder", false) } else { ("btn.exclude_folder", true) };
                        if ui.small_button(t(key)).clicked() {
                            let stems = all.into_iter().filter(|f| ctl.excluded.contains(&f.to_lowercase()) != exclude).collect();
                            self.request_exclude(&ctl.key, ctl.pak, stems, exclude, false);
                        }
                    }
                    self.asset_tree(ui, c, id, pak, note, mark, ctl)
                });
        }
        for (name, display, full) in &node.files {
            self.asset_line(ui, pak, name, display, full, note(display), mark(full), ctl).on_hover_text(display);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn asset_line(
        &mut self,
        ui: &mut egui::Ui,
        pak: &std::path::Path,
        text: &str,
        display: &str,
        full: &str,
        note: Option<(String, Color32)>,
        mark: Option<BaseMark>,
        ctl: Option<&PakCtl>,
    ) -> egui::Response {
        let excluded = ctl.is_some_and(|c| c.excluded.contains(&full.to_lowercase()));
        ui.horizontal(|ui| {
            if let Some(ctl) = ctl {
                let mut on = !excluded;
                if ui.checkbox(&mut on, "").on_hover_text(t("hint.asset_toggle")).changed() {
                    self.request_exclude(&ctl.key, ctl.pak, vec![full.to_string()], !on, false);
                }
            }
            // before -> after, when the mod replaces a texture of the game
            let is_image = matches!(self.thumbs.get(pak, full), Thumb::Ready { .. });
            if let (true, Some(BaseMark::Changed(bp))) = (is_image, &mark) {
                self.thumb(ui, bp, full, 40.0, false);
                ui.label(theme::weak("→"));
            }
            self.thumb(ui, pak, full, 40.0, false);
            let color = if note.as_ref().is_some_and(|(_, c)| *c == theme::WARN) { theme::WARN } else { theme::TEXT };
            ui.vertical(|ui| {
                if excluded {
                    let r = ui.label(RichText::new(text).monospace().size(12.5).strikethrough().color(theme::TEXT_WEAK));
                    ui.label(RichText::new(t("asset.excluded")).small().color(theme::ACCENT));
                    return r;
                }
                let r = ui.label(RichText::new(text).monospace().size(12.5).color(color));
                if let Some((n, c)) = note {
                    ui.label(RichText::new(n).small().color(c));
                }
                ui.horizontal(|ui| {
                    let base_pak = match &mark {
                        Some(BaseMark::New) => {
                            ui.label(RichText::new(t("asset.base_new")).small().color(theme::INFO));
                            None
                        }
                        Some(BaseMark::Same(bp)) => {
                            ui.label(RichText::new(t("asset.base_same")).small().color(theme::TEXT_WEAK));
                            Some(bp)
                        }
                        Some(BaseMark::Changed(bp)) => {
                            ui.label(RichText::new(t("asset.base_changed")).small().color(theme::TEXT_WEAK));
                            Some(bp)
                        }
                        None => None,
                    };
                    if let Some(bp) = base_pak
                        && ui.small_button(t("btn.compare")).on_hover_text(t("hint.compare")).clicked()
                    {
                        self.open_compare(pak, bp, full, display, false);
                    }
                });
                r
            })
            .inner
        })
        .inner
    }

    /// References between the assets of a pak (read once).
    fn deps_of(&mut self, pak: &std::path::Path) -> Arc<crate::deps::Deps> {
        let modified = std::fs::metadata(pak).and_then(|m| m.modified()).ok();
        if let Some((t, d)) = self.deps_cache.get(pak)
            && *t == modified
        {
            return d.clone();
        }
        let d = Arc::new(crate::deps::Deps::read(pak).unwrap_or_default());
        self.deps_cache.insert(pak.to_path_buf(), (modified, d.clone()));
        d
    }

    /// Disable (or enable again) assets of a pak; asks first when other assets of the mod
    /// depend on them (or they depend on disabled ones).
    fn request_exclude(&mut self, key: &str, pak: usize, stems: Vec<String>, exclude: bool, in_search: bool) {
        if stems.is_empty() {
            return;
        }
        let Some(p) = lock(&self.shared).get(key).and_then(|m| m.paks.get(pak)).cloned() else { return };
        let deps = self.deps_of(&p.stored);
        let base = self.base_index();
        let replaces_original = |s: &str| base.as_ref().is_some_and(|b| b.pak_of(s).is_some());
        let excluded: HashSet<String> = p.excluded.iter().map(|x| x.to_lowercase()).collect();
        let extra = if exclude {
            deps.broken_by_excluding(&stems, &excluded, replaces_original)
        } else {
            deps.needed_by_including(&stems, &excluded, replaces_original)
        };
        let picked: HashSet<String> = stems.iter().map(|s| s.to_lowercase()).collect();
        // back to the case used in the pak
        let mut extra: Vec<String> = p
            .impact
            .assets
            .keys()
            .map(|a| manager::stem_of(a).to_string())
            .filter(|s| extra.contains(&s.to_lowercase()) && !picked.contains(&s.to_lowercase()))
            .collect();
        extra.sort();
        extra.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        if extra.is_empty() {
            self.actions.push(Action::SetExcluded(key.to_string(), pak, stems, exclude));
        } else {
            self.exclude_dialog = Some(ExcludeDialog { key: key.to_string(), pak, stems, extra, exclude, in_search });
        }
    }

    fn exclude_window(&mut self, ctx: &egui::Context, in_search: bool) {
        let Some(d) = self.exclude_dialog.take() else { return };
        if d.in_search != in_search {
            self.exclude_dialog = Some(d);
            return;
        }
        let stored = lock(&self.shared).get(&d.key).and_then(|m| m.paks.get(d.pak)).map(|p| p.stored.clone());
        let mut choice: Option<Option<bool>> = None; // Some(Some(all)) / Some(None) = cancel
        let r = egui::Modal::new(egui::Id::unique(("exclude", in_search))).show(ctx, |ui| {
            ui.set_max_width(560.0);
            let (title, explain) = if d.exclude {
                ("excl.title_exclude", "excl.explain_exclude")
            } else {
                ("excl.title_include", "excl.explain_include")
            };
            ui.label(theme::display(t(title), 17.0).color(theme::TEXT));
            ui.add_space(4.0);
            ui.label(t(explain));
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for x in &d.extra {
                    ui.horizontal(|ui| {
                        if let Some(pak) = &stored {
                            self.thumb(ui, pak, x, 32.0, false);
                        }
                        ui.label(RichText::new(manager::asset_stem(x)).monospace().size(12.0));
                    });
                }
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                let (all, only) = if d.exclude {
                    ("excl.exclude_all", "excl.exclude_only")
                } else {
                    ("excl.include_all", "excl.include_only")
                };
                if theme::primary(ui, &tf(all, &[("n", &d.extra.len())])).clicked() {
                    choice = Some(Some(true));
                }
                if theme::tinted(ui, &t(only), theme::WARN).clicked() {
                    choice = Some(Some(false));
                }
                if ui.button(t("btn.cancel")).clicked() {
                    choice = Some(None);
                }
            });
        });
        match choice {
            Some(Some(all)) => {
                let mut stems = d.stems.clone();
                if all {
                    stems.extend(d.extra.iter().cloned());
                }
                self.actions.push(Action::SetExcluded(d.key.clone(), d.pak, stems, d.exclude));
            }
            Some(None) => {}
            None if r.should_close() => {}
            None => self.exclude_dialog = Some(d),
        }
    }

    /// Base game asset index; starts reading it on first use.
    fn base_index(&mut self) -> Option<Arc<BaseAssets>> {
        match &self.base_assets {
            BaseLoad::Ready(b) => Some(b.clone()),
            BaseLoad::Idle => {
                let g = self.game.clone()?;
                self.base_assets = BaseLoad::Loading;
                self.worker.spawn(t("job.base_index"), move |em| {
                    let r = BaseAssets::load(&g).map(Arc::new).map_err(|e| format!("{e:#}"));
                    em.send(Event::BaseAssets(r));
                    Ok(None)
                });
                None
            }
            BaseLoad::Loading | BaseLoad::Failed(_) => None,
        }
    }

    /// The game changed: read its assets again on next use.
    fn reset_base_assets(&mut self) {
        if let BaseLoad::Ready(b) = &self.base_assets {
            for p in b.paks() {
                self.thumbs.forget(p);
            }
        }
        self.base_assets = BaseLoad::Idle;
    }

    fn open_compare(
        &mut self,
        mod_pak: &std::path::Path,
        base_pak: &std::path::Path,
        stem: &str,
        display: &str,
        in_search: bool,
    ) {
        let BaseLoad::Ready(base) = &self.base_assets else { return };
        let prefix = format!("{}.", stem.to_lowercase());
        let ext_of = |path: &str| -> Option<String> {
            let rest = path.to_lowercase().strip_prefix(&prefix)?.to_string();
            (!rest.contains('/')).then_some(rest)
        };
        // extension -> (size, fingerprint) in the mod
        let mut mine: BTreeMap<String, (u64, String)> = BTreeMap::new();
        if let Ok(idx) = crate::pak::read_index(mod_pak) {
            for e in &idx.entries {
                if let Some(ext) = ext_of(&e.path) {
                    mine.insert(ext, (e.uncompressed_size, e.fingerprint()));
                }
            }
        }
        let mut exts: Vec<String> = mine.keys().cloned().collect();
        for ext in ["uasset", "uexp", "ubulk", "umap", "uptnl"] {
            if !exts.iter().any(|e| e == ext) && base.file(&format!("{stem}.{ext}")).is_some() {
                exts.push(ext.to_string());
            }
        }
        let files = exts
            .into_iter()
            .map(|ext| {
                let b = base.file(&format!("{stem}.{ext}"));
                let m = mine.get(&ext);
                CompareFile {
                    same: matches!((m, b), (Some((_, fp)), Some(b)) if *fp == b.fingerprint),
                    mod_size: m.map(|(s, _)| *s),
                    base_size: b.map(|b| b.size),
                    ext,
                }
            })
            .collect();
        self.compare = Some(Compare {
            title: display.to_string(),
            stem: stem.to_string(),
            mod_pak: mod_pak.to_path_buf(),
            base_pak: base_pak.to_path_buf(),
            files,
            mode: CompareMode::SideBySide,
            wipe: 0.5,
            in_search,
        });
    }

    /// Mod version of an asset next to the base game's: images and files.
    fn compare_window(&mut self, ctx: &egui::Context, in_search: bool) {
        if self.compare.as_ref().is_none_or(|c| c.in_search != in_search) {
            return;
        }
        let Some(mut c) = self.compare.take() else { return };
        const SIZE: usize = 1024;
        let screen = ctx.content_rect();
        let mut close = false;
        let r = egui::Modal::new(egui::Id::unique("compare")).show(ctx, |ui| {
            let width = (screen.width() * 0.86).min(1500.0);
            ui.set_width(width);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(theme::display(t("compare.title"), 18.0).color(theme::TEXT));
                    ui.add(egui::Label::new(RichText::new(&c.title).monospace().size(12.5).color(theme::TEXT_WEAK)).truncate());
                });
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    if theme::icon_button(ui, Icon::Close, &t("detail.close")).clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(6.0);

            let mod_thumb = self.thumbs.get_sized(&c.mod_pak, &c.stem, SIZE);
            let mod_img = match mod_thumb {
                Thumb::Ready { tex, info } => Some(Some((tex.clone(), info.clone()))),
                Thumb::None => Some(None),
                Thumb::Pending => None,
            };
            let base_thumb = self.thumbs.get_sized(&c.base_pak, &c.stem, SIZE);
            let base_img = match base_thumb {
                Thumb::Ready { tex, info } => Some(Some((tex.clone(), info.clone()))),
                Thumb::None => Some(None),
                Thumb::Pending => None,
            };
            let images = !matches!((&mod_img, &base_img), (Some(None), Some(None)));
            let area_h = (screen.height() * 0.86 - 260.0).clamp(180.0, 900.0);

            if images {
                ui.horizontal(|ui| {
                    for (mode, key) in [(CompareMode::SideBySide, "compare.side_by_side"), (CompareMode::Wipe, "compare.wipe")] {
                        if theme::tab(ui, c.mode == mode, &t(key)).clicked() {
                            c.mode = mode;
                        }
                    }
                });
                ui.add_space(4.0);
                let both = match (&mod_img, &base_img) {
                    (Some(Some(m)), Some(Some(b))) => Some((m.clone(), b.clone())),
                    _ => None,
                };
                match (c.mode, both) {
                    (CompareMode::Wipe, Some((m, b))) => {
                        let (rect, resp) = ui.allocate_exact_size(vec2(width, area_h), Sense::click_and_drag());
                        checkerboard(ui, rect);
                        let fit = |tex: &egui::TextureHandle| {
                            let s = tex.size_vec2();
                            let k = (rect.width() / s.x).min(rect.height() / s.y);
                            egui::Rect::from_center_size(rect.center(), s * k)
                        };
                        let uv = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        if let Some(p) = resp.interact_pointer_pos() {
                            c.wipe = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                        }
                        let split = rect.left() + rect.width() * c.wipe;
                        let right = egui::Rect::from_min_max(pos2(split, rect.top()), rect.max);
                        let left = egui::Rect::from_min_max(rect.min, pos2(split, rect.bottom()));
                        ui.painter().with_clip_rect(right).image(b.0.id(), fit(&b.0), uv, Color32::WHITE);
                        ui.painter().with_clip_rect(left).image(m.0.id(), fit(&m.0), uv, Color32::WHITE);
                        ui.painter().line_segment([pos2(split, rect.top()), pos2(split, rect.bottom())], Stroke::new(2.0, theme::ACCENT));
                        let label = |pos: egui::Pos2, align: egui::Align2, text: &str| {
                            let g = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(12.0), Color32::WHITE);
                            let r = align.anchor_size(pos, g.size()).expand(4.0);
                            ui.painter().rect_filled(r, CornerRadius::same(2), Color32::from_black_alpha(170));
                            ui.painter().galley(r.min + vec2(4.0, 4.0), g, Color32::WHITE);
                        };
                        label(rect.left_top() + vec2(8.0, 8.0), egui::Align2::LEFT_TOP, &t("compare.mod"));
                        label(rect.right_top() + vec2(-8.0, 8.0), egui::Align2::RIGHT_TOP, &t("compare.base"));
                        resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                        ui.label(theme::weak(t("compare.wipe_hint")).small());
                    }
                    _ => {
                        let w = (width - 12.0) / 2.0;
                        ui.horizontal_top(|ui| {
                            for (title, img) in [(t("compare.mod"), &mod_img), (t("compare.base"), &base_img)] {
                                ui.vertical(|ui| {
                                    ui.set_width(w);
                                    ui.label(theme::semibold(title, 13.5));
                                    let (rect, _) = ui.allocate_exact_size(vec2(w, area_h), Sense::hover());
                                    match img {
                                        Some(Some((tex, info))) => {
                                            checkerboard(ui, rect);
                                            let s = tex.size_vec2();
                                            let k = (rect.width() / s.x).min(rect.height() / s.y);
                                            let r = egui::Rect::from_center_size(rect.center(), s * k);
                                            let uv = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                                            ui.painter().image(tex.id(), r, uv, Color32::WHITE);
                                            ui.painter().rect_stroke(rect, CornerRadius::same(2), Stroke::new(1.0, theme::BORDER), StrokeKind::Outside);
                                            ui.label(theme::weak(info).small());
                                        }
                                        Some(None) => {
                                            ui.painter().rect_filled(rect, CornerRadius::same(2), theme::SURFACE_HI);
                                            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, t("asset.not_image"), egui::FontId::proportional(13.0), theme::TEXT_WEAK);
                                        }
                                        None => {
                                            ui.painter().rect_filled(rect, CornerRadius::same(2), theme::SURFACE_HI);
                                            ui.put(egui::Rect::from_center_size(rect.center(), vec2(24.0, 24.0)), egui::Spinner::new());
                                        }
                                    }
                                });
                            }
                        });
                    }
                }
            } else {
                ui.label(theme::weak(t("asset.not_image")));
            }

            ui.add_space(8.0);
            theme::section(ui, &t("compare.files"));
            if !c.files.is_empty() && c.files.iter().all(|f| f.same) {
                ui.label(RichText::new(t("compare.identical")).color(theme::WARN));
            }
            egui::Grid::new("compare_files").num_columns(4).spacing([24.0, 4.0]).show(ui, |ui| {
                ui.label(theme::weak(t("compare.col_file")).small());
                ui.label(theme::weak(t("compare.mod")).small());
                ui.label(theme::weak(t("compare.base")).small());
                ui.label("");
                ui.end_row();
                for f in &c.files {
                    ui.label(RichText::new(format!(".{}", f.ext)).monospace());
                    ui.label(f.mod_size.map_or_else(|| t("compare.missing"), crate::downloads::size));
                    ui.label(f.base_size.map_or_else(|| t("compare.missing"), crate::downloads::size));
                    if f.same {
                        ui.label(RichText::new(t("compare.same")).color(theme::TEXT_WEAK));
                    } else if f.mod_size.is_some() && f.base_size.is_some() {
                        ui.label(RichText::new(t("compare.different")).color(theme::ACCENT));
                    } else {
                        ui.label("");
                    }
                    ui.end_row();
                }
            });
        });
        if !(close || r.should_close()) {
            self.compare = Some(c);
        }
    }

    /// Mods and manual paks containing assets whose path contains `q` (lowercase),
    /// by asset: (display stem, hits in load order, the one used in game first).
    fn search_assets(&self, st: &State, q: &str, include_disabled: bool) -> Vec<(String, Vec<AssetHit>)> {
        type Src<'a> = (String, Sel, Option<(String, usize)>, PathBuf, Option<String>, &'a Impact, &'a [String]);
        let mut paks: Vec<Src> = vec![];
        for m in &st.mods {
            for (j, p) in m.paks.iter().enumerate() {
                if p.deployed.is_some() || include_disabled {
                    let r = Some((m.key.clone(), j));
                    paks.push((m.name.clone(), Sel::Mod(m.key.clone()), r, p.stored.clone(), p.deployed.clone(), &p.impact, &p.excluded));
                }
            }
        }
        for (name, mp) in &st.manual {
            if (!mp.parked || include_disabled)
                && let Some(pak) = self.pak_file(st, name)
            {
                let deployed = (!mp.parked).then(|| name.clone());
                paks.push((name.clone(), Sel::Manual(name.clone()), None, pak, deployed, &mp.impact, &[]));
            }
        }
        // lowercase display stem -> (display stem, hits)
        let mut by_asset: BTreeMap<String, (String, Vec<AssetHit>)> = BTreeMap::new();
        for (owner, sel, pak_ref, pak, deployed, imp, excluded_list) in paks {
            for a in imp.assets.keys() {
                let display = manager::asset_stem(a);
                if !display.to_lowercase().contains(q) {
                    continue;
                }
                let e = by_asset.entry(display.to_lowercase()).or_insert_with(|| (display.clone(), vec![]));
                if e.1.iter().any(|h| h.pak == pak) {
                    continue; // another file (.uexp...) of the same asset
                }
                let full = manager::stem_of(a).to_string();
                let excluded = excluded_list.iter().any(|x| x.eq_ignore_ascii_case(&full));
                let deployed = deployed.clone().filter(|_| !excluded);
                e.1.push(AssetHit { owner: owner.clone(), sel: sel.clone(), pak_ref: pak_ref.clone(), excluded, pak: pak.clone(), full, deployed });
            }
        }
        let mut out: Vec<(String, Vec<AssetHit>)> = by_asset.into_values().collect();
        for (_, hits) in &mut out {
            // the game loads the paks by name: the last one wins
            hits.sort_by(|a, b| match (&a.deployed, &b.deployed) {
                (Some(x), Some(y)) => y.to_lowercase().cmp(&x.to_lowercase()),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.owner.cmp(&b.owner),
            });
        }
        out
    }

    /// Search an asset in every installed mod: which mods touch it, which one is used.
    fn asset_search_window(&mut self, ctx: &egui::Context) {
        let Some(mut search) = self.asset_search.take() else { return };
        const MAX: usize = 200;
        let st = lock(&self.shared).clone();
        let q = search.query.trim().to_lowercase();
        let results = if q.chars().count() >= 2 { self.search_assets(&st, &q, search.include_disabled) } else { vec![] };
        let base = self.base_index();
        let builder = egui::ViewportBuilder::default()
            .with_title(t("asearch.title"))
            .with_inner_size([960.0, 720.0])
            .with_min_inner_size([560.0, 380.0]);
        let close = ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("asset_search_window"), builder, |ui, _| {
            let vctx = ui.ctx().clone();
            let frame = egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::same(16));
            egui::CentralPanel::default().frame(frame).show(ui, |ui| {
                ui.label(theme::display(t("asearch.title"), 20.0).color(theme::TEXT));
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut search.query)
                            .hint_text(t("asearch.hint"))
                            .desired_width(420.0),
                    );
                    if search.focus {
                        r.request_focus();
                        search.focus = false;
                    }
                    if !search.query.is_empty() && theme::icon_button(ui, Icon::Close, "").clicked() {
                        search.query.clear();
                    }
                    ui.checkbox(&mut search.include_disabled, t("asearch.include_disabled"));
                });
                if q.chars().count() < 2 {
                    ui.add_space(8.0);
                    ui.label(theme::weak(t("asearch.empty_query")));
                    return;
                }
                if results.is_empty() {
                    ui.add_space(8.0);
                    ui.label(theme::weak(t("asearch.none")));
                    return;
                }
                // per mod: number of matching assets
                let mut per_mod: BTreeMap<String, (Sel, usize)> = BTreeMap::new();
                for (_, hits) in &results {
                    for h in hits {
                        per_mod.entry(h.owner.clone()).or_insert_with(|| (h.sel.clone(), 0)).1 += 1;
                    }
                }
                ui.label(theme::weak(tf("asearch.summary", &[("n", &results.len()), ("m", &per_mod.len())])));
                ui.horizontal_wrapped(|ui| {
                    for (owner, (sel, n)) in &per_mod {
                        if theme::chip(ui, &format!("{owner}  {n}"), theme::ACCENT).on_hover_text(t("asearch.open")).clicked() {
                            self.select_one(sel.clone());
                            self.tab = Tab::Mods;
                        }
                    }
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for (display, hits) in results.iter().take(MAX) {
                        theme::card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let used = hits.first().filter(|h| h.deployed.is_some()).map(|h| h.owner.clone());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(display).monospace().size(12.5));
                                let first = &hits[0];
                                match base.as_ref().map(|b| b.pak_of(&first.full)) {
                                    Some(Some(bp)) => {
                                        ui.label(RichText::new(t("asset.base_changed")).small().color(theme::TEXT_WEAK));
                                        let bp = bp.to_path_buf();
                                        if ui.small_button(t("btn.compare")).on_hover_text(t("hint.compare")).clicked() {
                                            self.open_compare(&first.pak, &bp, &first.full, display, true);
                                        }
                                    }
                                    Some(None) => {
                                        ui.label(RichText::new(t("asset.base_new")).small().color(theme::INFO));
                                    }
                                    None => {}
                                }
                            });
                            for (hi, h) in hits.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    let is_used = hi == 0 && h.deployed.is_some();
                                    self.thumb(ui, &h.pak, &h.full, 48.0, is_used);
                                    ui.vertical(|ui| {
                                        if ui.link(&h.owner).on_hover_text(t("asearch.open")).clicked() {
                                            self.select_one(h.sel.clone());
                                            self.tab = Tab::Mods;
                                        }
                                        let (text, color) = if h.excluded {
                                            (t("asearch.excluded"), theme::ACCENT)
                                        } else if h.deployed.is_none() {
                                            (t("asearch.disabled"), theme::TEXT_WEAK)
                                        } else if is_used {
                                            (t("conflict.in_use"), theme::OK)
                                        } else {
                                            let other = used.clone().unwrap_or_default();
                                            (tf("asearch.overridden", &[("other", &other)]), theme::WARN)
                                        };
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(text).small().color(color));
                                            if let Some((key, j)) = &h.pak_ref {
                                                let label = if h.excluded { "btn.include_here" } else { "btn.exclude_here" };
                                                if ui.small_button(t(label)).on_hover_text(t("hint.asset_toggle")).clicked() {
                                                    self.request_exclude(key, *j, vec![h.full.clone()], !h.excluded, true);
                                                }
                                            }
                                        });
                                    });
                                });
                            }
                        });
                        ui.add_space(4.0);
                    }
                    if results.len() > MAX {
                        ui.label(theme::weak(tf("detail.assets_more", &[("n", &(results.len() - MAX))])));
                    }
                });
            });
            self.compare_window(&vctx, true);
            self.exclude_window(&vctx, true);
            let compare_open = self.compare.is_some() || self.exclude_dialog.is_some();
            ui.input(|i| i.viewport().close_requested() || (!compare_open && i.key_pressed(egui::Key::Escape)))
        });
        if close {
            if self.compare.as_ref().is_some_and(|c| c.in_search) {
                self.compare = None;
            }
            if self.exclude_dialog.as_ref().is_some_and(|d| d.in_search) {
                self.exclude_dialog = None;
            }
        } else {
            self.asset_search = Some(search);
        }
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
            self.lightbox = Some((files.clone(), idx));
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

    /// Image viewer: previous / next with the arrows (buttons or keyboard), thumbnails to jump.
    fn lightbox_window(&mut self, ctx: &egui::Context) {
        let Some((files, mut idx)) = self.lightbox.clone() else { return };
        let n = files.len();
        if n == 0 {
            self.lightbox = None;
            return;
        }
        idx = idx.min(n - 1);
        // keyboard navigation (consumed so nothing else reacts to it)
        let (left, right) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight),
            )
        });
        if n > 1 && left {
            idx = (idx + n - 1) % n;
        }
        if n > 1 && right {
            idx = (idx + 1) % n;
        }
        let screen = ctx.content_rect();
        let mut close = false;
        let r = egui::Modal::new(egui::Id::unique("lightbox")).show(ctx, |ui| {
            // fixed viewing area, so the window does not jump from one image to the next
            let thumbs_h = if n > 1 { 72.0 } else { 0.0 };
            let area = vec2(screen.width() * 0.86, (screen.height() * 0.86 - 60.0 - thumbs_h).max(200.0));
            ui.horizontal(|ui| {
                ui.label(theme::semibold(format!("{} / {}", idx + 1, n), 14.0).color(theme::TEXT_WEAK));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(ui, Icon::Close, &t("detail.close")).clicked() {
                        close = true;
                    }
                });
            });
            let (rect, _) = ui.allocate_exact_size(area, Sense::hover());
            ui.put(rect, egui::Image::new(file_uri(&files[idx])).max_size(area).maintain_aspect_ratio(true));
            if n > 1 {
                for (side, icon) in [(-1i32, Icon::ChevronLeft), (1, Icon::ChevronRight)] {
                    let x = if side < 0 { rect.left() + 30.0 } else { rect.right() - 30.0 };
                    let b = egui::Rect::from_center_size(pos2(x, rect.center().y), vec2(48.0, 64.0));
                    let resp = ui.interact(b, egui::Id::unique(("lightbox_nav", side)), Sense::click());
                    let alpha = if resp.hovered() { 210 } else { 140 };
                    ui.painter().rect_filled(b, CornerRadius::same(3), Color32::from_black_alpha(alpha));
                    theme::paint_icon(ui, b.shrink2(vec2(16.0, 22.0)), icon, Color32::WHITE);
                    if resp.clicked() {
                        idx = if side < 0 { (idx + n - 1) % n } else { (idx + 1) % n };
                    }
                }
                ui.add_space(6.0);
                egui::ScrollArea::horizontal().id_salt("lightbox_thumbs").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (i, f) in files.iter().enumerate() {
                            let r = ui.add(
                                egui::Image::new(file_uri(f))
                                    .fit_to_exact_size(vec2(96.0, 60.0))
                                    .corner_radius(CornerRadius::same(2))
                                    .sense(Sense::click()),
                            );
                            let (w, color) = if i == idx { (2.0, theme::ACCENT) } else if r.hovered() { (1.0, theme::TEXT_WEAK) } else { (1.0, theme::BORDER) };
                            ui.painter().rect_stroke(r.rect, CornerRadius::same(2), Stroke::new(w, color), StrokeKind::Outside);
                            if r.clicked() {
                                idx = i;
                            }
                            if i == idx && (left || right) {
                                r.scroll_to_me(Some(Align::Center));
                            }
                        }
                    });
                });
            }
        });
        if close || r.should_close() {
            self.lightbox = None;
        } else {
            self.lightbox = Some((files, idx));
        }
        // the panel gallery follows the viewer
        self.gallery_idx = idx;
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
                self.add_source = Some(AddSourceDialog::default());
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
                // sources without any usable mod are not offered (unless installed or added by the user)
                if !inst && !e.user && !self.source_ok(&key) {
                    continue;
                }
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
                    if !self.source_ok(&key) {
                        theme::chip(ui, &t("browse.no_valid_mod"), theme::WARN).on_hover_text(t("hint.no_valid_mod"));
                    }
                    if !e.variants.is_empty() {
                        theme::chip(ui, &tf("browse.variants", &[("n", &e.variants.len())]), theme::TEXT_WEAK);
                    } else if let Some(c) = self.source_checks.get(&key).filter(|c| c.files > 1) {
                        theme::chip(ui, &tf("browse.files", &[("n", &c.files)]), theme::TEXT_WEAK)
                            .on_hover_text(t("hint.browse_files"));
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
            if e.variants.is_empty() {
                self.browse_files_ui(ui, &e);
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
    /// Files offered by a source without declared variants (fetched when first shown).
    fn browse_files_ui(&mut self, ui: &mut egui::Ui, e: &ModEntry) {
        let key = e.key();
        if !self.browse_files.contains_key(&key) {
            self.browse_files.insert(key.clone(), None);
            self.fetch_release(e.clone());
        }
        match self.browse_files.get(&key).cloned().flatten() {
            None => {
                theme::section(ui, &t("detail.files"));
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(theme::weak(t("install.loading")));
                });
            }
            Some(Err(err)) => {
                theme::section(ui, &t("detail.files"));
                ui.label(RichText::new(first_line(&err)).color(theme::WARN)).on_hover_text(err);
            }
            Some(Ok(rel)) => {
                theme::section(ui, &tf("detail.source_files", &[("n", &rel.files.len())]));
                if rel.files.is_empty() {
                    ui.label(RichText::new(t("install.no_valid_files")).color(theme::WARN));
                }
                if rel.files.len() > 1 {
                    ui.label(theme::weak(t("hint.browse_files")).small());
                }
                for f in &rel.files {
                    theme::card().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.add(egui::Label::new(theme::semibold(&f.name, 13.5)).truncate());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if let Some(u) = &f.updated {
                                    ui.label(theme::weak(u).small());
                                }
                                let size = f.size_label();
                                if !size.is_empty() {
                                    ui.label(theme::weak(size));
                                }
                            });
                        });
                    });
                }
            }
        }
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
            ui.heading(t("settings.share"));
            ui.label(theme::weak(t("settings.share_hint")));
            let shareable = self.shareable_sources();
            if ui
                .add_enabled(!shareable.is_empty(), egui::Button::new(tf("btn.share_sources", &[("n", &shareable.len())])))
                .clicked()
            {
                self.share = Some(ShareDialog { selected: shareable.iter().map(|e| e.key()).collect() });
            }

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
        let news = lock(&self.shared).get(&d.entry.key()).map(|m| m.news.clone()).unwrap_or_default();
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
                            if rel.files.is_empty() {
                                ui.label(RichText::new(t("install.no_valid_files")).color(theme::WARN));
                            } else {
                                ui.label(t("install.pick_files"));
                            }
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
                                    if news.files.iter().any(|n| n.id == f.id) {
                                        theme::chip(ui, &t("news.new"), theme::ACCENT);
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
                                        if news.variants.iter().any(|n| n.id == v.id) {
                                            theme::chip(ui, &t("news.new"), theme::ACCENT);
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
        let catalog: Vec<ModEntry> = self.all_entries().into_iter().filter(|e| self.source_ok(&e.key())).collect();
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
        if self.add_source.is_none() {
            return;
        }
        let now = ctx.input(|i| i.time);
        let mut fetch: Option<SourceRef> = None;
        let known: HashMap<String, ModEntry> = self.all_entries().into_iter().map(|e| (e.key(), e)).collect();
        let installed: HashSet<String> = lock(&self.shared).mods.iter().map(|m| m.key.clone()).collect();
        let mut open_existing: Option<(ModEntry, bool)> = None;
        let Some(d) = &mut self.add_source else { return };
        let mut open = true;
        let mut result: Option<(ModEntry, bool)> = None;
        egui::Window::new(t("add.title"))
            .open(&mut open)
            .collapsible(false)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.label(t("add.hint"));
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut d.input)
                            .hint_text("https://author.itch.io/mod")
                            .desired_width(380.0),
                    );
                    if r.changed() {
                        d.changed_at = now;
                        d.error = None;
                    }
                    if ui.button(t("btn.browse_file")).clicked()
                        && let Some(p) = rfd::FileDialog::new().add_filter("Mod", &["pak", "zip"]).pick_file()
                    {
                        d.input = p.display().to_string();
                        d.changed_at = 0.0;
                    }
                });
                let parsed = SourceRef::parse(&d.input);
                let existing = parsed.as_ref().ok().and_then(|s| known.get(&s.key()));
                if let Some(e) = existing {
                    let inst = installed.contains(&e.key());
                    theme::banner(ui, theme::INFO, |ui| {
                        ui.label(theme::semibold(tf("add.known", &[("name", &e.name)]), 14.5));
                        ui.label(theme::weak(if inst { t("add.known_installed") } else { t("add.known_hint") }));
                        let label = if inst { t("btn.choose_variants") } else { t("add.download_mods") };
                        if ui.add_enabled(self.game.is_some(), egui::Button::new(theme::semibold(label, 14.5).color(Color32::from_rgb(0x1a, 0x12, 0x05))).fill(theme::ACCENT)).clicked() {
                            open_existing = Some((e.clone(), inst));
                        }
                    });
                    return;
                }
                if let Ok(s) = &parsed {
                    ui.horizontal(|ui| {
                        ui.label(theme::weak(tf("add.detected", &[("kind", &s.kind())])));
                        if d.loading {
                            ui.spinner();
                            ui.label(theme::weak(t("add.fetching")));
                        } else if let Some(e) = &d.info_error {
                            ui.label(RichText::new(t("add.info_failed")).color(theme::WARN)).on_hover_text(e);
                        } else if d.fetched_key.as_deref() == Some(s.key().as_str()) {
                            ui.label(RichText::new(t("add.info_found")).color(theme::OK));
                        }
                    });
                    // fetch the info once the address stopped changing for a moment
                    let key = s.key();
                    if d.requested_key.as_deref() != Some(key.as_str()) {
                        if now - d.changed_at > 0.6 {
                            d.requested_key = Some(key);
                            d.loading = true;
                            d.info_error = None;
                            fetch = Some(s.clone());
                        } else {
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
                        }
                    }
                }
                ui.add_space(4.0);
                egui::Grid::new("add_source_fields").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label(t("add.name"));
                    if ui
                        .add(egui::TextEdit::singleline(&mut d.name).hint_text(t("add.name_hint")).desired_width(340.0))
                        .changed()
                    {
                        d.name_auto = false;
                    }
                    ui.end_row();
                    ui.label(t("add.author"));
                    if ui.add(egui::TextEdit::singleline(&mut d.author).desired_width(340.0)).changed() {
                        d.author_auto = false;
                    }
                    ui.end_row();
                    ui.label(t("add.description"));
                    if ui
                        .add(egui::TextEdit::multiline(&mut d.description).desired_rows(2).desired_width(340.0))
                        .changed()
                    {
                        d.description_auto = false;
                    }
                    ui.end_row();
                });
                if let Some(e) = &d.error {
                    ui.label(RichText::new(e).color(theme::ERROR));
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let mut submit = |install: bool| match SourceRef::parse(&d.input) {
                        Ok(source) => {
                            let name = if d.name.trim().is_empty() { default_name(&source) } else { d.name.trim().to_string() };
                            result = Some((
                                ModEntry {
                                    id: String::new(),
                                    name,
                                    author: d.author.trim().to_string(),
                                    description: d.description.trim().to_string(),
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
                    if theme::primary(ui, &t("btn.add_and_install")).clicked() {
                        submit(true);
                    }
                    if ui.button(t("btn.add")).clicked() {
                        submit(false);
                    }
                });
            });
        if let Some((entry, reselect)) = open_existing {
            self.add_source = None;
            self.actions.push(Action::OpenInstall(entry, reselect));
        } else if let Some((entry, install)) = result {
            self.add_source = None;
            self.actions.push(Action::AddSource(entry, install));
        } else if !open {
            self.add_source = None;
        } else if let Some(source) = fetch {
            let settings = self.settings.clone();
            let client = self.client.clone();
            self.worker.spawn(t("job.source_info"), move |em| {
                let key = source.key();
                let r = crate::providers::info::fetch(&source, &settings, &client).map_err(|e| format!("{e:#}"));
                em.send(Event::SourceInfo(key, r));
                Ok(None)
            });
        }
    }

    /// Fill the empty (or still automatic) fields of "Add a source" with the fetched info.
    fn apply_source_info(&mut self, key: String, r: Result<crate::providers::info::SourceInfo, String>) {
        let Some(d) = &mut self.add_source else { return };
        if d.requested_key.as_deref() != Some(key.as_str()) {
            return; // the address changed since
        }
        d.loading = false;
        match r {
            Ok(info) => {
                d.fetched_key = Some(key);
                for (field, auto, value) in [
                    (&mut d.name, &mut d.name_auto, info.name),
                    (&mut d.author, &mut d.author_auto, info.author),
                    (&mut d.description, &mut d.description_auto, info.description),
                ] {
                    if !value.is_empty() && (*auto || field.trim().is_empty()) {
                        *field = value;
                        *auto = true;
                    }
                }
            }
            Err(e) => d.info_error = Some(e),
        }
    }

    /// Sources added by the user that the source lists do not know, and that can be shared
    /// (local files are not: their path is private and useless to others).
    fn shareable_sources(&self) -> Vec<ModEntry> {
        let known: HashSet<String> = self.catalog.iter().map(|e| e.key()).collect();
        lock(&self.shared)
            .user_sources
            .iter()
            .filter(|e| !known.contains(&e.key()) && !matches!(e.source, SourceRef::Local { .. }))
            .cloned()
            .collect()
    }

    fn share_window(&mut self, ctx: &egui::Context) {
        if self.share.is_none() {
            return;
        }
        let sources = self.shareable_sources();
        let Some(d) = &mut self.share else { return };
        let mut open = true;
        let mut submit = false;
        let mut cancel = false;
        egui::Window::new(t("share.title"))
            .open(&mut open)
            .collapsible(false)
            .default_width(620.0)
            .show(ctx, |ui| {
                ui.label(t("share.hint"));
                ui.add_space(4.0);
                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    for e in &sources {
                        let key = e.key();
                        let on = d.selected.contains(&key);
                        ui.horizontal(|ui| {
                            if theme::toggle(ui, on, "").clicked() {
                                if on {
                                    d.selected.remove(&key);
                                } else {
                                    d.selected.insert(key.clone());
                                }
                            }
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(theme::semibold(&e.name, 14.5));
                                    if !e.author.is_empty() {
                                        ui.label(theme::weak(tf("browse.by", &[("author", &e.author)])));
                                    }
                                    if !matches!(e.source, SourceRef::Itch { .. }) {
                                        theme::chip(ui, &t("share.manual_review"), theme::TEXT_WEAK)
                                            .on_hover_text(t("share.manual_review_hint"));
                                    }
                                });
                                ui.label(theme::weak(share_url(&e.source)).small());
                            });
                        });
                        ui.add_space(2.0);
                    }
                });
                ui.separator();
                ui.label(theme::weak(t("share.how")).small());
                let n = d.selected.len();
                if n > SHARE_MAX {
                    ui.label(RichText::new(tf("share.too_many", &[("n", &SHARE_MAX)])).color(theme::WARN));
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            (1..=SHARE_MAX).contains(&n),
                            egui::Button::new(theme::semibold(tf("btn.share_open_issue", &[("n", &n)]), 14.5).color(Color32::from_rgb(0x1a, 0x12, 0x05)))
                                .fill(theme::ACCENT),
                        )
                        .clicked()
                    {
                        submit = true;
                    }
                    if ui.button(t("btn.cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
        if submit {
            let chosen: Vec<ModEntry> = sources.into_iter().filter(|e| d.selected.contains(&e.key())).collect();
            self.share = None;
            match share_issue_url(&chosen) {
                Ok(url) => {
                    self.log(t("msg.share_opened"), false);
                    self.actions.push(Action::OpenUrl(url));
                }
                Err(e) => self.log(format!("{e:#}"), true),
            }
        } else if !open || cancel {
            self.share = None;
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
        self.thumbs.poll(&ctx);

        let bar = egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::symmetric(12, 4));
        egui::Panel::top("top").frame(bar).show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::symmetric(14, 6)))
            .show(ui, |ui| self.status_bar(ui));
        if self.downloads.open && !self.downloads.batches.is_empty() {
            let retry = egui::Panel::bottom("downloads")
                .resizable(true)
                .default_size(260.0)
                .size_range(120.0..=700.0)
                .frame(egui::Frame::new().fill(theme::SURFACE).inner_margin(egui::Margin::symmetric(14, 8)))
                .show(ui, |ui| self.downloads.ui(ui))
                .inner;
            for key in retry {
                if lock(&self.shared).get(&key).is_some() {
                    self.actions.push(Action::Update(key));
                }
            }
        }

        let modal_open =
            self.confirm.is_some() || self.lightbox.is_some() || self.compare.is_some() || self.exclude_dialog.is_some();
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
        self.share_window(&ctx);
        self.confirm_window(&ctx);
        self.conflicts_window(&ctx);
        self.lightbox_window(&ctx);
        self.compare_window(&ctx, false);
        self.exclude_window(&ctx, false);
        self.asset_search_window(&ctx);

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

/// Scroll the list when a dragged row is near its top or bottom edge.
fn autoscroll(ui: &egui::Ui, pos: egui::Pos2) {
    let clip = ui.clip_rect();
    let edge = 40.0;
    // positive delta = content moves down = view scrolls up
    if pos.y < clip.top() + edge {
        ui.scroll_with_delta(vec2(0.0, 8.0));
    } else if pos.y > clip.bottom() - edge {
        ui.scroll_with_delta(vec2(0.0, -8.0));
    }
}

/// Conflicts of one mod (all its paks) with another mod / pak.
struct ConflictGroup {
    name: String,
    /// Installed mod owning the other pak (None = manual pak).
    mod_key: Option<String>,
    /// This mod is loaded after the other one: its assets are used.
    wins: bool,
    assets: Vec<SharedAsset>,
}

struct SharedAsset {
    /// Display path (`UI/Menus/Foo`).
    name: String,
    /// (pak file, full stem in the pak) on each side, for previews.
    mine: Option<(PathBuf, String)>,
    theirs: Option<(PathBuf, String)>,
}

fn owner(st: &State, file: &str) -> (String, String, Option<String>) {
    for m in &st.mods {
        if m.paks.iter().any(|p| p.deployed.as_deref() == Some(file)) {
            return (format!("mod:{}", m.key), m.name.clone(), Some(m.key.clone()));
        }
    }
    (format!("pak:{file}"), file.to_string(), None)
}

fn impact_of<'a>(st: &'a State, file: &str) -> Option<&'a Impact> {
    for m in &st.mods {
        if let Some(p) = m.paks.iter().find(|p| p.deployed.as_deref() == Some(file)) {
            return Some(&p.impact);
        }
    }
    st.manual.get(file).map(|m| &m.impact)
}

/// Path in the pak (without extension) of a display stem.
fn full_stem(imp: &Impact, display: &str) -> Option<String> {
    imp.assets
        .keys()
        .find(|k| manager::asset_stem(k).eq_ignore_ascii_case(display))
        .map(|k| k.rsplit_once('.').map_or(k.as_str(), |(s, _)| s).to_string())
}

/// Number of other mods / paks a mod conflicts with (cheap, for the list).
fn conflict_count(m: &InstalledMod, conflicts: &BTreeMap<String, Vec<Conflict>>, st: &State) -> usize {
    let own: HashSet<&str> = m.paks.iter().filter_map(|p| p.deployed.as_deref()).collect();
    own.iter()
        .filter_map(|d| conflicts.get(*d))
        .flatten()
        .filter(|c| !own.contains(c.other.as_str()))
        .map(|c| owner(st, &c.other).0)
        .collect::<HashSet<_>>()
        .len()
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

/// Transparent-background pattern behind texture previews.
fn checkerboard(ui: &egui::Ui, rect: egui::Rect) {
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, Color32::from_gray(38));
    let cell = 8.0;
    let (nx, ny) = ((rect.width() / cell).ceil() as i32, (rect.height() / cell).ceil() as i32);
    for y in 0..ny {
        for x in 0..nx {
            if (x + y) % 2 == 0 {
                let min = rect.min + vec2(x as f32 * cell, y as f32 * cell);
                p.rect_filled(egui::Rect::from_min_size(min, vec2(cell, cell)), CornerRadius::ZERO, Color32::from_gray(52));
            }
        }
    }
}

#[derive(Default)]
struct AssetNode {
    dirs: BTreeMap<String, AssetNode>,
    /// (file name, display stem, full stem in the pak)
    files: Vec<(String, String, String)>,
    count: usize,
}

/// A managed mod's pak shown in the asset explorer, whose assets can be disabled.
struct PakCtl {
    key: String,
    pak: usize,
    /// Disabled assets, lower-case paths without extension.
    excluded: HashSet<String>,
}

impl AssetNode {
    /// Full stems of every asset below this folder.
    fn all_full(&self) -> Vec<String> {
        let mut out: Vec<String> = self.files.iter().map(|(_, _, f)| f.clone()).collect();
        for d in self.dirs.values() {
            out.extend(d.all_full());
        }
        out
    }

    fn build(stems: &[(String, String)]) -> Self {
        let mut root = Self::default();
        for (s, full) in stems {
            let parts: Vec<&str> = s.split('/').collect();
            let mut n = &mut root;
            n.count += 1;
            for d in &parts[..parts.len() - 1] {
                n = n.dirs.entry((*d).to_string()).or_default();
                n.count += 1;
            }
            n.files.push((parts[parts.len() - 1].to_string(), s.clone(), full.clone()));
        }
        root
    }
}

/// At most this many sources per issue (the GitHub action processes no more).
const SHARE_MAX: usize = 25;

/// Public address of a source, as written in the issue.
fn share_url(s: &SourceRef) -> String {
    match s {
        SourceRef::Itch { url } | SourceRef::Url { url } => url.clone(),
        SourceRef::Github { repo, .. } => format!("https://github.com/{repo}"),
        SourceRef::Local { .. } => String::new(),
    }
}

/// "New issue" page of the project, pre-filled with the sources to share. The marker and
/// the JSON block are read by .github/workflows/share-sources.yml.
fn share_issue_url(sources: &[ModEntry]) -> anyhow::Result<String> {
    let cell = |s: &str| s.replace('|', "/").replace(['\n', '\r'], " ");
    let mut body = String::from("<!-- fmm-share-sources v1 -->\n");
    body.push_str(&t("share.issue_intro"));
    body.push_str("\n\n| Mod | Author | Page |\n|---|---|---|\n");
    for e in sources {
        body.push_str(&format!("| {} | {} | {} |\n", cell(&e.name), cell(&e.author), share_url(&e.source)));
    }
    let data = serde_json::json!({
        "sources": sources
            .iter()
            .map(|e| serde_json::json!({ "url": share_url(&e.source), "name": e.name, "author": e.author }))
            .collect::<Vec<_>>()
    });
    body.push_str(&format!(
        "\n<details><summary>Data for the bot</summary>\n\n```json\n{}\n```\n</details>\n\n_Foxhole Mod Manager v{}_\n",
        serde_json::to_string(&data)?,
        env!("CARGO_PKG_VERSION")
    ));
    let title = format!("[Sources] {}", sources.iter().map(|e| e.name.as_str()).take(3).collect::<Vec<_>>().join(", "));
    let base = format!("https://github.com/{}/{}/issues/new", crate::config::REPO_OWNER, crate::config::REPO_NAME);
    let url = reqwest::Url::parse_with_params(&base, &[("title", title.as_str()), ("body", body.as_str())])?;
    Ok(url.to_string())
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
/// One line per new variant / file, for tooltips.
fn news_lines(n: &crate::state::News) -> Vec<String> {
    n.variants
        .iter()
        .map(|v| tf("news.variant_line", &[("name", &v.name)]))
        .chain(n.files.iter().map(|f| tf("news.file_line", &[("name", &f.name)])))
        .collect()
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_issue_has_marker_and_json() {
        let e = |name: &str, source: SourceRef| ModEntry {
            id: String::new(),
            name: name.into(),
            author: "A | B".into(),
            description: String::new(),
            source,
            tags: vec![],
            variants: vec![],
            user: true,
        };
        let url = share_issue_url(&[
            e("Kos Edit", SourceRef::Itch { url: "https://knight-of-science.itch.io/wolfgang-ix-map-mod-kos-edit".into() }),
            e("Repo", SourceRef::Github { repo: "someone/repo".into(), assets: None }),
        ])
        .unwrap();
        let parsed = reqwest::Url::parse(&url).unwrap();
        let body: String = parsed.query_pairs().find(|(k, _)| k == "body").unwrap().1.into_owned();
        assert!(body.starts_with("<!-- fmm-share-sources v1 -->"));
        let json = body.split("```json\n").nth(1).unwrap().split("\n```").next().unwrap();
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(v["sources"][1]["url"], "https://github.com/someone/repo");
        assert!(body.contains("| A / B |"));
        if let Ok(out) = std::env::var("FMM_SHARE_BODY_OUT") {
            std::fs::write(out, &body).unwrap();
        }
    }
}
