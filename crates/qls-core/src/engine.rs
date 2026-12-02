//! The application engine shared by every front end (desktop UI, HTTP API, MCP):
//! a queue of generation jobs executed one at a time against sd-server, with truthful
//! progress, cancellation, automatic VRAM mitigation, and gallery persistence.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use image::GrayImage;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast};

use crate::bbox;
use crate::config::{AppConfig, ExternalEngine, LoraEntry};
use crate::diagnostics::{GpuInfo, query_gpus};
use crate::enhancer;
use crate::error::{AppError, AppResult, ErrorCode, translate_generation_failure};
use crate::geometry::Size;
use crate::imaging::{self, LoadedImage};
use crate::lora::{self, AppliedLora};
use crate::paths;
use crate::pipeline;
use crate::planner::{self, GenerationRequest, Mode, OutputFormat, Plan, PlanInputs, ResolutionMode, ResolvedMode};
use crate::process::{BackendStage, ServerManager, ServerState};
use crate::sdcpp::{
    BackendJobStatus, CancelOutcome, Capabilities, SdcppClient, TextGenDone, TextGenRequest, TextUsage,
    UpscaleRequest,
};
use crate::store::{
    GenerationRecord, InputRecord, PipelineRecord, ReferenceRecord, Store, new_id, now_rfc3339,
};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    StartingBackend,
    Preparing,
    /// The prompt enhancer is writing the prompt (`JobView::enhanced_prompt` grows).
    EnhancingPrompt,
    Running,
    Saving,
    Done,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

/// A LoRA as the app lists it.
#[derive(Debug, Clone, Serialize)]
pub struct LoraView {
    #[serde(flatten)]
    pub entry: LoraEntry,
    /// Kokon's copy is in the LoRA folder.
    pub available: bool,
}

/// Settings of a LoRA to change; missing fields stay as they are.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LoraPatch {
    pub name: Option<String>,
    pub weight: Option<f32>,
    pub trigger_words: Option<String>,
    pub on_by_default: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobView {
    pub id: String,
    pub status: JobStatus,
    /// Backend-reported stage while running (None if the backend gives no detail).
    pub stage: Option<BackendStage>,
    pub step: Option<(u32, u32)>,
    pub image: Option<(u32, u32)>,
    pub seconds_per_step: Option<f32>,
    pub queue_position: usize,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub prompt: String,
    /// The prompt enhancer's text: partial while `EnhancingPrompt`, then the prompt the image
    /// is made from (`prompt` stays the user's). None when the enhancer did not run or failed.
    pub enhanced_prompt: Option<String>,
    /// The native upsampler's suggested output ratio (its `wh_ratio`, or the reference it
    /// follows). Recorded, not authoritative: the user's size selection wins.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_ratio: Option<String>,
    /// A scene reading's answer (`GenerationRequest::read_scene`): None while it runs, when it
    /// failed (noted) or for any other job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene: Option<crate::scene::SceneReading>,
    pub client: Option<String>,
    /// The owner (multi-user): the `users` table's name; None = the operator's or a token's
    /// job. A named account sees and touches only the jobs carrying its own name (D-MU6).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The pipeline the job runs on: the active external model at submit time (task-050).
    /// A model switched in the picker while the job queued does not move it — its door is
    /// what gets loaded when it starts (the others are evicted for it). Absent for bundled
    /// engines, which have one pipeline: the profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub plan: Option<Plan>,
    pub seed: Option<i64>,
    pub results: Vec<GenerationRecord>,
    pub error: Option<AppError>,
    pub notes: Vec<String>,
    /// True when progress comes from the server log (we launched it).
    pub detailed_progress: bool,
}

struct Job {
    view: JobView,
    request: GenerationRequest,
    cancel: bool,
    retried_oom: bool,
    workspace: Option<PathBuf>,
    /// The prompt enhancer's finished text, kept for a retry (out of memory).
    enhanced: Option<String>,
    /// The pipeline the job was submitted with: the active external engine at submit time
    /// (the model, its doors, its bundle). `run_job` builds its config from this, so a
    /// model switched in the picker while the job queued does not move the job (task-050).
    pipeline: Option<ExternalEngine>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Job {
        job: Box<JobView>,
    },
    Server {
        state: ServerState,
        owned: bool,
        error: Option<AppError>,
        model: Option<String>,
    },
    Gallery {
        id: String,
        change: &'static str,
    },
    /// A project changed (`rev`) or was removed: the other devices reload it. `user` is
    /// the owner name (multi-user, D-MU13): a named account hears only its own projects.
    Projects {
        id: String,
        rev: u64,
        deleted: bool,
        user: Option<String>,
    },
}

pub struct Engine {
    cfg: RwLock<AppConfig>,
    pub server: Arc<ServerManager>,
    pub store: Arc<Store>,
    /// Private mode: records in memory, files under `private_dir`; wiped by `clear_private`,
    /// at start and at exit. Never listed in the gallery.
    pub private_store: Arc<Store>,
    /// The project list every device shares (`projects.rs`).
    pub projects: crate::projects::ProjectStore,
    /// Measured speed of this machine, for time estimates.
    speed: crate::speed::SpeedBook,
    data_dir: PathBuf,
    private_dir: PathBuf,
    jobs: Mutex<HashMap<String, Job>>,
    order: Mutex<VecDeque<String>>,
    active: Mutex<Option<String>>,
    wake: Notify,
    pub events: broadcast::Sender<Event>,
    gpus: crate::bounded_cache::BoundedCache<(Option<Instant>, Vec<GpuInfo>)>,
    /// The lab-model downloader (the mobile-SAM and BiRefNet files, the upscalers).
    pub installer: Arc<crate::installer::Installer>,
    last_activity: Mutex<Instant>,
}

fn random_seed() -> i64 {
    let b = uuid::Uuid::new_v4();
    let v = u32::from_le_bytes(b.as_bytes()[..4].try_into().unwrap());
    (v & 0x7fff_ffff) as i64
}

/// Largest seed Kokon asks for (sd-server takes a 32-bit signed seed).
const MAX_SEED: i64 = 0x7fff_ffff;

/// A seed for a job with references that does not repeat the seed that made any of them.
///
/// The same seed at the same working size is the exact initial noise that produced the
/// source, so the sampler starts from noise that already "contains" the reference: the edit
/// comes out over-sharpened ("broken HDR") and often ignores the instruction. Measured on an
/// RTX 5070 Ti (engine kokon-992, Q4_K): a 2368x1760 text-to-image with seed 4001 edited with
/// seed 4001 broke, seeds 4002, 1482093317 and 711449798 were clean; a 2048x2048 one with
/// seed 3001 broke the same way. At another working size (Fast preset) the noise differs and
/// the edit is fine, but we remap on any match: another seed costs nothing, and the size the
/// reference was made at is not always known.
///
/// Image `i` of a batch uses `seed + i`, so the whole range is checked. Returns the seed
/// that matched and the replacement, or None to keep `seed`. Deterministic: the same request
/// gives the same image.
pub fn avoid_reference_seeds(seed: i64, batch: u32, references: &[i64]) -> Option<(i64, i64)> {
    let span = batch.max(1) as i64;
    let hit = |s: i64| (s..s + span).find(|v| references.contains(v));
    let matched = hit(seed)?;
    // splitmix64 steps from the requested seed: a fixed, well-spread mix.
    let mut state = seed as u64;
    loop {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        // Within 0..=MAX_SEED for the whole batch.
        let candidate = (z % (MAX_SEED - span + 2) as u64) as i64;
        if hit(candidate).is_none() {
            return Some((matched, candidate));
        }
    }
}

/// The note for a seed changed by [`avoid_reference_seeds`].
fn reused_seed_note(matched: i64, used: i64, references: usize) -> String {
    let what = if references > 1 { "a reference image" } else { "the source image" };
    format!("Seed {matched} made {what}; reusing it breaks edits, used {used} instead.")
}

/// Runs CPU-heavy image work off the async runtime.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> AppResult<T> + Send + 'static) -> AppResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(AppError::internal)?
}

/// How results are enlarged (from the plan and the settings).
#[derive(Debug, Clone, Copy)]
struct EnlargeOptions {
    /// Upscaler tile size in px (0 = server default).
    tile: u32,
    /// Share of the upscaler's result kept over Lanczos (`AppConfig::upscale_blend`).
    blend: f32,
    /// Shrink the input first (`AppConfig::upscale_prescale`).
    prescale: bool,
}

/// How the upscaler runs on the active engine (task-047): as a DGL job on the current
/// builds (the model file on the engine box) or on the one-shot endpoint of older ones.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UpscalerRun {
    /// The model's name on the engine (what the result's metadata shows).
    name: String,
    /// The model file on the engine box: set for a DGL job, None for the one-shot endpoint.
    dgl_path: Option<String>,
}

/// Which of those (pure, task-047): the door's list decides whether it carries the model,
/// its build decides how it can run it. The current builds (52491bd and up) run it only as
/// a DGL job — the one-shot endpoint was deleted in the build's #2404 refactor, and the
/// door's DGL file policy only reaches its model directories — so the box names the door's
/// own upscaler folder in the config. Older builds (the bundled Kokon engine) run the
/// one-shot endpoint. Neither: the enlargement is a plain resize and the note says why.
fn pick_upscaler(caps: &crate::sdcpp::Capabilities, dgl_available: bool, upscalers_dir: Option<&str>, name: Option<&str>) -> Option<UpscalerRun> {
    let Some(name) = name else {
        return None;
    };
    if !caps.has_upscaler(name, false) {
        return None;
    }
    if dgl_available {
        let Some(dir) = upscalers_dir else {
            return None;
        };
        return Some(UpscalerRun { name: name.to_string(), dgl_path: Some(format!("{}/{name}.pth", dir.trim_end_matches('/'))) });
    }
    if caps.upscale {
        return Some(UpscalerRun { name: name.to_string(), dgl_path: None });
    }
    None
}

/// Planner inputs from the configuration and measured facts.
pub fn plan_inputs(cfg: &AppConfig, image_sizes: Vec<Size>, mask: Option<(Size, Option<crate::geometry::Rect>, f64)>, vram_total_mib: Option<u64>) -> PlanInputs {
    // task-038: with an external engine the name stands for the engine box's file (its
    // capabilities list is the arbiter at run time); otherwise it is this box's file.
    let upscaler = cfg.upscaler_name();
    PlanInputs {
        image_sizes,
        mask,
        vram_total_mib,
        upscale_tile: crate::planner::upscale_tile(cfg.upscale_tile_size, vram_total_mib, &upscaler.clone().unwrap_or_default()),
        upscaler,
        metal: cfg.gpu_backend == crate::config::GpuBackend::Metal,
        vulkan: cfg.gpu_backend == crate::config::GpuBackend::Vulkan,
        server_vae_tiling: cfg.effective_vae_tile_size() > 0,
        // A pinned model row (or the engine-level pin) makes the door's boot tiling
        // the sole authority (D-044-12): no per-job tile, no untile, no user "off".
        trust_server_tile: cfg
            .external_engine()
            .and_then(|e| cfg.models.iter().find(|m| m.model == e.model))
            .and_then(|m| m.vae_tile_size)
            .is_some()
            || cfg.external_engine().is_some_and(|e| e.vae_tile_size.is_some()),
        sage_attention: cfg.uses_sage_attention(),
        speed_factor: None,
        hide_uncalibrated: !crate::speed::trust_uncalibrated(cfg),
        unified_memory: false,
        sample: cfg.external_engine.as_ref().map(|e| e.sample.clone()),
    }
}

/// The note (if any) when an enlargement falls back to Lanczos instead of the ESRGAN
/// model: the engine's own capabilities are the arbiter (fresh in the job path; for an
/// external engine they are the engine box's file list), and the wording names the box
/// that must change (task-038; the listed-but-not-runnable split, task-047).
fn enlargement_note(planned: Option<&str>, engine_lists_planned: bool, engine_can_run: bool, needs_esrgan: bool, wants_esrgan: bool, external: bool) -> Option<String> {
    if !needs_esrgan {
        return None;
    }
    match (planned, engine_lists_planned, engine_can_run) {
        (Some(_), false, _) => Some(if external {
            "The engine box doesn't have that upscaler (pin it there, see the fresh-box doc); enlarged with Lanczos."
        } else {
            "The upscaler model is missing (install it in Setup); enlarged with Lanczos."
        }
        .to_string()),
        (Some(_), true, false) => Some(if external {
            "The engine box has that upscaler, but this build of its engine can't run it (name its upscaler folder in the config, see the fresh-box doc); enlarged with Lanczos."
        } else {
            "The inference engine cannot run the upscaler (update it in Setup); enlarged with Lanczos."
        }
        .to_string()),
        (None, _, _) if wants_esrgan => Some("The upscaler model is missing (install it in Setup); enlarged with Lanczos.".to_string()),
        _ => None,
    }
}

impl Engine {
    pub fn new(cfg: AppConfig, data_dir: &Path) -> AppResult<Arc<Self>> {
        let store = Arc::new(Store::open(data_dir)?);
        let private_dir = data_dir.join("private");
        // Leftovers of a crash or forced exit while private mode was on.
        let _ = std::fs::remove_dir_all(&private_dir);
        for sub in ["inputs", "thumbs", "out"] {
            std::fs::create_dir_all(private_dir.join(sub)).map_err(|e| AppError::io("create the data folder", &private_dir, e))?;
        }
        let private_store = Arc::new(Store::open_in_memory(&private_dir)?);
        let (events, _) = broadcast::channel(512);
        // The project list moves to the database (task-032). The file stays a read-only
        // export for exactly this one schema version, so a rollback to the previous image
        // reads it as it always has; the next bump retires it (D-032-1).
        let export_projects_file = cfg.schema_version == 18;
        let engine = Arc::new(Self {
            cfg: RwLock::new(cfg),
            server: ServerManager::new(data_dir.to_path_buf()),
            store,
            private_store,
            projects: if cfg!(test) {
                crate::projects::ProjectStore::in_memory()
            } else {
                crate::projects::ProjectStore::open(data_dir, export_projects_file)?
            },
            speed: if cfg!(test) { crate::speed::SpeedBook::in_memory() } else { crate::speed::SpeedBook::open(data_dir) },
            data_dir: data_dir.to_path_buf(),
            private_dir,
            jobs: Mutex::new(HashMap::new()),
            order: Mutex::new(VecDeque::new()),
            active: Mutex::new(None),
            wake: Notify::new(),
            events,
            gpus: crate::bounded_cache::BoundedCache::new((None, Vec::new())),
            installer: crate::installer::Installer::new(),
            last_activity: Mutex::new(Instant::now()),
        });
        // In external mode the engine only runs on demand, so its capabilities are only
        // known once it has run: restore what the configured model reported last time
        // (without claiming it is loaded), so the UI can show what it supports at once.
        if let Some(ext) = engine.cfg.read().unwrap().external_engine.as_ref() {
            engine.server.restore_external_caps(&ext.model);
        }
        Ok(engine)
    }

    pub fn config(&self) -> AppConfig {
        let mut cfg = self.cfg.read().unwrap().clone();
        cfg.sage_unsupported = self.lacks_sage_attention(&cfg);
        cfg
    }

    /// This build does not run an engine on this box, so it gates nothing.
    fn lacks_sage_attention(&self, _cfg: &AppConfig) -> bool {
        false
    }

    /// Replaces the configuration. Returns true when the backend must restart.
    /// The multi-user gate (D-MU3): set by the users endpoints only — every settings save
    /// keeps the stored value (see [`Self::set_config`]).
    pub fn set_multi_user(&self, on: bool) -> AppResult<()> {
        let mut cfg = self.cfg.write().unwrap();
        cfg.multi_user = on;
        cfg.save()?;
        Ok(())
    }

    pub fn set_config(&self, mut new: AppConfig) -> AppResult<bool> {
        // LoRAs change only through `set_loras`, network access only through `set_remote`,
        // and the gateway/VLM keys never through the UI (a Settings save may carry older or
        // empty values; see `AppConfig::absorb_secrets`).
        {
            let cur = self.cfg.read().unwrap();
            new.loras = cur.loras.clone();
            new.remote_access = cur.remote_access;
            new.remote_port = cur.remote_port;
            // The multi-user gate is set only by the users endpoints (D-MU3); a settings save
            // keeps the stored value.
            new.multi_user = cur.multi_user;
            new.absorb_secrets(&cur);
        }
        // The official profile follows the folder and preset; see `AppConfig::normalize`.
        new.normalize();
        new.validate()?;
        new.save()?;
        new.sage_unsupported = self.lacks_sage_attention(&new);
        let mut g = self.cfg.write().unwrap();
        g.sage_unsupported = self.lacks_sage_attention(&g);
        // The adopted engine follows the configured model: a different gateway or model
        // invalidates what was remembered (it is re-learned on the next job).
        let restart = g.external_engine != new.external_engine;
        *g = new;
        drop(g);
        Ok(restart)
    }

    /// Turns access from other devices on or off (Settings → Access from other devices).
    pub fn set_remote(&self, enabled: bool, port: u16) -> AppResult<()> {
        let mut new = self.config();
        new.remote_access = enabled;
        new.remote_port = port;
        new.validate()?;
        new.save()?;
        let mut g = self.cfg.write().unwrap();
        g.remote_access = enabled;
        g.remote_port = port;
        Ok(())
    }

    /// Replaces the LoRA list (callers hold `lora::LIBRARY`).
    fn set_loras(&self, loras: Vec<LoraEntry>) -> AppResult<()> {
        let mut new = self.config();
        new.loras = loras;
        new.save()?;
        self.cfg.write().unwrap().loras = new.loras;
        Ok(())
    }

    /// Loads a LoRA file the user picked (blocking: checks it and writes Kokon's copy). Loading
    /// the same file again refreshes the copy and keeps its settings.
    pub fn add_lora(&self, src: &Path) -> AppResult<LoraEntry> {
        let _lock = lora::LIBRARY.lock().unwrap_or_else(|e| e.into_inner());
        let cfg = self.config();
        let existing = cfg.loras.iter().find(|l| l.source == src);
        let entry = lora::import(&cfg, src, existing)?;
        let mut list = cfg.loras.clone();
        match list.iter_mut().find(|l| l.id == entry.id) {
            Some(l) => *l = entry.clone(),
            None => list.push(entry.clone()),
        }
        self.set_loras(list)?;
        Ok(entry)
    }

    /// Changes a LoRA's settings (name, weight, trigger words, on by default).
    pub fn update_lora(&self, id: &str, patch: LoraPatch) -> AppResult<LoraEntry> {
        let _lock = lora::LIBRARY.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = self.config().loras;
        let l = list.iter_mut().find(|l| l.id == id).ok_or_else(|| AppError::new(ErrorCode::NotFound, "This LoRA is no longer loaded."))?;
        if let Some(n) = patch.name {
            let n = n.trim();
            if n.is_empty() {
                return Err(AppError::invalid("Give the LoRA a name."));
            }
            l.name = n.chars().take(80).collect();
        }
        if let Some(w) = patch.weight {
            if !w.is_finite() || !(-2.0..=2.0).contains(&w) {
                return Err(AppError::invalid("A LoRA's strength goes from -2 to 2."));
            }
            l.weight = (w * 100.0).round() / 100.0;
        }
        if let Some(t) = patch.trigger_words {
            l.trigger_words = t.trim().chars().take(500).collect();
        }
        if let Some(on) = patch.on_by_default {
            l.on_by_default = on;
        }
        let out = l.clone();
        self.set_loras(list)?;
        Ok(out)
    }

    /// Removes a LoRA and Kokon's copy of it (the user's own file stays).
    pub fn remove_lora(&self, id: &str) -> AppResult<()> {
        let _lock = lora::LIBRARY.lock().unwrap_or_else(|e| e.into_inner());
        let cfg = self.config();
        let Some(l) = cfg.loras.iter().find(|l| l.id == id) else { return Ok(()) };
        let path = lora::entry_path(&cfg, l);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(AppError::io("delete", &path, e)),
        }
        self.set_loras(cfg.loras.iter().filter(|l| l.id != id).cloned().collect())
    }

    /// The loaded LoRAs, with whether Kokon's copy is still there.
    pub fn loras(&self) -> Vec<LoraView> {
        let cfg = self.config();
        cfg.loras.iter().map(|l| LoraView { available: lora::entry_path(&cfg, l).is_file(), entry: l.clone() }).collect()
    }

    /// The store holding generation `id`: the gallery, or the private-mode store.
    pub fn gen_store(&self, id: &str) -> &Arc<Store> {
        if self.store.get_generation(id).is_err() && self.private_store.get_generation(id).is_ok() { &self.private_store } else { &self.store }
    }

    /// The store holding input `id` (see [`Self::gen_store`]).
    pub fn input_store(&self, id: &str) -> &Arc<Store> {
        if self.store.get_input(id).is_err() && self.private_store.get_input(id).is_ok() { &self.private_store } else { &self.store }
    }

    /// The records of project `id`'s versions (see [`crate::projects::Records`]), from either
    /// store; `None` for an unknown project, or one this caller may not see (a named
    /// account sees only its own, D-MU13). A named caller also gets only the rows it owns —
    /// a project's items are a client-controlled list of references, and a stuffed `gen:` id
    /// must not surface another's record. The inputs stay shared (the machine's file area).
    pub fn project_records(&self, id: &str, user: Option<&str>) -> Option<crate::projects::Records> {
        let p = self.projects.get_for(id, user)?;
        let mut out = crate::projects::Records::default();
        for i in &p.items {
            if let Some(g) = &i.gen_id
                && let Ok(r) = self.gen_store(g).get_generation(g)
            {
                if user.is_none() || r.user.as_deref() == user {
                    out.generations.insert(g.clone(), r);
                }
            }
            if let Some(r) = &i.input_id
                && let Ok(rec) = self.input_store(r).get_input(r)
            {
                out.inputs.insert(r.clone(), rec);
            }
        }
        Some(out)
    }

    /// Where a generation's image file may be deleted from: the output folder, or the
    /// private folder for private results.
    pub fn output_root(&self, id: &str) -> PathBuf {
        if Arc::ptr_eq(self.gen_store(id), &self.private_store) { self.private_dir.join("out") } else { self.config().output_dir }
    }

    /// Ends private mode: forgets every private record and deletes its files.
    pub fn clear_private(&self) -> AppResult<usize> {
        let (items, _) = self
            .private_store
            .list_generations(
                &crate::store::ListQuery {
                    limit: Some(500),
                    ..Default::default()
                },
                &crate::store::OwnerFilter::All,
            )?;
        self.private_store.clear()?;
        let mut removed = 0;
        for sub in ["inputs", "thumbs", "out"] {
            let dir = self.private_dir.join(sub);
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for e in entries.flatten() {
                    if std::fs::remove_file(e.path()).is_ok() {
                        removed += 1;
                    }
                }
            }
        }
        if !items.is_empty() {
            tracing::info!("private mode cleared ({} results, {removed} files)", items.len());
        }
        Ok(items.len())
    }

    pub fn touch(&self) {
        *self.last_activity.lock().unwrap() = Instant::now();
    }

    pub fn idle_for(&self) -> Duration {
        self.last_activity.lock().unwrap().elapsed()
    }

    pub fn has_pending_work(&self) -> bool {
        self.has_jobs() || self.installer.is_running()
    }

    fn has_jobs(&self) -> bool {
        self.active.lock().unwrap().is_some() || self.jobs.lock().unwrap().values().any(|j| !j.view.status.is_terminal())
    }

    /// Every graphics card found (refreshed every few seconds for the live memory use).
    /// The refresh runs `nvidia-smi` off the reader's path: readers take the last known
    /// list even while a refresh is in flight (a driver stall must not freeze callers).
    pub fn gpus(&self) -> Vec<GpuInfo> {
                let cur = self.gpus.get();
        // Fresh for 3 s. A stale or never-taken list triggers one bounded
        // refresh: nvidia-smi is killed at 5 s (measured 2026-11-02: an
        // unbounded nvidia-smi during a GPU changeover stalled the driver and
        // froze every caller sharing the cache lock — the service went silent
        // for minutes and no request-timeout could fire). A failed query serves
        // the last known list: an empty answer would wipe planning data while
        // the driver recovers.
        self.gpus.refresh_if_stale(
            |t| t.0.is_some_and(|i| i.elapsed() < Duration::from_secs(3)),
            move || match query_gpus() {
                    Some(list) => (Some(Instant::now()), list),
                    None => cur,
                })
            .1
    }

    /// The card this box has (reported in the status; the engine itself runs on the
    /// engine box, whose card the gateway reports).
    pub fn gpu(&self) -> Option<GpuInfo> {
        self.gpus().into_iter().next()
    }

    pub fn emit_projects(&self, changes: Vec<crate::projects::Change>) {
        for c in changes {
            let _ = self.events.send(Event::Projects {
                id: c.id,
                rev: c.rev,
                deleted: c.deleted,
                user: c.user,
            });
        }
    }

    fn emit_job(&self, id: &str) {
        if let Some(v) = self.job(id) {
            let _ = self.events.send(Event::Job { job: Box::new(v) });
        }
    }

    pub fn emit_server(&self) {
        let s = self.server.status();
        let _ = self.events.send(Event::Server { state: s.state, owned: s.owned, error: s.error, model: s.model });
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut Job)) {
        {
            let mut jobs = self.jobs.lock().unwrap();
            if let Some(j) = jobs.get_mut(id) {
                f(j);
            }
        }
        self.emit_job(id);
    }

    fn queue_positions(&self) {
        let order = self.order.lock().unwrap();
        let mut jobs = self.jobs.lock().unwrap();
        let mut pos = 0;
        for id in order.iter() {
            if let Some(j) = jobs.get_mut(id)
                && j.view.status == JobStatus::Queued
            {
                pos += 1;
                j.view.queue_position = pos;
            }
        }
    }

    pub fn job(&self, id: &str) -> Option<JobView> {
        self.jobs.lock().unwrap().get(id).map(|j| j.view.clone())
    }

    pub fn jobs(&self) -> Vec<JobView> {
        let order = self.order.lock().unwrap();
        let jobs = self.jobs.lock().unwrap();
        order.iter().filter_map(|id| jobs.get(id).map(|j| j.view.clone())).collect()
    }

    pub fn active_job(&self) -> Option<JobView> {
        let id = self.active.lock().unwrap().clone()?;
        self.job(&id)
    }

    /// Validates cheaply and enqueues. `workspace` is the caller's project folder (MCP),
    /// used to resolve relative paths and as an allowed output root.
    /// Multi-user (D-MU8): a named account's job references as `gen:` only rows that carry
    /// its own name (another's is a 404, no existence leak); the operator's and a token's
    /// jobs (no user) reference anything.
    fn check_source_ownership(&self, request: &GenerationRequest) -> AppResult<()> {
        if self.config().multi_user
            && let Some(u) = request.user.as_deref()
        {
            let gens = request
                .images
                .iter()
                .chain(request.mask.iter())
                .chain(request.marks.iter())
                .chain(request.parent_id.iter())
                .filter_map(|s| s.strip_prefix("gen:"));
            for id in gens {
                let rec = self.gen_store(id).get_generation(id)?;
                if rec.user.as_deref() != Some(u) {
                    return Err(AppError::new(
                        ErrorCode::NotFound,
                        "That image is no longer in the gallery.",
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn submit(
        &self,
        mut request: GenerationRequest,
        workspace: Option<PathBuf>,
    ) -> AppResult<JobView> {
        self.touch();
        let upscale = request.mode == Mode::Upscale;
        // Removing a painted area needs no description (the planner writes the prompt), nor does
        // Expand (it continues the scene).
        let removal = request.mask.is_some() && request.inpaint_action == planner::InpaintAction::Remove;
        if request.prompt.trim().is_empty() && !upscale && !removal && request.outpaint.is_none() && request.read_scene.is_none() {
            return Err(AppError::invalid("Describe what to generate or change."));
        }
        if upscale && request.images.is_empty() {
            return Err(AppError::invalid("Choose an image to upscale."));
        }
        // The job's pipeline snapshot (task-050): the active external engine at submit time.
        // It is what the job will run on, whatever the picker switches to while the job
        // waits in the queue — a queued job keeps the door it was submitted with.
        let cfg = self.config();
        let pipeline = cfg.external_engine.clone();
        // The active model's reference cap (its card, from its recommended-settings
        // row — the profile's for bundled engines, the code's for the H3 door):
        // reject at submit, before the job is queued; the planner re-checks at job
        // start (it also sees the mask and outpaint).
        let max_refs = self.effective_rec(&cfg, &self.active_model_id(&cfg)).max_references as usize;
        if request.images.len() > max_refs {
            return Err(AppError::invalid(format!("Use at most {max_refs} reference images.")));
        }
        if request.images.len() > 16 {
            return Err(AppError::invalid("Too many images."));
        }
        if let Some(seed) = request.seed
            && seed < 0
        {
            request.seed = None;
        }
        // Multi-user (D-MU8): a named account's job. Its results go to its own folder, and it
        // may reference as `gen:` only rows that carry its own name (another's is a 404, no
        // existence leak). Operator and token jobs (no user) reference anything.
        self.check_source_ownership(&request)?;
        let id = format!("job_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let view = JobView {
            id: id.clone(),
            status: JobStatus::Queued,
            stage: None,
            step: None,
            image: None,
            seconds_per_step: None,
            queue_position: 0,
            created_at: now_rfc3339(),
            started_at: None,
            finished_at: None,
            prompt: match &request.read_scene {
                Some(name) => format!("Reading the scene around the {}", name.trim().to_lowercase()),
                None if upscale && request.prompt.trim().is_empty() => "Upscale".into(),
                None => request.prompt.clone(),
            },
            enhanced_prompt: None,
            suggested_ratio: None,
            scene: None,
            client: request.client.clone(),
            user: request.user.clone(),
            model: pipeline.as_ref().map(|p| p.model.clone()),
            plan: None,
            seed: request.seed,
            results: vec![],
            error: None,
            notes: vec![],
            detailed_progress: false,
        };
        {
            let mut jobs = self.jobs.lock().unwrap();
            jobs.insert(id.clone(), Job { view, request, cancel: false, retried_oom: false, workspace, enhanced: None, pipeline });
            let mut order = self.order.lock().unwrap();
            order.push_back(id.clone());
            // Keep memory bounded: drop the oldest finished jobs.
            while order.len() > 300 {
                let Some(pos) = order.iter().position(|i| jobs.get(i).map(|j| j.view.status.is_terminal()).unwrap_or(true)) else { break };
                if let Some(old) = order.remove(pos) {
                    jobs.remove(&old);
                }
            }
        }
        self.queue_positions();
        self.emit_job(&id);
        self.wake.notify_one();
        Ok(self.job(&id).unwrap())
    }

    /// Requests cancellation. Queued jobs stop immediately; a running job is stopped as
    /// soon as the backend allows (see `run_job`).
    pub fn cancel(&self, id: &str) -> AppResult<JobView> {
        let status = self.job(id).ok_or_else(|| AppError::new(ErrorCode::NotFound, "Unknown job."))?.status;
        if status.is_terminal() {
            return Ok(self.job(id).unwrap());
        }
        self.update(id, |j| {
            j.cancel = true;
            if j.view.status == JobStatus::Queued {
                j.view.status = JobStatus::Cancelled;
                j.view.finished_at = Some(now_rfc3339());
            }
        });
        self.queue_positions();
        Ok(self.job(id).unwrap())
    }

    /// Cancels every unfinished job submitted by `client` (e.g. "ui" when a browser
    /// closes): the running job is cancelled at the engine, which frees the GPU.
    pub fn cancel_client_jobs(&self, client: &str) -> usize {
        let ids: Vec<String> = {
            let jobs = self.jobs.lock().unwrap();
            jobs.values().filter(|j| !j.view.status.is_terminal() && j.view.client.as_deref() == Some(client)).map(|j| j.view.id.clone()).collect()
        };
        for id in &ids {
            let _ = self.cancel(id);
        }
        ids.len()
    }

    fn next_queued(&self) -> Option<String> {
        let order = self.order.lock().unwrap();
        let jobs = self.jobs.lock().unwrap();
        order.iter().find(|id| jobs.get(*id).map(|j| j.view.status == JobStatus::Queued).unwrap_or(false)).cloned()
    }

    /// Worker loop: one job at a time (the GPU is the bottleneck); the queue keeps order.
    pub async fn run_worker(self: Arc<Self>) {
        loop {
            let Some(id) = self.next_queued() else {
                self.wake.notified().await;
                continue;
            };
            *self.active.lock().unwrap() = Some(id.clone());
            self.queue_positions();
            let r = self.clone().run_job(&id).await;
            if let Err(e) = r {
                let cancelled = self.jobs.lock().unwrap().get(&id).map(|j| j.cancel).unwrap_or(false);
                self.update(&id, |j| {
                    if cancelled || e.code == ErrorCode::Cancelled {
                        j.view.status = JobStatus::Cancelled;
                    } else {
                        j.view.status = JobStatus::Failed;
                        j.view.error = Some(e.clone());
                    }
                    j.view.finished_at = Some(now_rfc3339());
                    j.view.stage = None;
                });
                if !cancelled {
                    tracing::warn!("job {id} failed: {} {:?}", e.message, e.detail);
                }
            }
            *self.active.lock().unwrap() = None;
            self.touch();
        }
    }

    fn is_cancelled(&self, id: &str) -> bool {
        self.jobs.lock().unwrap().get(id).map(|j| j.cancel).unwrap_or(true)
    }

    fn check_cancel(&self, id: &str) -> AppResult<()> {
        if self.is_cancelled(id) { Err(AppError::new(ErrorCode::Cancelled, "Cancelled.")) } else { Ok(()) }
    }

    /// Loads one image source: "input:<id>", "gen:<id>" or an absolute path. A private job
    /// keeps its copy of the input in the private store.
    pub fn resolve_source(&self, src: &str, workspace: Option<&Path>, private: bool) -> AppResult<(LoadedImage, InputRecord)> {
        let (bytes, original_path, name) = self.read_source(src, workspace)?;
        let store = if private { &self.private_store } else { &self.store };
        let rec = store.put_input(&bytes, name.as_deref(), original_path.as_deref())?;
        let img = imaging::decode_image(&bytes)?;
        Ok((img, rec))
    }

    /// The seeds a loaded source is known to be made with: its gallery record ("gen:"), the
    /// Kokon metadata in a PNG, and a gallery result at its original path (JPEG/WebP results
    /// carry no metadata). Empty when none is known; lookups that fail are skipped.
    fn reference_seeds(&self, src: &str, img: &LoadedImage, input: &InputRecord) -> Vec<i64> {
        let mut seeds = Vec::new();
        if let Some(id) = src.strip_prefix("gen:")
            && let Ok(rec) = self.gen_store(id).get_generation(id)
        {
            seeds.push(rec.seed);
        }
        if let Some(rec) = GenerationRecord::from_png_text(&img.text) {
            seeds.push(rec.seed);
        }
        if let Some(path) = &input.original_path {
            for store in [&self.store, &self.private_store] {
                if let Ok(Some(s)) = store.seed_of_file(path) {
                    seeds.push(s);
                }
            }
        }
        seeds.sort_unstable();
        seeds.dedup();
        seeds
    }

    /// The bytes of an image source, with its original path and file name.
    fn read_source(&self, src: &str, workspace: Option<&Path>) -> AppResult<(Vec<u8>, Option<String>, Option<String>)> {
        Ok(if let Some(id) = src.strip_prefix("input:") {
            let rec = self.input_store(id).get_input(id)?;
            let b = std::fs::read(&rec.path).map_err(|e| AppError::io("read the stored image", Path::new(&rec.path), e))?;
            (b, rec.original_path.clone(), rec.original_name.clone())
        } else if let Some(id) = src.strip_prefix("gen:") {
            let rec = self.gen_store(id).get_generation(id)?;
            let p = PathBuf::from(&rec.file_path);
            let b = std::fs::read(&p).map_err(|e| AppError::io("read the generated image", &p, e))?;
            (b, Some(rec.file_path.clone()), p.file_name().map(|n| n.to_string_lossy().into_owned()))
        } else {
            let p = paths::validate_input_image(src, workspace, &[])?;
            let b = std::fs::read(&p).map_err(|e| AppError::io("read the image", &p, e))?;
            (b, Some(p.to_string_lossy().into_owned()), p.file_name().map(|n| n.to_string_lossy().into_owned()))
        })
    }

    /// The colour LUTs the user has opened (`<data>/luts`).
    pub fn luts(&self) -> crate::lut::LutLibrary {
        crate::lut::LutLibrary::new(self.data_dir.join("luts"))
    }

    /// A library LUT on a "gen:"/"input:" source at full strength, reduced to `max_side`, for
    /// the live preview (the UI shows the intensity as its opacity over the image). JPEG, or
    /// PNG when the image has transparency or a colour profile to keep. Returns the content type.
    pub fn lut_preview(&self, src: &str, name: &str, max_side: u32) -> AppResult<(Vec<u8>, &'static str)> {
        if !src.starts_with("gen:") && !src.starts_with("input:") {
            return Err(AppError::new(ErrorCode::InvalidInput, "LUTs apply to results and imported images."));
        }
        let lut = self.luts().load(name)?;
        let img = imaging::decode_image(&self.read_source(src, None)?.0)?;
        let small = lut.apply(&imaging::thumbnail(&img.pixels, max_side.clamp(256, 4096)), 1.0);
        if img.has_transparency || img.icc_profile.is_some() {
            Ok((imaging::encode_png(&small, &[], img.icc_profile.as_deref(), true)?, "image/png"))
        } else {
            Ok((imaging::encode_jpeg(&small, 92)?, "image/jpeg"))
        }
    }

    /// The fast-sticker matte of an image already in Kokon ("input:"/"gen:"), as a grey PNG at
    /// its size (white = the main thing in it; the layers lab combines it with the selection).
    /// The model runs where the lab's ladder says (task-037 P3, D-037-13): the door first (the
    /// split-box path: the accelerator's `vision-server`, its `/birefnet`), this box's own
    /// pinned copy second (the single-box path, and a mixed box's escape when its door is
    /// down), nothing below that (a thin box whose door is down says so plainly). The door's
    /// request cannot be cancelled mid-flight: a Stop while it is in flight lets it finish.
    pub fn matte(&self, src: &str, run: Option<&str>) -> AppResult<Vec<u8>> {
        if !src.starts_with("input:") && !src.starts_with("gen:") {
            return Err(AppError::invalid("Stickers are made from images already in Kokon."));
        }
        let (bytes, _, _) = self.read_source(src, None)?;
        let img = imaging::decode_image(&bytes)?;
        let c = self.config();
        let m = if let Some(v) = c.vision_engine() {
            let door = crate::segment::Door::new(&v.gateway, &v.door, &v.api_key)?;
            if door.capabilities().is_ok() {
                door.matte(&img.pixels)?
            } else if crate::matting::birefnet_installed(&c.sdcpp_dir) {
                crate::matting::matte(&c.sdcpp_dir, &img.pixels, run)?
            } else {
                return Err(AppError::new(
                    ErrorCode::ServerUnavailable,
                    "The sticker model's engine is not answering (the accelerator's door is down).",
                ));
            }
        } else if crate::matting::birefnet_installed(&c.sdcpp_dir) {
            crate::matting::matte(&c.sdcpp_dir, &img.pixels, run)?
        } else {
            return Err(AppError::new(
                ErrorCode::MissingModel,
                "The sticker model is not downloaded yet.",
            ));
        };
        let rgba = image::DynamicImage::ImageLuma8(m).to_rgba8();
        imaging::encode_png(&rgba, &[], None, true)
    }

    /// The layers lab's click-to-select model run **here** (the browser's thin path, D-035-1):
    /// the service owns MobileSAM — the same two pinned files the browser version downloads —
    /// and the window only sends clicks and reads back 0/255 PNGs.
    fn sam_key(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(bytes))
    }

    /// The image bytes a selection runs on ("input:"/"gen:"), before any decode.
    fn sam_source(&self, src: &str) -> AppResult<Vec<u8>> {
        if !src.starts_with("input:") && !src.starts_with("gen:") {
            return Err(AppError::invalid("Selection works on images already in Kokon."));
        }
        Ok(self.read_source(src, None)?.0)
    }

    /// The lab's click-to-select ladder (task-037 P3, D-037-13), decided per call:
    /// **a configured door behind the box's gateway first** (the split-box path: a stock
    /// `vision-server` on the accelerator answers the 4-mask contract, so this box stores no
    /// files and runs no ONNX); **then this box's own pinned files** (the single-box path —
    /// and the escape for a mixed box whose door is down: the box still runs the model
    /// in-process, as before this door existed). Below the ladder there is *nothing* — the
    /// owner's rule: the gateway/service owns the lab's model, the browser is a thin client,
    /// and a failure is said plainly, never quietly covered by an in-browser copy.
    fn segment_ladder(&self) -> AppResult<crate::segment::SegmentPath> {
        let c = self.config();
        if let Some(v) = c.vision_engine() {
            let door = crate::segment::Door::new(&v.gateway, &v.door, &v.api_key)?;
            if door.capabilities().is_ok() {
                return Ok(crate::segment::SegmentPath::Door(door));
            }
            // The door is named but not answering. A mixed box (it has the files too) still
            // has a way to run the lab; a thin one does not, and says so plainly below.
            if !crate::segment::installed(&c.sdcpp_dir) {
                return Err(AppError::new(
                    ErrorCode::ServerUnavailable,
                    "The selection engine is not answering (the accelerator's door is down).",
                ));
            }
            return Ok(crate::segment::SegmentPath::InProcess(crate::segment::Sam::new(c.sdcpp_dir.clone())));
        }
        if crate::segment::installed(&c.sdcpp_dir) {
            return Ok(crate::segment::SegmentPath::InProcess(crate::segment::Sam::new(c.sdcpp_dir.clone())));
        }
        Err(AppError::new(
            ErrorCode::MissingModel,
            "The selection model is not downloaded yet.",
        ))
    }

    /// The lab's door, as named in the config (its gateway root, its key, its matrix id).
    fn segment_door(&self) -> Option<crate::segment::Door> {
        let c = self.config();
        let v = c.vision_engine()?;
        crate::segment::Door::new(&v.gateway, &v.door, &v.api_key).ok()
    }

    /// `(configured, answering)`: whether a door is named in the config, and whether it
    /// answers `/health` right now (a short probe — the door's cold boot is a fraction of
    /// the timeout on the box; a down gateway just reads as not up). The service's
    /// `/segment` status reports both, so the browser knows whether to download a single
    /// box's model or to say the door is down plainly (never to run the model itself).
    pub fn segment_door_state(&self) -> (bool, bool) {
        let Some(door) = self.segment_door() else {
            return (false, false);
        };
        let answering = door.capabilities().is_ok();
        (true, answering)
    }

    /// The encoder for `src` at the size a `w`×`h` mask needs (the lab calls it once per
    /// photo before its clicks; the in-process embeddings stay cached in this process, the
    /// door's by its own image-bytes cache). The model runs where the ladder says.
    pub fn segment_encode(&self, src: &str, w: u32, h: u32) -> AppResult<()> {
        let bytes = self.sam_source(src)?;
        let img = imaging::decode_image(&bytes)?;
        match self.segment_ladder()? {
            crate::segment::SegmentPath::InProcess(sam) => sam.encode(&Self::sam_key(&bytes), &img.pixels, w, h),
            // The door has no encode step (its server runs the encoder itself and caches
            // the embedding per image): the first predict pays the one-time encoder run.
            crate::segment::SegmentPath::Door(door) => door.encode(),
        }
    }

    /// SAM's 4 masks at `w`×`h` (0/255 PNGs) plus the predicted IoUs: `points` are clicks in
    /// mask pixels (label 0 = not, 1 = object), `box_` confines the object (mask pixels).
    /// The model runs where the ladder says (this box's files, else the door).
    pub fn segment_predict(
        &self,
        src: &str,
        w: u32,
        h: u32,
        points: Vec<(f32, f32, i32)>,
        box_: Option<(f32, f32, f32, f32)>,
    ) -> AppResult<(Vec<Vec<u8>>, Vec<f32>)> {
        let bytes = self.sam_source(src)?;
        let img = imaging::decode_image(&bytes)?;
        let (masks, iou) = match self.segment_ladder()? {
            crate::segment::SegmentPath::InProcess(sam) => {
                sam.predict(&Self::sam_key(&bytes), &img.pixels, w, h, &points, box_)?
            }
            crate::segment::SegmentPath::Door(door) => door.predict(&img.pixels, w, h, &points, box_)?,
        };
        let pngs = masks
            .iter()
            .map(|m| imaging::encode_png(&image::DynamicImage::ImageLuma8(m.clone()).to_rgba8(), &[], None, true))
            .collect::<AppResult<_>>()?;
        Ok((pngs, iou))
    }

    /// Applies a library LUT to a "gen:"/"input:" source at `intensity` (0-1) and saves the
    /// result as a new version made from it (mode "lut"; the source stays as it is). Private
    /// when asked or when the source itself is private. Same file format as a source result.
    /// `project`: the title of the app's project it joins (its folder with `project_folders`);
    /// `user`: the owner a named account applies it as (D-MU8), whose folder it lands in.
    pub fn apply_lut(
        &self,
        src: &str,
        name: &str,
        intensity: f32,
        private: bool,
        project: Option<&str>,
        user: Option<&str>,
    ) -> AppResult<GenerationRecord> {
        let started = Instant::now();
        let library = self.luts();
        let lut = library.load(name)?;
        let parent = match src.strip_prefix("gen:") {
            Some(id) => Some(self.gen_store(id).get_generation(id)?),
            None if src.starts_with("input:") => None,
            None => return Err(AppError::new(ErrorCode::InvalidInput, "LUTs apply to results and imported images.")),
        };
        // Multi-user (D-MU8): a named account applies its LUT to its own results only.
        if let Some(u) = user
            && let Some(p) = &parent
            && p.user.as_deref() != Some(u)
        {
            return Err(AppError::new(
                ErrorCode::NotFound,
                "That image is no longer in the gallery.",
            ));
        }
        let source_private = match (&parent, src.strip_prefix("input:")) {
            (Some(p), _) => Arc::ptr_eq(self.gen_store(&p.id), &self.private_store),
            (None, Some(id)) => Arc::ptr_eq(self.input_store(id), &self.private_store),
            _ => false,
        };
        let private = private || source_private;
        let (img, input) = self.resolve_source(src, None, private)?;
        let intensity = if intensity.is_finite() { intensity.clamp(0.0, 1.0) } else { 1.0 };
        let out = lut.apply(&img.pixels, intensity);
        library.touch(name);

        let cfg = self.config();
        let id = new_id();
        let now = chrono::Local::now();
        let store = if private {
            &self.private_store
        } else {
            &self.store
        };
        let (dir, time) = if private {
            (self.private_dir.join("out"), now.format("%H%M%S").to_string())
        } else {
            output_place(&cfg, project, user, &now)
        };
        std::fs::create_dir_all(&dir)
            .map_err(|e| AppError::io("create the output folder", &dir, e))?;
        let format = match parent
            .as_ref()
            .and_then(|p| Path::new(&p.file_path).extension())
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .as_deref()
        {
            Some("jpg" | "jpeg") => OutputFormat::Jpeg,
            Some("webp") => OutputFormat::Webp,
            _ => OutputFormat::Png,
        };
        let file = paths::unique_path(
            dir.join(format!(
                "{time}-lut-{}.{}",
                paths::sanitize_file_stem(name),
                format.ext()
            )),
            &[],
        );
        let pct = (intensity * 100.0).round();
        let mut rec = GenerationRecord {
            id: id.clone(),
            created_at: now_rfc3339(),
            mode: "lut".into(),
            // An LUT is a colour transform of an existing image: no engine was asked.
            prompt: String::new(),
            original_prompt: None,
            loras: vec![],
            negative_prompt: String::new(),
            seed: parent.as_ref().map(|p| p.seed).unwrap_or(0),
            width: out.width(),
            height: out.height(),
            working_width: out.width(),
            working_height: out.height(),
            model: String::new(),
            external_model: None,
            sampler: String::new(),
            scheduler: None,
            steps: 0,
            cfg: 0.0,
            strength: None,
            quality: String::new(),
            resolution: String::new(),
            references: vec![ReferenceRecord { index: 0, input_id: input.id.clone(), original_path: input.original_path.clone(), width: input.width, height: input.height }],
            mask_input_id: None,
            outpaint: None,
            file_path: file.to_string_lossy().into_owned(),
            extra_paths: vec![],
            favorite: false,
            parent_id: parent.as_ref().map(|p| p.id.clone()),
            duration_ms: 0,
            notes: vec![format!("Colour LUT \"{name}\" at {pct} %.")],
            app_version: APP_VERSION.into(),
            backend_version: None,
            client: None,
            user: user.map(str::to_owned),
            request: serde_json::json!({
                "mode": "lut",
                "images": [src],
                "parent_id": parent.as_ref().map(|p| p.id.clone()),
                "lut": { "name": name, "title": lut.title, "intensity": intensity },
                "private": private,
            }),
            pipeline: None,
            hidden: false,
        };
        rec.duration_ms = started.elapsed().as_millis() as u64;
        write_atomic(&file, &encode_output(&out, format, &rec, img.icc_profile.as_deref())?)?;
        if let Ok(j) = imaging::encode_jpeg(&imaging::thumbnail(&out, 512), 85) {
            let _ = std::fs::write(store.thumb_path(&id), j);
        }
        store.insert_generation(&rec)?;
        if !private {
            let _ = self.events.send(Event::Gallery { id: id.clone(), change: "added" });
        }
        Ok(rec)
    }

    /// Saves the layers lab's flattened image (`image`, an "input:" upload) as a gallery result
    /// made from `from` (the image that was split): mode "layers", PNG. Private when asked or
    /// when `from` is private.
    /// `project` as in [`Self::apply_lut`]; `user` as in [`Self::apply_lut`].
    pub fn save_layers(&self, image: &str, from: Option<&str>, private: bool, project: Option<&str>, user: Option<&str>) -> AppResult<GenerationRecord> {
        let parent = match from.and_then(|f| f.strip_prefix("gen:")) {
            Some(id) => self.gen_store(id).get_generation(id).ok(),
            None => None,
        };
        let private = private || parent.as_ref().is_some_and(|p| Arc::ptr_eq(self.gen_store(&p.id), &self.private_store));
        // Multi-user (D-MU8): the image the lab was opened on must be the user's own.
        if let Some(u) = user
            && let Some(p) = &parent
            && p.user.as_deref() != Some(u)
        {
            return Err(AppError::new(
                ErrorCode::NotFound,
                "That image is no longer in the gallery.",
            ));
        }
        let (img, flat) = self.resolve_source(image, None, private)?;
        // Compare's "before" is the photo the lab was opened on, not the saved image itself.
        let input = from.and_then(|f| self.resolve_source(f, None, private).ok()).map(|(_, r)| r).unwrap_or(flat);
        let cfg = self.config();
        let id = new_id();
        let now = chrono::Local::now();
        let store = if private { &self.private_store } else { &self.store };
        let (dir, time) = if private {
            (self.private_dir.join("out"), now.format("%H%M%S").to_string())
        } else {
            output_place(&cfg, project, user, &now)
        };
        std::fs::create_dir_all(&dir).map_err(|e| AppError::io("create the output folder", &dir, e))?;
        let file = paths::unique_path(dir.join(format!("{time}-layers.png")), &[]);
        let out = img.pixels;
        let rec = GenerationRecord {
            id: id.clone(),
            created_at: now_rfc3339(),
            mode: "layers".into(),
            // The lab composite is assembled by the service: no engine was asked.
            prompt: String::new(),
            original_prompt: None,
            loras: vec![],
            negative_prompt: String::new(),
            seed: parent.as_ref().map(|p| p.seed).unwrap_or(0),
            width: out.width(),
            height: out.height(),
            working_width: out.width(),
            working_height: out.height(),
            model: String::new(),
            external_model: None,
            sampler: String::new(),
            scheduler: None,
            steps: 0,
            cfg: 0.0,
            strength: None,
            quality: String::new(),
            resolution: String::new(),
            references: vec![ReferenceRecord { index: 0, input_id: input.id.clone(), original_path: None, width: input.width, height: input.height }],
            mask_input_id: None,
            outpaint: None,
            file_path: file.to_string_lossy().into_owned(),
            extra_paths: vec![],
            favorite: false,
            parent_id: parent.as_ref().map(|p| p.id.clone()),
            duration_ms: 0,
            notes: vec!["Saved from the Layers lab.".into()],
            app_version: APP_VERSION.into(),
            backend_version: None,
            client: None,
            user: user.map(str::to_owned),
            // `images`: what it was made from, as for other versions (the project's lineage).
            request: serde_json::json!({ "mode": "layers", "images": [from.unwrap_or(image)], "layers_image": image, "parent_id": parent.as_ref().map(|p| p.id.clone()), "private": private }),
            pipeline: None,
            hidden: false,
        };
        write_atomic(&file, &encode_output(&out, OutputFormat::Png, &rec, img.icc_profile.as_deref())?)?;
        if let Ok(j) = imaging::encode_jpeg(&imaging::thumbnail(&out, 512), 85) {
            let _ = std::fs::write(store.thumb_path(&id), j);
        }
        store.insert_generation(&rec)?;
        if !private {
            let _ = self.events.send(Event::Gallery { id: id.clone(), change: "added" });
        }
        Ok(rec)
    }

    /// How this machine's measured speed compares with the time model (None: not measured).
    fn speed_factor(&self, cfg: &AppConfig) -> Option<f32> {
        let key = crate::speed::machine_key(cfg, self.gpu().as_ref(), &self.active_model_id(cfg));
        self.speed.get(&key).map(|c| c.factor)
    }

    /// VRAM to plan with: the card's (or the simulated size), less what the user's own model
    /// files take beyond the official ones the budgets were measured with.
    fn planning_vram(&self, cfg: &AppConfig) -> Option<u64> {
        let gpu = self.gpu();
        let unified = gpu.as_ref().is_some_and(|g| g.unified);
        cfg.planning_vram_mib(gpu.map(|g| g.planning_mib())).map(|v| v.saturating_sub(cfg.model_vram_extra_mib(unified)))
    }

    /// Dry run: the plan a request would get (used by the UI to show working sizes).
    /// The sizing row the planner uses for the active pipeline: the H3 door
    /// The family of the bundle the model's picker entry names (the manifest's
    /// declaration — the contract's key, D-042-1: a renamed door keeps its
    /// contract, the model id never decides). `None` = no manifest family
    /// (the BFL/Qwen json shapes, an unnamed or missing bundle).
    fn entry_bundle_family(&self, cfg: &crate::config::AppConfig, model: &str) -> Option<String> {
        let dir = cfg
            .models
            .iter()
            .find(|m| m.model == model)
            .and_then(|m| m.prompt_bundle_path());
        dir.and_then(|d| crate::pup::peek_family(&d).ok().flatten())
    }

    /// The active model's id in the engine's vocabulary: the key the speed book
    /// calibrates per model (task-043), and the model id the UI's activeModel names.
    fn active_model_id(&self, cfg: &AppConfig) -> String {
        cfg.external_engine
            .as_ref()
            .map(|e| e.model.clone())
            .unwrap_or_else(|| {
                cfg.profile()
                    .diffusion_model
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
    }

    /// The active model's UI-facing data (task-043): the same row dispatch the
    /// planner uses, so the UI renders the row the service will run, not a stale
    /// profile left in the config file.
    pub fn active_model_info(&self, cfg: &AppConfig) -> crate::config::ActiveModel {
        let model = self.active_model_id(cfg);
        let rec = self.effective_rec(cfg, &model);
        crate::config::ActiveModel {
            model,
            max_references: rec.max_references,
            preset_areas: crate::config::PresetAreas {
                fast: rec.area_fast,
                balanced: rec.area_balanced,
                quality: rec.area_quality,
            },
        }
    }

    /// The H3 contract: the entry's bundle declares the makers' PE family.
    fn is_h3(&self, cfg: &crate::config::AppConfig, model: &str) -> bool {
        enhancer::is_h3_family(self.entry_bundle_family(cfg, model).as_deref())
    }

    /// The model's size row (D-044-12): the model's own row from the config data when it
    /// carries one (H3's makers' card), else the profile's row (the qwen models). No
    /// per-model code: a new model takes a row in the config file.
    fn effective_rec(&self, cfg: &crate::config::AppConfig, model: &str) -> crate::config::RecommendedSettings {
        cfg.models
            .iter()
            .find(|m| m.model == model)
            .and_then(|m| m.recommended_settings.clone())
            .unwrap_or_else(|| cfg.profile().recommended_settings.clone())
    }

    pub fn preview_plan(
        &self,
        req: &GenerationRequest,
        sizes: Vec<Size>,
        mask: Option<(Size, Option<crate::geometry::Rect>, f64)>,
    ) -> AppResult<Plan> {
        // Multi-user (D-MU8): the dry run obeys the same ownership rule as the submit.
        self.check_source_ownership(req)?;
        let cfg = self.config();
        let vram = self.planning_vram(&cfg);
        let mut inputs = plan_inputs(&cfg, sizes, mask, vram);
        inputs.speed_factor = self.speed_factor(&cfg);
        inputs.hide_uncalibrated = !crate::speed::show_uncalibrated(&cfg, self.gpu().as_ref());
        inputs.unified_memory = self.gpu().is_some_and(|g| g.unified);
        planner::plan(req, &inputs, &self.effective_rec(&cfg, &self.active_model_id(&cfg)))
    }

    async fn run_job(self: Arc<Self>, id: &str) -> AppResult<()> {
        let started = Instant::now();
        let (request, workspace, job_pipeline) = {
            let jobs = self.jobs.lock().unwrap();
            let j = jobs.get(id).ok_or_else(|| AppError::internal("job vanished"))?;
            (j.request.clone(), j.workspace.clone(), j.pipeline.clone())
        };
        self.update(id, |j| {
            j.view.status = JobStatus::Preparing;
            j.view.started_at = Some(now_rfc3339());
            j.view.queue_position = 0;
        });

        // The job's config (task-050): the box as it is when the job starts, with the
        // pipeline the job was submitted with — not whatever the picker switched to while
        // the job waited (the 2026-11-29 matrix ran mostly on the last model for exactly
        // that reason). Box-level settings (VRAM, upscaler, LoRAs) apply as they are now;
        // only the pipeline is pinned to submittal (D-050-1).
        let cfg = {
            let mut c = self.config();
            c.external_engine = job_pipeline.clone();
            c
        };

        // A painted area or coloured marks on a model with no inpaint pass
        // (schema 19: the entry says so — the H3 card's editing is text and
        // reference images, no mask input): dropped, and the job runs as a
        // whole-image edit of image 1. The brush is hidden for such models in
        // the UI; this is the raw-API defence — a mask to that door would be
        // a full re-render steered by a blurred reference, not an inpaint.
        let active_model: String = cfg
            .external_engine
            .as_ref()
            .map(|e| e.model.clone())
            .unwrap_or_else(|| cfg.profile().diffusion_model.to_string_lossy().into_owned());
        let supports_inpaint = cfg
            .models
            .iter()
            .find(|m| m.model == active_model)
            .and_then(|m| m.supports_inpaint)
            .unwrap_or_else(|| !enhancer::bfl_pup(&active_model));
        let mut request = request;
        let mask_dropped = (request.mask.is_some() || request.marks.is_some()) && !supports_inpaint;
        if mask_dropped {
            request.mask = None;
            request.marks = None;
        }

        // 1. Load inputs (off the async runtime: decoding large photos is CPU work).
        let this = self.clone();
        let req2 = request.clone();
        let ws = workspace.clone();
        let (images, inputs_meta, mask, marks, ref_seeds) = tokio::task::spawn_blocking(move || -> AppResult<_> {
            let mut images = Vec::new();
            let mut metas = Vec::new();
            let mut seeds = Vec::new();
            for s in &req2.images {
                let (img, rec) = this.resolve_source(s, ws.as_deref(), req2.private)?;
                seeds.extend(this.reference_seeds(s, &img, &rec));
                images.push(img);
                metas.push(rec);
            }
            let mask = match &req2.mask {
                Some(m) => {
                    let (img, rec) = this.resolve_source(m, ws.as_deref(), req2.private)?;
                    Some((imaging::mask_from_image(&img), rec))
                }
                None => None,
            };
            let marks = match &req2.marks {
                Some(m) => Some(this.resolve_source(m, ws.as_deref(), req2.private)?.0.pixels),
                None => None,
            };
            Ok((images, metas, mask, marks, seeds))
        })
        .await
        .map_err(AppError::internal)??;
        self.check_cancel(id)?;

        // 2. Plan.
        let profile = cfg.profile().clone();
        // Sizes decided by code, per model (the product rule): the H3 door gets
        // the card's own row (4/8/16 MP, 32-px alignment, the makers' 16
        // references); every other pipeline keeps the active profile's row.
        let mut rec = self.effective_rec(&cfg, &active_model);
        // The door's own declared limits outrank the row (task-046, D-046-1): on a split
        // box the operator sized their door, so the plan never asks for more than the
        // door says it takes. The probe answers only when the door is already loaded
        // (a cold door 503s: it is planned from the row, and the step-3 caps check after
        // the load still runs for the upscaler). The bundled path is untouched: that box
        // is the service's own machine, which the 16 GB-era defaults describe.
        let mut door_cap_note: Option<String> = None;
        if cfg.external_engine.is_some() {
            let client = SdcppClient::new_url(cfg.engine_base_url()).with_api_key(cfg.engine_api_key());
            if let Ok(caps) = client.capabilities(Duration::from_secs(5)).await
                && let Some(side) = planner::door_max_side(rec.max_side, caps.limits.max_width, caps.limits.max_height)
            {
                rec.max_side = side;
                door_cap_note = Some(format!("Your door caps images at {} px on a side; the plan stays within that.", side));
            }
        }
        let vram = self.planning_vram(&cfg);
        let mask_info = mask.as_ref().map(|(m, _)| (Size::new(m.width(), m.height()), imaging::mask_bbox(m, 16), imaging::mask_coverage(m, 16)));
        let mut plan_inputs = plan_inputs(&cfg, images.iter().map(|i| i.size()).collect(), mask_info, vram);
        plan_inputs.speed_factor = self.speed_factor(&cfg);
        plan_inputs.hide_uncalibrated = !crate::speed::show_uncalibrated(&cfg, self.gpu().as_ref());
        plan_inputs.unified_memory = self.gpu().is_some_and(|g| g.unified);
        let plan = planner::plan(&request, &plan_inputs, &rec)?;
        let mut seed = request.seed.unwrap_or_else(random_seed);
        let mut notes = plan.notes.clone();
        if let Some(n) = door_cap_note {
            notes.push(n);
        }
        if mask_dropped {
            notes.push("This model has no inpaint pass (its editing is text and reference images): the marked area was not applied and the image was edited as a whole.".into());
        }
        // A seed the user chose that made one of the references (see `avoid_reference_seeds`).
        // A quick upscale runs no diffusion, so its seed does not matter.
        if request.seed.is_some()
            && plan.upscale.is_none()
            && let Some((matched, used)) = avoid_reference_seeds(seed, plan.batch_count, &ref_seeds)
        {
            notes.push(reused_seed_note(matched, used, request.images.len()));
            seed = used;
        }
        if plan.mode == ResolvedMode::Upscale && request.prompt.trim().is_empty() {
            request.prompt = self.upscale_prompt(&request);
        }
        self.update(id, |j| {
            j.view.plan = Some(plan.clone());
            j.view.seed = Some(seed);
            j.view.notes = notes;
        });

        // 3. Backend.
        // A job that also starts the server is not a fair speed sample (startup, first load).
        // External engines are matched by the file name the gateway's model reports, not by a local path.
        let ext_model = cfg.external_engine().map(|e| e.model_name.clone());
        let model_loaded = self.server.capabilities().is_some_and(|c| match &ext_model {
            Some(name) => c.model_matches(Path::new(name)),
            None => c.model_matches(&profile.diffusion_model),
        });
        let mut cold_start = false;
        if self.server.status().state != ServerState::Ready || !model_loaded {
            cold_start = true;
            self.update(id, |j| j.view.status = JobStatus::StartingBackend);
            self.emit_server();
            let r = self.server.ensure_ready(&cfg).await;
            self.emit_server();
            r?;
        }
        self.check_cancel(id)?;
        self.update(id, |j| j.view.status = JobStatus::Preparing);

        // How the upscaler runs on this build of the engine (task-047): as a DGL job on
        // the current builds (the one-shot endpoint is gone from them), on the one-shot
        // endpoint on older builds (the bundled Kokon engine). Neither: the enlargement is
        // a plain resize and the note names what's missing. Fresh, because the server
        // rescans the folder.
        let client = SdcppClient::new_url(cfg.engine_base_url()).with_api_key(cfg.engine_api_key());
        let caps = client
            .capabilities(Duration::from_secs(5))
            .await
            .ok()
            .or_else(|| self.server.capabilities())
            .unwrap_or_default();
        let upscalers_dir = cfg.external_engine().and_then(|e| e.upscalers_dir.clone());
        let esrgan = pick_upscaler(&caps, client.dgl_available().await, upscalers_dir.as_deref(), plan.upscaler.as_deref());
        let needs_esrgan = plan.upscale.is_some() || plan.output.area() as f64 > plan.content.area() as f64 * 1.21;
        let lists_planned = plan.upscaler.as_deref().is_some_and(|n| caps.has_upscaler(n, false));
        if let Some(note) = enlargement_note(plan.upscaler.as_deref(), lists_planned, esrgan.is_some(), needs_esrgan, cfg.upscaler_model.trim() != crate::config::LANCZOS, cfg.external_engine().is_some()) {
            self.update(id, |j| j.view.notes.push(note.into()));
        }
        let quick_upscale = plan.upscale.is_some();
        let icc = images.first().and_then(|i| i.icc_profile.clone());
        // The original display sizes (EXIF-oriented, before any preview resize):
        // the H3 PE's editing metadata carries the source ratio computed from
        // them (the card's row), while the door sees the prepared images.
        let ref_sizes: Vec<crate::geometry::Size> = images.iter().map(|i| i.size()).collect();
        // The active pipeline's model id (bundled: the diffusion file; external:
        // the gateway's id) — the upsampler routing and the H3 contract keys off
        // it.
        let model_name: String = cfg
            .external_engine
            .as_ref()
            .map(|e| e.model.clone())
            .unwrap_or_else(|| profile.diffusion_model.to_string_lossy().into_owned());
        let mut enhanced: Option<String> = None;
        let mut loras: Vec<AppliedLora> = Vec::new();

        let (contents, post) = if quick_upscale {
            // No diffusion: the source itself is enlarged.
            let src = images.into_iter().next().ok_or_else(|| AppError::invalid("Choose an image to upscale."))?;
            let size = src.size();
            let post = pipeline::PostProcess {
                kind: pipeline::PostKind::Plain,
                keep_alpha: true,
                working: size,
                content: crate::geometry::Rect::new(0, 0, size.width, size.height),
                output: plan.output,
                mode: plan.mode,
                outpaint: None,
            };
            (vec![src.pixels], post)
        } else {
            // 4. Build the request (CPU work).
            let plan2 = plan.clone();
            let prompt = request.prompt.clone();
            let mask_img: Option<GrayImage> = mask.as_ref().map(|(m, _)| m.clone());
            // A prompt Prompt+ wrote and the user kept (reviewed in the box) is a whole instruction.
            let written = request.enhanced_from.is_some();
            // The door's tiling is the sole authority for a pinned model (the row's
            // `vaeTileSize`, or the engine-level pin as a blanket for its models).
            let active_model: String = cfg
                .external_engine
                .as_ref()
                .map(|e| e.model.clone())
                .unwrap_or_else(|| cfg.profile().diffusion_model.to_string_lossy().into_owned());
            let model_pinned = cfg
                .models
                .iter()
                .find(|m| m.model == active_model)
                .and_then(|m| m.vae_tile_size)
                .is_some();
            let opts = pipeline::BackendOptions {
                server_vae_tile_size: cfg.effective_vae_tile_size(),
                trust_server_tile: model_pinned || cfg.external_engine().is_some_and(|e| e.vae_tile_size.is_some()),
                marks,
                written,
            };
            let prepared = tokio::task::spawn_blocking(move || pipeline::prepare(&plan2, &prompt, seed, &images, mask_img.as_ref(), &opts))
                .await
                .map_err(AppError::internal)??;
            let pipeline::PreparedJob { request: mut sd_req, mut post, enhancer: view } = prepared;
            // An externally managed engine may run a model with different sampling defaults
            // (config externalEngine.sample: steps / cfg / sampler / clear_sigmas).
            if let Some(ext) = &cfg.external_engine {
                pipeline::apply_sample_overrides(&mut sd_req, &ext.sample);
            }

            // 4a. Blend into scene: only the reading of the place the object stands in.
            if let Some(name) = &request.read_scene {
                let reading = self.read_scene(id, &client, &caps, name, &sd_req.ref_images, seed).await?;
                self.update(id, |j| {
                    j.view.scene = reading;
                    j.view.status = JobStatus::Done;
                    j.view.finished_at = Some(now_rfc3339());
                    j.view.stage = None;
                });
                return Ok(());
            }

            // 4b. Prompt enhancer: rewrites the user's prompt, looking at the references
            // exactly as the image model gets them.
            if request.enhance && enhancer::applies_to(plan.mode, plan.marks) {
                // A painted area or an expansion: Prompt+ writes what goes there, from its own view,
                // and Kokon's instruction is kept round it.
                if let Some(v) = &view {
                    let req = match &v.kind {
                        pipeline::EnhancerKind::Area { action, color } => enhancer::area_request(*action, color, &request.prompt, v.image.clone(), seed),
                        pipeline::EnhancerKind::Expand { sides } => enhancer::expand_request(sides, &request.prompt, v.image.clone(), seed),
                    };
                    enhanced = self.enhance_prompt(id, &client, &caps, &cfg, &model_name, plan.mode, &request.prompt, &[], &[], None, None, seed, Some(req), request.enhance_detail).await?;
                    if let Some(text) = &enhanced {
                        sd_req.prompt = v.prompt(&plan, text);
                    }
                } else {
                    // Marks: an edit of the marked region (its one reference).
                    let as_mode = if plan.marks { ResolvedMode::Edit } else { plan.mode };
                    enhanced = self.enhance_prompt(id, &client, &caps, &cfg, &model_name, as_mode, &request.prompt, &sd_req.ref_images, &ref_sizes, None, request.aspect_ratio.as_deref(), seed, None, request.enhance_detail).await?;
                    if let Some(text) = &enhanced {
                        if self.is_h3(&cfg, &model_name) {
                            // The H3 DiT runs on the PE's expanded caption, whole: the makers'
                            // pipeline sends exactly it. The user's words stay the job's record
                            // (and the stage's display), not the DiT's prompt.
                            sd_req.prompt = text.clone();
                        } else {
                            sd_req.prompt = pipeline::enhanced_prompt(&request.prompt, text);
                        }
                        // The rewrite understood a transparency request the keywords missed: keep the alpha.
                        post.keep_alpha |= pipeline::rewrite_wants_transparency(text);
                    }
                }
            }
            // D-041-4: the PE's ratio drives a pure t2i's size when the user left the
            // aspect on auto — the makers' pipeline uses the recommendation for
            // generation, and this box has no bucket table to round it back to
            // square. An explicit selection (a ratio or a custom size) always wins;
            // image-bearing modes keep the planned canvas (their ratio is recorded
            // on the view, as qwen's is).
            if self.is_h3(&cfg, &model_name)
                && plan.mode == ResolvedMode::Generate
                && request.images.is_empty()
                && request.mask.is_none()
                && request.marks.is_none()
                && request.outpaint.is_none()
                && request.vary.is_none()
                && request.width.is_none()
                && request.height.is_none()
                && request
                    .aspect_ratio
                    .as_deref()
                    .map(|a| a.is_empty() || a.eq_ignore_ascii_case("auto"))
                    .unwrap_or(true)
            {
                let ratio = self.job(id).and_then(|v| v.suggested_ratio.clone());
                if let (Some(ratio), Some(size)) = (ratio.as_deref(), ratio.as_deref().and_then(|r| planner::size_for_ratio(r, plan.output.area(), &rec))) {
                    if size != plan.output {
                        sd_req.width = size.width;
                        sd_req.height = size.height;
                        post.working = size;
                        post.content = crate::geometry::Rect::new(0, 0, size.width, size.height);
                        post.output = size;
                        self.update(id, |j| {
                            if let Some(p) = &mut j.view.plan {
                                p.working = size;
                                p.output = size;
                            }
                            j.view.notes.push(format!("The upsampler's {ratio} choice sizes this image (your aspect is auto)."));
                        });
                    }
                }
            }
            drop(view);
            // Prompt+ review: the prompt is the result; the user's next job makes the image.
            if request.enhance_only {
                if enhanced.is_none() {
                    let why = self.job(id).map(|j| j.notes.join(" ")).unwrap_or_default();
                    return Err(AppError::new(ErrorCode::GenerationFailed, "Prompt+ could not write a prompt; yours is unchanged.").detail(why));
                }
                self.update(id, |j| {
                    j.view.status = JobStatus::Done;
                    j.view.finished_at = Some(now_rfc3339());
                    j.view.stage = None;
                });
                return Ok(());
            }

            // 4c. The user's LoRAs, trigger words in front of the final prompt.
            loras = self.job_loras(id, &cfg, &request, &caps);
            if !loras.is_empty() {
                sd_req.prompt = lora::with_triggers(&sd_req.prompt, &loras);
                sd_req.lora = lora::request_entries(&loras);
            }

            // 5. Submit and follow: the engine reports its own job state (this build has
            // no server log of its own to parse; progress is as truthful as the engine's).
            let submitted = Instant::now();
            let accepted = client.submit(&sd_req).await?;
            drop(sd_req); // release the base64 payloads
            self.update(id, |j| {
                j.view.status = JobStatus::Running;
            });
            let mut last_poll = Instant::now() - Duration::from_secs(10);
            let mut poll_failing_since = None;
            let backend_job = loop {
                if self.is_cancelled(id) {
                    return self.cancel_running(id, &client, &accepted.id).await;
                }
                if last_poll.elapsed() >= Duration::from_millis(500) {
                    last_poll = Instant::now();
                    match client.job(&accepted.id).await {
                        Ok(bj) => {
                            poll_failing_since = None;
                            match bj.status {
                                BackendJobStatus::Completed | BackendJobStatus::Failed | BackendJobStatus::Cancelled => break bj,
                                BackendJobStatus::Queued => self.update(id, |j| j.view.stage = None),
                                BackendJobStatus::Generating => self.update(id, |j| j.view.stage = Some(BackendStage::Generating)),
                                _ => {}
                            }
                        }
                        Err(e) => {
                            let failing = poll_failing_since.get_or_insert(Instant::now());
                            // A gateway that keeps failing for half a minute is down, not
                            // flaky: say so plainly and fail the job.
                            if failing.elapsed() > Duration::from_secs(30) {
                                // An engine that has been silent for over a minute is hung,
                                // not slow: recycle it through the gateway now, so the card
                                // is free for the next job instead of waiting out the
                                // model's idle TTL (the daemon owns the process; the gateway
                                // is the only way to stop it). Best-effort.
                                let mut recycled = false;
                                if let Some(model) = cfg.external_engine.as_ref().map(|ext| ext.model.clone()) {
                                    recycled = tokio::time::timeout(Duration::from_secs(15), client.unload_model(&model))
                                        .await
                                        .ok()
                                        .and_then(|r| r.ok())
                                        .is_some();
                                }
                                let why = e.detail.clone().map(|d| format!("{} {d}", e.message)).unwrap_or_else(|| e.message.clone());
                                let message = if recycled {
                                    "The engine stopped answering mid-job; the inference server was restarted. Try again."
                                } else {
                                    "The engine stopped answering mid-job."
                                };
                                let mk = || AppError::new(ErrorCode::ServerUnavailable, message)
                                    .suggest("Check the engine box and the gateway; the next job retries the load.")
                                    .detail(why.clone());
                                self.server.mark_lost(mk());
                                self.emit_server();
                                return Err(mk());
                            }
                            if e.code == ErrorCode::NotFound
                                && poll_failing_since.is_some_and(|t| t.elapsed() > Duration::from_secs(10))
                            {
                                return Err(AppError::new(
                                    ErrorCode::GenerationFailed,
                                    "The inference server lost track of the job (it may have restarted).",
                                ));
                            }
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
            };

            match backend_job.status {
                BackendJobStatus::Completed => {}
                BackendJobStatus::Cancelled => return Err(AppError::new(ErrorCode::Cancelled, "Cancelled.")),
                _ => {
                    let msg = backend_job.error.map(|e| format!("{}: {}", e.code, e.message)).unwrap_or_default();
                    let smaller = Size::new(((plan.working.width as f64) * 0.75) as u32 / 32 * 32, ((plan.working.height as f64) * 0.75) as u32 / 32 * 32);
                    let err = translate_generation_failure(&msg, &msg, (plan.working.width, plan.working.height), Some((smaller.width, smaller.height)));
                    return self.maybe_retry_oom(id, err).await;
                }
            }
            // LoRAs slow each step (~19 % for one at 0.7 on Q4_K): not a speed sample.
            if !cold_start && loras.is_empty() {
                let key = crate::speed::machine_key(&cfg, self.gpu().as_ref(), &self.active_model_id(&cfg));
                let predicted = planner::backend_seconds(&plan, cfg.uses_sage_attention());
                if let Some(f) = self.speed.record(&key, submitted.elapsed().as_secs_f32(), predicted) {
                    tracing::info!("speed calibration {key}: x{f:.2}");
                }
            }
            let result = backend_job.result.unwrap_or_default();
            if result.images.is_empty() {
                return Err(AppError::new(ErrorCode::GenerationFailed, "The inference server returned no image."));
            }
            let post = Arc::new(post);
            let mut contents = Vec::with_capacity(result.images.len());
            for im in result.images {
                let p = post.clone();
                contents.push(
                    blocking(move || {
                        let raw = imaging::decode_image(&crate::sdcpp::b64_decode(&im.b64_json)?)?.pixels;
                        Ok(pipeline::crop_content(raw, &p))
                    })
                    .await?,
                );
            }
            (contents, Arc::try_unwrap(post).map_err(|_| AppError::internal("post-process still shared"))?)
        };

        // 6. Enlarge (ESRGAN), post-process and save.
        let post = Arc::new(post);
        let duration_start = started;
        let mask_rec = mask.map(|(_, r)| r);
        let mut records = Vec::with_capacity(contents.len());
        let count = contents.len() as u32;
        for (i, content) in contents.into_iter().enumerate() {
            let before = Size::new(content.width(), content.height());
            let target = pipeline::enlarge_target(&post);
            // Kept when the upscaler enlarges it, so the user can still see and save it.
            let original = target.map(|_| content.clone());
            let how = EnlargeOptions { tile: plan.upscale_tile, blend: cfg.upscale_blend, prescale: cfg.upscale_prescale };
            let (content, enlarged_with) = self.enlarge(id, &client, content, target, esrgan.as_ref(), how, (i as u32 + 1, count)).await?;
            let original = original.filter(|_| enlarged_with.is_some());
            self.update(id, |j| {
                j.view.status = JobStatus::Saving;
                j.view.stage = None;
            });
            let pipeline_rec = PipelineRecord {
                base: None,
                refine: None,
                refine_steps: None,
                refine_denoise: None,
                hires_upscaler: None,
                cache_threshold: None,
                enlarged_from: enlarged_with.is_some().then_some(before),
                enlarged_with,
                original_path: None, // set when the original is saved
            };
            let this = self.clone();
            let mut plan3 = plan.clone();
            // Notes added while running (fallbacks, retries) belong in the record too.
            if let Some(j) = self.job(id) {
                plan3.notes = j.notes;
            }
            let (p, req3, inputs3, mask3, icc3, ws, enh3, loras3, job3, caps3) = (post.clone(), request.clone(), inputs_meta.clone(), mask_rec.clone(), icc.clone(), workspace.clone(), enhanced.clone(), loras.clone(), job_pipeline.clone(), caps.clone());
            let rec = blocking(move || {
                let final_img = pipeline::finish(content, &p)?;
                let duration_ms = duration_start.elapsed().as_millis() as u64;
                let pipeline = (pipeline_rec != PipelineRecord::default()).then_some(pipeline_rec);
                this.save_result(&final_img, &req3, &plan3, seed + i as i64, &inputs3, mask3.as_ref(), icc3.as_deref(), duration_ms, ws.as_deref(), i, pipeline, original.as_ref(), enh3, loras3, job3, &caps3)
            })
            .await?;
            if !request.private {
                let _ = self.events.send(Event::Gallery { id: rec.id.clone(), change: "added" });
            }
            records.push(rec);
        }
        let gen_ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
        self.update(id, |j| {
            j.view.status = JobStatus::Done;
            j.view.results = records;
            j.view.finished_at = Some(now_rfc3339());
            j.view.stage = None;
        });
        // The project waiting for it gets its images even with no app open to add them.
        if !request.private {
            match self.projects.job_done(id, &gen_ids, now_ms()) {
                Ok(changes) => self.emit_projects(changes),
                Err(e) => tracing::warn!("job {id}: project list not updated: {e}"),
            }
        }
        Ok(())
    }

    /// The LoRAs job `id` uses (see `lora::resolve`); skipped ones are noted on the job.
    fn job_loras(&self, id: &str, cfg: &AppConfig, request: &GenerationRequest, caps: &Capabilities) -> Vec<AppliedLora> {
        let (loras, notes) = lora::resolve(cfg, request.loras.as_deref());
        let (loras, notes) = if !loras.is_empty() && !caps.img_feature("lora") {
            (Vec::new(), vec!["This inference engine can't use LoRAs (update it in Setup); made without them.".to_string()])
        } else {
            (loras, notes)
        };
        if !notes.is_empty() {
            self.update(id, |j| j.view.notes.extend(notes));
        }
        loras
    }

    /// Reads the place the object `name` stands in (`scene`), looking at the image as the edit
    /// model gets it. None when the engine cannot write text or the answer is not usable (noted
    /// on the job: the lab then offers the safe defaults to check). Errors only for a cancel.
    async fn read_scene(&self, id: &str, client: &SdcppClient, caps: &Capabilities, name: &str, images: &[String], seed: i64) -> AppResult<Option<crate::scene::SceneReading>> {
        if !caps.text_generation {
            self.update(id, |j| j.view.notes.push("This inference engine cannot read the scene (update it in Setup).".into()));
            return Ok(None);
        }
        let Some(image) = images.first() else { return Ok(None) };
        self.update(id, |j| {
            j.view.status = JobStatus::EnhancingPrompt;
            j.view.stage = None;
        });
        let started = Instant::now();
        let r = client.text_gen(&crate::scene::request(image.clone(), name, seed), Duration::from_secs(120), |_| {}, || self.is_cancelled(id)).await;
        let note = match r {
            Ok(done) => match crate::scene::parse(&done.text) {
                Some(reading) => {
                    tracing::info!("scene reading for {name:?} in {:.1} s: {reading:?}", started.elapsed().as_secs_f32());
                    return Ok(Some(reading));
                }
                None => {
                    tracing::warn!("scene reading: no JSON in {:?}", done.text);
                    "The scene could not be read (the answer was not usable).".to_string()
                }
            },
            Err(e) if e.code == ErrorCode::Cancelled => return Err(e),
            Err(e) => {
                tracing::warn!("scene reading failed: {} {:?}", e.message, e.detail);
                format!("The scene could not be read: {}", e.message)
            }
        };
        self.update(id, |j| j.view.notes.push(note));
        Ok(None)
    }

    /// Runs the prompt enhancer for job `id` and streams its text into the job. Returns the
    /// new prompt, or None when the job keeps the user's prompt: the engine cannot write text,
    /// or the enhancer failed (both noted on the job). Errors only for a cancel or a crash.
    #[allow(clippy::too_many_arguments)]
    /// Bridges a sidecar reply to the in-engine `text_gen` done-event shape, so the
    /// enhance path treats both token sources identically.
    fn vlm_to_textgen(d: crate::vlm::VlmReply, seed: i64) -> TextGenDone {
        TextGenDone {
            text: d.text,
            finish_reason: d.finish_reason,
            seed,
            usage: TextUsage {
                prompt_tokens: d.prompt_tokens,
                completion_tokens: d.completion_tokens,
            },
            timings: serde_json::Value::Null,
        }
    }

    async fn enhance_prompt(
        &self,
        id: &str,
        client: &SdcppClient,
        caps: &Capabilities,
        cfg: &AppConfig,
        model: &str,
        mode: ResolvedMode,
        prompt: &str,
        images: &[String],
        ref_sizes: &[crate::geometry::Size],
        canvas: Option<(u32, u32)>,
        aspect: Option<&str>,
        seed: i64,
        own: Option<TextGenRequest>,
        detail: bool,
    ) -> AppResult<Option<String>> {
        // A retry after running out of memory keeps the first prompt.
        if let Some(done) = self.jobs.lock().unwrap().get(id).and_then(|j| j.enhanced.clone()) {
            return Ok(Some(done));
        }
        // Upsampler routing, first match wins: (1) the pipeline's own endpoint
        // (models[].vlm, or its second door vlmVision for image-grounded modes -
        // schema 14) — stock engines carry no LLM, so a pipeline whose engine is
        // one points here at a sidecar serving the same weights the engine conditions
        // with; (2) the shared externalEngine.vlm — the BFL pipelines' captions come
        // from the committed bundle; (3) the engine's own LLM (bundled engines, and
        // the qwen fork's conditioner, which doubled as its PUP until the stock
        // cutover moved that pipeline to (1)).
        // The second door: t2i jobs always use the plain door; every image-bearing
        // mode (edit, area, outpaint, multi-reference, compose) uses the vision
        // door when the pipeline names one, falling back to the plain door when it
        // names one door only. Invariant: an image part never goes to a door
        // without a processor — routing is the guard (and this build's doors
        // reject vision input without a mmproj, so a routing error fails loud
        // instead of producing a blind caption).
        // D-FB: a configured VLM that is down is a hard job failure - a model trained on
        // upsampler captions degrades on the user's raw words, so there is no
        // "used as written" fallback for it.
        let pick_vision = mode != ResolvedMode::Generate;
        let pipeline_model = cfg.models.iter().find(|m| m.model == model);
        let pipeline_vlm = match (pipeline_model, pick_vision) {
            (Some(m), true) => m.vlm_vision.as_ref().or(m.vlm.as_ref()),
            (Some(m), false) => m.vlm.as_ref(),
            (None, _) => None,
        };
        // The service's key to the gateway is inherited by any VLM
        // entrypoint that names no key of its own (the one-door topology —
        // every entrypoint sits behind the same keyed gateway).
        let gw_key = cfg.external_engine.as_ref().map(|e| e.api_key.as_str());
        let vlm = match pipeline_vlm {
            Some(v) => Some(crate::vlm::VlmClient::with_inherited_key(v, gw_key)),
            None if enhancer::bfl_pup(model) => {
                let ep = match (cfg.external_engine.as_ref(), pick_vision) {
                    (Some(e), true) => e.vlm_vision.as_ref().or(e.vlm.as_ref()),
                    (Some(e), false) => e.vlm.as_ref(),
                    (None, _) => None,
                };
                ep.map(|v| crate::vlm::VlmClient::with_inherited_key(v, gw_key))
            }
            None => None,
        };
        // D-FB, contract edition: the H3 door runs on the makers' PE captions,
        // so it needs its PE door — without one the job fails instead of
        // running the DiT on the user's raw words (BFL's rule, same family).
        if self.is_h3(cfg, model) && vlm.is_none() {
            return Err(AppError::new(
                ErrorCode::InvalidConfig,
                "this model runs on its prompt-upsampler door (the makers' PE fine-tune): set its vlm entry and its promptBundle in the config",
            ));
        }
        if vlm.is_none() && !caps.text_generation {
            self.update(id, |j| j.view.notes.push("This inference engine has no prompt enhancer (update it in Setup); your prompt was used as written.".into()));
            return Ok(None);
        }
        // BFL pipelines upsample with BFL's committed prompt bundle: the config names it
        // (promptBundle, resolved against the deployment's data dir) and the service loads
        // it here, per job, so a replacement dropped into that folder applies to the next
        // job. A missing or broken bundle is a configuration failure of the job: a model
        // trained on the upsampler's captions cannot run on the user's raw words.
        let bundle = if enhancer::bfl_pup(model) {
            let dir = cfg
                .external_engine
                .as_ref()
                .and_then(|e| e.prompt_bundle_path())
                .ok_or_else(|| {
                    AppError::new(
                        ErrorCode::InvalidConfig,
                        "this pipeline has no prompt bundle configured: set its promptBundle to the BFL bundle (the service materialises it into the deployment's data dir at start)",
                    )
                })?;
            Some(crate::pup::load(&dir)?)
        } else if self.is_h3(cfg, model) {
            // The H3 door runs on the makers' PE captions (a contract model):
            // its bundle is mandatory, and it is the pipeline's own (the picker
            // entry's promptBundle), like the qwen bundles.
            let dir = cfg
                .models
                .iter()
                .find(|m| m.model == model)
                .and_then(|m| m.prompt_bundle_path())
                .ok_or_else(|| {
                    AppError::new(
                        ErrorCode::InvalidConfig,
                        "this model runs on the makers' PE captions: set its promptBundle (the deployment must carry the pup-h3 bundle in its data dir's assets folder; docs/fresh-box.md)",
                    )
                })?;
            Some(crate::pup::load(&dir)?)
        } else {
            // The Qwen path carries its own bundle too (the pipeline's promptBundle,
            // schema 13; the deployment's data dir). Unlike the BFL bundle it is not a
            // training contract: a missing or broken one falls back to the built-in
            // Qwen prompts with a job-level note — the Qwen path must never hard-fail.
            let dir = cfg
                .models
                .iter()
                .find(|m| m.model == model)
                .and_then(|m| m.prompt_bundle_path());
            match dir {
                Some(d) => match crate::pup::load(&d) {
                    Ok(b) => Some(b),
                    Err(e) => {
                        self.update(id, |j| {
                            j.view.notes.push(format!(
                                "The pipeline's prompt bundle at {} could not be loaded ({}); the built-in prompts were used.",
                                d.display(),
                                e.message
                            ))
                        });
                        None
                    }
                },
                None => None,
            }
        };
        // The BFL family must be complete before any BFL path uses it (the bbox and
        // request builders take the unwrapped form): a BFL pipeline pointed at a
        // non-BFL or partial bundle fails the job cleanly here.
        let bfl = if enhancer::bfl_pup(model) {
            Some(bundle.as_ref().expect("the BFL bundle was loaded above").bfl()?)
        } else {
            None
        };
        // BFL layout boxes: a finished caption (every table id cited) is the upsampler's
        // own output. BFL skips re-upsampling it, and the DiT gets the table as written.
        let boxes = bfl.as_ref().and_then(|b| enhancer::bfl_bbox(model, mode, prompt, canvas, b));
        if boxes.as_ref().is_some_and(|b| b.finished) {
            return Ok(Some(prompt.to_string()));
        }
        self.update(id, |j| {
            j.view.status = JobStatus::EnhancingPrompt;
            j.view.stage = None;
            j.view.enhanced_prompt = Some(String::new());
        });
        let started = Instant::now();
        // A new image from references: each reference is labelled alone first, then the scene is
        // written from the labels without the images (see `enhancer::COMPOSE_SYSTEM_PROMPT`).
        // The native one-shot style skips the dance: its I2I door is fine-tuned on exactly
        // this task, so the references go in with the request as one call.
        let own_present = own.is_some();
        // The H3 contract (D-041): the door answers the makers' JSON envelope
        // (an expanded caption and a ratio), so its turn is assembled from the
        // bundle's own files and the reply is decoded before use. One call,
        // one path — the engine-API shape and the native decode never apply.
        // Own (area/Expand) requests carry Kokon's own words, not the makers'
        // contract: they go through the ordinary path below and stay raw.
        if !own_present
            && bundle.as_ref().is_some_and(|b| b.minimax_h3)
            && let Some(v) = vlm.as_ref()
        {
            return self.enhance_h3(id, v, bundle.as_ref().expect("the H3 bundle was loaded above"), mode, prompt, images, ref_sizes, aspect, seed).await;
        }
        let req = if let Some(r) = own {
            // A painted area or an expansion: its request is made with its own view.
            r
        } else if mode == ResolvedMode::Compose
            && !enhancer::bfl_pup(model)
            && !self.is_h3(cfg, model)
            && !bundle.as_ref().is_some_and(|b| b.native && b.compose_one_shot)
        {
            let mut labels = Vec::with_capacity(images.len());
            for img in images {
                let lr = enhancer::label_request(img.clone(), prompt, seed, bundle.as_ref());
                let r = match &vlm {
                    Some(v) => v
                        .chat(&lr, Duration::from_secs(120))
                        .await
                        .map(|d| Self::vlm_to_textgen(d, lr.sampling.seed)),
                    None => client
                        .text_gen(&lr, Duration::from_secs(120), |_| {}, || self.is_cancelled(id))
                        .await,
                };
                match r {
                    Ok(done) => labels.push(enhancer::clean_label(&done.text)),
                    Err(e) if e.code == ErrorCode::Cancelled => return Err(e),
                    // D-FB: a down sidecar must not degrade a composition into unlabeled
                    // references.
                    Err(e) if vlm.is_some() => {
                        self.update(id, |j| j.view.enhanced_prompt = None);
                        return Err(e);
                    }
                    // A missing label (in-engine path only) leaves the image model to see
                    // that reference by itself.
                    Err(e) => {
                        tracing::warn!("prompt enhancer: labelling a reference failed: {} {:?}", e.message, e.detail);
                        labels.push("the subject of this reference".into());
                    }
                }
            }
            tracing::info!(
                "prompt enhancer: {} reference labels in {:.1} s: {:?}",
                labels.len(),
                started.elapsed().as_secs_f32(),
                labels
            );
            enhancer::compose_request(cfg, &labels, prompt, seed, bundle.as_ref())
        } else {
            // BFL-style models (and every non-compose case) go straight to the upsampler
            // with the references it sees.
            enhancer::request(
                cfg,
                model,
                mode,
                prompt,
                images.to_vec(),
                canvas,
                seed,
                bundle.as_ref(),
            )?
        };
        let req = if detail { enhancer::detailed(req, mode) } else { req };
        let mut text = String::new();
        let mut last_emit = Instant::now();
        // When a retry replaces a degenerate answer, the stream restarts from empty. (An
        // AtomicBool, not a Cell: the closure borrows this and the async fn must stay
        // Send for the worker task.)
        let reset = std::sync::atomic::AtomicBool::new(false);
        let mut on_delta = |d: &str| {
            if reset.swap(false, std::sync::atomic::Ordering::SeqCst) {
                text.clear();
            }
            text.push_str(d);
            // The UI follows the text at ~10 updates a second.
            if last_emit.elapsed() >= Duration::from_millis(100) {
                last_emit = Instant::now();
                let partial = text.clone();
                self.update(id, |j| j.view.enhanced_prompt = Some(partial));
            }
        };
        let mut r = match &vlm {
            // The sidecar answers a whole turn at a time (no streaming yet): the UI gets
            // the finished answer in one update.
            Some(v) => match v.chat(&req, Duration::from_secs(300)).await {
                Ok(done) => {
                    self.update(id, |j| j.view.enhanced_prompt = Some(done.text.clone()));
                    Ok(Self::vlm_to_textgen(done, req.sampling.seed))
                }
                Err(e) => {
                    // D-FB: the job fails with the actionable message; the view does not
                    // keep an empty "enhancing" box behind it.
                    self.update(id, |j| j.view.enhanced_prompt = None);
                    Err(e)
                }
            },
            None => client
                .text_gen(&req, Duration::from_secs(300), &mut on_delta, || {
                    self.is_cancelled(id)
                })
                .await,
        };
        // A degenerate answer (the table without a caption, or the user's own words
        // echoed back) is what the first call on a cold upsampler does. Running it
        // once more, warm, fixes it - do not fail the job over it.
        let mut degenerate: Option<&'static str> = match &r {
            Ok(done) => {
                boxes.as_ref().and_then(|b| enhancer::degenerate_answer(&b.original, &done.text))
            }
            Err(_) => None,
        };
        if let Some(why) = degenerate {
            tracing::info!("prompt enhancer: degenerate answer ({why}); retrying once");
            // Greedy sampling with the same seed would just write the same answer - nudge
            // the seed so the warm retry can differ.
            let mut retry = req.clone();
            retry.sampling.seed += 1;
            // The UI has been following the first answer - restart the stream on the new one.
            reset.store(true, std::sync::atomic::Ordering::SeqCst);
            self.update(id, |j| j.view.enhanced_prompt = Some(String::new()));
            r = match &vlm {
                Some(v) => match v.chat(&retry, Duration::from_secs(300)).await {
                    Ok(done) => {
                        self.update(id, |j| j.view.enhanced_prompt = Some(done.text.clone()));
                        Ok(Self::vlm_to_textgen(done, retry.sampling.seed))
                    }
                    Err(e) => {
                        self.update(id, |j| j.view.enhanced_prompt = None);
                        Err(e)
                    }
                },
                None => client
                    .text_gen(&retry, Duration::from_secs(300), &mut on_delta, || {
                        self.is_cancelled(id)
                    })
                    .await,
            };
            degenerate = match &r {
                Ok(done) => {
                    boxes.as_ref().and_then(|b| enhancer::degenerate_answer(&b.original, &done.text))
                }
                Err(_) => None,
            };
        }
        // The native PE contract: these doors answer a reasoning block plus a JSON
        // envelope (their fine-tune's output format, conditioned on the bundle's
        // own system prompt), not bare prompt text - so a reply decoded here
        // before use. Active only for a native bundle that answered through a
        // VLM: area/Expand requests carry Kokon's own words (not the fine-tune's
        // contract), so their answers stay raw, and an in-engine reply (no VLM)
        // never followed the contract to begin with. Out of contract: one warm
        // retry; a second failure keeps the raw (think-stripped) answer with a
        // note (D-PE9) - the door ran, D-FB's hard-fail stays for a down one.
        if bundle.as_ref().is_some_and(|b| b.native) && !own_present && vlm.is_some() {
            r = match r {
                Ok(done) => match crate::vlm::decode_native(&done.text) {
                    Some(nr) => {
                        if let Some(s) = &nr.suggestion {
                            self.update(id, |j| j.view.suggested_ratio = Some(s.clone()));
                        }
                        tracing::info!(
                            "prompt enhancer: native reply decoded ({} chars answer -> {} chars prompt)",
                            done.text.len(),
                            nr.prompt.len()
                        );
                        let mut fixed = done;
                        fixed.text = nr.prompt;
                        Ok(fixed)
                    }
                    None => {
                        tracing::info!("prompt enhancer: the native reply was out of contract; retrying once");
                        let mut retry = req.clone();
                        retry.sampling.seed += 1;
                        match vlm.as_ref().expect("the native decode runs only when a VLM answered").chat(&retry, Duration::from_secs(300)).await {
                            Ok(d2) => match crate::vlm::decode_native(&d2.text) {
                                Some(nr) => {
                                    if let Some(s) = &nr.suggestion {
                                        self.update(id, |j| j.view.suggested_ratio = Some(s.clone()));
                                    }
                                    tracing::info!("prompt enhancer: the retry answered in contract");
                                    let mut fixed = d2;
                                    fixed.text = nr.prompt;
                                    Ok(Self::vlm_to_textgen(fixed, retry.sampling.seed))
                                }
                                None => {
                                    // D-PE9: the door ran and answered, just out of
                                    // contract twice: keep the raw answer, noted.
                                    self.update(id, |j| {
                                        j.view.notes.push(
                                            "The prompt upsampler did not answer in its expected JSON form; its raw answer was used."
                                                .into(),
                                        );
                                    });
                                    let raw = crate::vlm::strip_think(&d2.text);
                                    let keep = if raw.trim().is_empty() {
                                        d2.text.clone()
                                    } else {
                                        raw
                                    };
                                    let mut kept = d2;
                                    kept.text = keep;
                                    Ok(Self::vlm_to_textgen(kept, retry.sampling.seed))
                                }
                            },
                            Err(e) => {
                                self.update(id, |j| j.view.enhanced_prompt = None);
                                Err(e)
                            }
                        }
                    }
                },
                other => other,
            };
        }
        let failure = match r {
            Ok(done) => {
                let written: Option<String> = match &boxes {
                    // The upsampler answered: the user's boxes go back in. A row that
                    // re-plans a locked box (IoU ≥ 0.9) takes the locked id, the locked
                    // rows stay verbatim (adopting its descriptions), its own rows follow.
                    Some(b) => {
                        let (caption, _) = bbox::split(&done.text);
                        if caption.trim().is_empty() {
                            None
                        } else {
                            let reconciled = bbox::reconcile(&done.text, &b.locked);
                            let (cap, rows) = bbox::split(&reconciled);
                            // The DiT follows the caption's sentences, not the table: if the
                            // model reworded a locked removal as a move, the object would stay.
                            let fixed = bbox::fix_remove_actions(&cap, &b.locked);
                            Some(match rows {
                                Some(rows) => format!("{} {}", fixed, serde_json::to_string(&rows).unwrap_or_default()),
                                None => fixed,
                            })
                        }
                    }
                    None => enhancer::clean(&done.text),
                };
                match written {
                    Some(t) => {
                    tracing::info!(
                        "prompt enhancer: {} tokens in {:.1} s ({}, seed {})",
                        done.usage.completion_tokens,
                        started.elapsed().as_secs_f32(),
                        done.finish_reason,
                        done.seed
                    );
                    let cut = done.finish_reason == "length";
                    self.update(id, |j| {
                        j.view.enhanced_prompt = Some(t.clone());
                        j.enhanced = Some(t.clone());
                        if cut {
                            j.view.notes.push("The prompt enhancer reached its length limit; its prompt may end abruptly.".into());
                        }
                    });
                    return Ok(Some(t));
                    }
                    None => degenerate
                        .map(|w| format!("{w} - twice"))
                        .unwrap_or_else(|| "it wrote nothing".to_string()),
                }
            },
            Err(e) if e.code == ErrorCode::Cancelled => return Err(e),
            // D-FB: a down upsampler fails the job; the generic soft-fail below is only
            // for the in-engine path.
            Err(e) if e.code == ErrorCode::Upsampler => return Err(e),
            Err(e) => {
                tracing::warn!("prompt enhancer failed: {} {:?}", e.message, e.detail);
                e.detail.clone().map(|d| format!("{} {d}", e.message)).unwrap_or(e.message)
            }
        };
        self.update(id, |j| {
            j.view.enhanced_prompt = None;
            j.view.notes.push(format!("The prompt enhancer failed ({}); your prompt was used as written.", failure.trim_end_matches('.')));
        });
        Ok(None)
    }

    /// The H3 PE's turn (D-041): the makers' contract end to end. The door's
    /// answer is its fine-tune's envelope — a reasoning block, then exactly
    /// one JSON object (`expanded_caption` and a ratio); the decode extracts
    /// both (the ratio lands on the job view's suggestion, where the t2i size
    /// re-resolution reads it). Out of contract: one warm retry; out of
    /// contract twice: the raw (think-stripped) answer is kept, noted — the
    /// native decode's discipline. A down door fails the job (D-FB): this
    /// method only receives [`crate::vlm::VlmClient`] errors.
    async fn enhance_h3(
        &self,
        id: &str,
        vlm: &crate::vlm::VlmClient,
        bundle: &crate::pup::PupBundle,
        mode: ResolvedMode,
        prompt: &str,
        images: &[String],
        ref_sizes: &[crate::geometry::Size],
        aspect: Option<&str>,
        seed: i64,
    ) -> AppResult<Option<String>> {
        self.update(id, |j| {
            j.view.status = JobStatus::EnhancingPrompt;
            j.view.stage = None;
            j.view.enhanced_prompt = Some(String::new());
        });
        let started = Instant::now();
        let refs: Vec<enhancer::H3Ref> = images
            .iter()
            .zip(ref_sizes)
            .map(|(b, s)| (b.clone(), *s))
            .collect();
        let mut turn = enhancer::h3_request(bundle, mode, prompt, &refs, aspect, seed)?;
        // The PE door is the makers' 27B fine-tune: it decodes at ~26 tok/s on this
        // box's card (11-26, 3090, pinned llama.cpp 12498, Q4_K_M — 1021 tok/s
        // prefill, 38 ms/token), and the edit budget is 16384 tokens including
        // thinking (the card's reference params). 900 s covers the full budget at
        // the measured rate with margin; the door's own boot is outside this clock.
        let mut done = vlm.chat_turn(&turn, Duration::from_secs(900)).await?;
        self.update(id, |j| j.view.enhanced_prompt = Some(done.text.clone()));
        let decoded = crate::vlm::decode_h3(&done.text, mode);
        let decoded = match decoded {
            Some(h) => Some(h),
            None => {
                tracing::info!("prompt enhancer: the H3 reply was out of contract; retrying once");
                // Greedy sampling with the same seed would write the same
                // answer — nudge the seed so the warm retry can differ.
                turn.sampling.seed += 1;
                done = vlm.chat_turn(&turn, Duration::from_secs(900)).await?;
                self.update(id, |j| j.view.enhanced_prompt = Some(done.text.clone()));
                match crate::vlm::decode_h3(&done.text, mode) {
                    Some(h) => {
                        tracing::info!("prompt enhancer: the H3 retry answered in contract");
                        Some(h)
                    }
                    None => {
                        // The door ran and answered, just out of contract twice:
                        // keep the raw answer, noted (the native decode's D-PE9 rule).
                        self.update(id, |j| {
                            j.view.notes.push(
                                "The prompt upsampler did not answer in its expected JSON form; its raw answer was used."
                                    .into(),
                            );
                        });
                        let raw = crate::vlm::strip_think(&done.text);
                        done.text = if raw.trim().is_empty() { done.text } else { raw };
                        None
                    }
                }
            }
        };
        let written = match decoded {
            Some(h) => {
                if let Some(r) = &h.ratio {
                    self.update(id, |j| j.view.suggested_ratio = Some(r.clone()));
                }
                tracing::info!(
                    "prompt enhancer: H3 reply decoded ({} chars answer -> {} chars caption, {:.1} s, {} thinking chars)",
                    h.caption.len(),
                    h.caption.len(),
                    started.elapsed().as_secs_f32(),
                    done.reasoning_chars
                );
                Some(h.caption)
            }
            None => enhancer::clean(&done.text),
        };
        match written {
            Some(t) => {
                tracing::info!(
                    "prompt enhancer: {} completion tokens in {:.1} s ({})",
                    done.completion_tokens,
                    started.elapsed().as_secs_f32(),
                    done.finish_reason
                );
                let cut = done.finish_reason == "length";
                self.update(id, |j| {
                    j.view.enhanced_prompt = Some(t.clone());
                    j.enhanced = Some(t.clone());
                    if cut {
                        j.view.notes.push("The prompt enhancer reached its length limit; its prompt may end abruptly.".into());
                    }
                });
                Ok(Some(t))
            }
            None => Err(AppError::new(
                ErrorCode::Upsampler,
                "the prompt upsampler wrote nothing usable",
            )),
        }
    }

    /// Label of an upscale request that has no prompt: the source's own prompt, if any.
    fn upscale_prompt(&self, req: &GenerationRequest) -> String {
        let source = req.images.first().and_then(|s| s.strip_prefix("gen:")).and_then(|g| self.gen_store(g).get_generation(g).ok());
        match source {
            Some(g) if !g.prompt.trim().is_empty() => g.prompt,
            _ => "Upscaled image".into(),
        }
    }

    /// Enlarges `content` with the upscaler model when [`pipeline::finish`] would resize it
    /// up to `target` by more than ~1.1x. Returns the (possibly larger) content and how the
    /// enlargement is done; upscaler failures fall back to Lanczos with a note. `image` is
    /// (this image, images in the batch), for the progress.
    #[allow(clippy::too_many_arguments)]
    async fn enlarge(&self, id: &str, client: &SdcppClient, content: image::RgbaImage, target: Option<Size>, esrgan: Option<&UpscalerRun>, how: EnlargeOptions, image: (u32, u32)) -> AppResult<(image::RgbaImage, Option<String>)> {
        let Some(target) = target else { return Ok((content, None)) };
        let size = Size::new(content.width(), content.height());
        let factor = (target.width as f64 / size.width as f64).max(target.height as f64 / size.height as f64);
        if factor <= pipeline::ESRGAN_MIN_FACTOR {
            return Ok((content, None));
        }
        let Some(run) = esrgan else { return Ok((content, Some("Lanczos".into()))) };
        self.update(id, |j| {
            j.view.status = JobStatus::Running;
            j.view.stage = Some(BackendStage::Upscaling);
            j.view.step = None;
            j.view.image = Some(image);
            j.view.seconds_per_step = None;
        });
        let content = Arc::new(content);
        let r = self.esrgan_enlarge(id, client, content.clone(), target, run, how).await;
        let r = match r {
            Ok(Some(img)) if how.blend < 1.0 => {
                let src = content.clone();
                blocking(move || Ok(pipeline::blend_with_lanczos(img, &src, how.blend))).await.map(Some)
            }
            r => r,
        };
        let content = Arc::try_unwrap(content).unwrap_or_else(|a| (*a).clone());
        match r {
            Ok(Some(img)) => Ok((img, Some(run.name.clone()))),
            Ok(None) => Ok((content, None)),
            Err(e) if e.code == ErrorCode::Cancelled => Err(e),
            Err(e) => {
                tracing::warn!("upscaler failed, using Lanczos: {} {:?}", e.message, e.detail);
                self.update(id, |j| j.view.notes.push(format!("Upscaler model failed ({}); enlarged with Lanczos.", e.message)));
                Ok((content, Some("Lanczos".into())))
            }
        }
    }

    async fn esrgan_enlarge(&self, id: &str, client: &SdcppClient, content: Arc<image::RgbaImage>, target: Size, run: &UpscalerRun, how: EnlargeOptions) -> AppResult<Option<image::RgbaImage>> {
        // Requests are sized for the x4 model; the server tiles each one at `how.tile` px.
        let size = Size::new(content.width(), content.height());
        let input = if how.prescale { pipeline::prescale_size(size, target, 4) } else { size };
        let Some(ep) = pipeline::esrgan_plan(input, target, 4) else { return Ok(None) };
        let tile_px = how.tile;
        let c = content.clone();
        let input = Arc::new(blocking(move || Ok(imaging::resize(&c, ep.input.width, ep.input.height))).await?);
        let mut stitcher = pipeline::Stitcher::new(ep.input);
        // Tiles are the upscaler's steps: (done, total) and the measured time per tile.
        let total = ep.tiles.len() as u32;
        self.update(id, |j| j.view.step = Some((0, total)));
        let started = Instant::now();
        for (k, tile) in ep.tiles.iter().enumerate() {
            self.check_cancel(id)?;
            let (inp, t) = (input.clone(), *tile);
            let up = match &run.dgl_path {
                // The current builds' path: the tile rides in the DGL job's source and the
                // upscaler loads from the door's own folder (task-047).
                Some(path) => self.dgl_upscale_tile(id, client, &inp, t, path, tile_px).await?,
                // Older builds (the bundled engine): the one-shot endpoint.
                None => {
                    let png = blocking(move || pipeline::tile_png_b64(&inp, &t)).await?;
                    let resp = client.upscale(&UpscaleRequest { image: png, upscaler: Some(run.name.clone()), tile_size: (tile_px > 0).then_some(tile_px), output_format: "png".into() }).await?;
                    blocking(move || imaging::decode_engine_image(&crate::sdcpp::b64_decode(&resp.images[0].b64_json)?, pipeline::ESRGAN_MAX_OUTPUT_SIDE)).await?
                }
            };
            stitcher.add(tile, &up)?;
            let done = k as u32 + 1;
            let per_tile = started.elapsed().as_secs_f32() / done as f32;
            self.update(id, |j| {
                j.view.step = Some((done, total));
                j.view.seconds_per_step = Some(per_tile);
            });
        }
        Ok(Some(blocking(move || stitcher.finish(&content)).await?))
    }

    /// One tile as a DGL job on the engine (the current builds' upscale path, task-047):
    /// the pixels ride in the graph source (the API takes a source string, there is no
    /// image upload), the upscaler loads from the door's own folder (its DGL file policy
    /// only reaches its model directories), and the result comes back as encoded media.
    async fn dgl_upscale_tile(&self, id: &str, client: &SdcppClient, input: &Arc<image::RgbaImage>, tile: pipeline::Tile, path: &str, tile_px: u32) -> AppResult<image::RgbaImage> {
        let (w, h) = (tile.rect.width, tile.rect.height);
        let input = input.clone();
        let rgb = blocking(move || Ok(pipeline::tile_raw_rgb_b64(&input, &tile))).await?;
        let loader_tile = if tile_px > 0 { tile_px } else { 128 };
        let graph = pipeline::dgl_upscale_graph(path, loader_tile, w, h, &rgb);
        let job = client.dgl_submit(&graph).await?;
        loop {
            self.check_cancel(id)?;
            tokio::time::sleep(Duration::from_secs(1)).await;
            let j = client.job(&job).await?;
            match j.status {
                crate::sdcpp::BackendJobStatus::Completed => {
                    let media = j
                        .result
                        .and_then(|r| r.media.into_iter().next())
                        .ok_or_else(|| AppError::new(ErrorCode::GenerationFailed, "The upscaler returned no image."))?;
                    if media.b64_json.is_empty() {
                        let msg = media.error.map(|v| v.to_string()).unwrap_or_else(|| "no media".into());
                        return Err(AppError::new(ErrorCode::GenerationFailed, "The upscaler returned no image.").detail(msg));
                    }
                    let bytes = crate::sdcpp::b64_decode(&media.b64_json)?;
                    return blocking(move || imaging::decode_engine_image(&bytes, pipeline::ESRGAN_MAX_OUTPUT_SIDE)).await;
                }
                crate::sdcpp::BackendJobStatus::Failed | crate::sdcpp::BackendJobStatus::Cancelled => {
                    let msg = j.error.map(|e| format!("{} ({})", e.message, e.code)).unwrap_or_else(|| "the DGL job ended without a result".into());
                    return Err(AppError::new(ErrorCode::GenerationFailed, "The upscaler job failed on the engine.").detail(msg));
                }
                _ => {}
            }
        }
    }

    async fn cancel_running(&self, id: &str, client: &SdcppClient, backend_id: &str) -> AppResult<()> {
        match client.cancel(backend_id).await {
            Ok(CancelOutcome::Cancelled) | Ok(CancelOutcome::AlreadyFinished) | Ok(CancelOutcome::NotFound) => {}
            Ok(CancelOutcome::NotInterruptible) | Err(_) => {
                // This engine build cannot interrupt a running job: the result is
                // discarded when it lands, and the engine frees itself.
                self.update(id, |j| j.view.notes.push("The engine will finish this image; the result is discarded.".into()));
            }
        }
        Err(AppError::new(ErrorCode::Cancelled, "Cancelled."))
    }

    /// One automatic retry for out-of-memory: enable VAE tiling, then lower resolution.
    async fn maybe_retry_oom(&self, id: &str, err: AppError) -> AppResult<()> {
        let can_retry = err.code == ErrorCode::OutOfMemory && !self.jobs.lock().unwrap().get(id).map(|j| j.retried_oom).unwrap_or(true);
        if !can_retry {
            return Err(err);
        }
        self.update(id, |j| {
            j.retried_oom = true;
            let tiled = j.view.plan.as_ref().map(|p| p.vae_tiling).unwrap_or(false);
            j.request.advanced.vae_tiling = Some(true);
            if tiled {
                j.request.resolution = match j.request.resolution {
                    ResolutionMode::K4 => ResolutionMode::K2,
                    ResolutionMode::K2 | ResolutionMode::Source | ResolutionMode::Custom => ResolutionMode::K15,
                    _ => ResolutionMode::K1,
                };
                j.request.width = None;
                j.request.height = None;
                j.view.notes.push("Ran out of GPU memory; retrying at a lower resolution.".into());
            } else {
                j.view.notes.push("Ran out of GPU memory; retrying with memory optimization.".into());
            }
            j.view.status = JobStatus::Queued;
            j.view.stage = None;
            j.view.step = None;
        });
        // Re-queue at the front.
        {
            let mut order = self.order.lock().unwrap();
            if let Some(pos) = order.iter().position(|x| x == id) {
                order.remove(pos);
            }
            order.push_front(id.to_string());
        }
        self.wake.notify_one();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn save_result(
        &self,
        img: &image::RgbaImage,
        req: &GenerationRequest,
        plan: &Plan,
        seed: i64,
        inputs: &[InputRecord],
        mask: Option<&InputRecord>,
        icc: Option<&[u8]>,
        duration_ms: u64,
        workspace: Option<&Path>,
        index: usize,
        mut pipeline: Option<PipelineRecord>,
        original: Option<&image::RgbaImage>,
        enhanced_prompt: Option<String>,
        loras: Vec<AppliedLora>,
        // The job's own pipeline (task-050) — the model and sample values it ran with, even
        // if the picker switched since it was submitted. `None` for bundled engines.
        job_pipeline: Option<ExternalEngine>,
        // The job's door, as it reported itself when the job ran (not the shared server
        // state, which a mid-run /models/switch overwrites).
        caps: &Capabilities,
    ) -> AppResult<GenerationRecord> {
        let cfg = self.config();
        let id = new_id();
        let now = chrono::Local::now();
        let store = if req.private {
            &self.private_store
        } else {
            &self.store
        };
        let (dir, time) = if req.private {
            (self.private_dir.join("out"), now.format("%H%M%S").to_string())
        } else {
            // Multi-user (D-MU5): the user's own folder in the gallery — "their Pictures";
            // with project_folders the job's project nests inside it (D-030-3).
            output_place(&cfg, req.project.as_deref(), req.user.as_deref(), &now)
        };
        std::fs::create_dir_all(&dir)
            .map_err(|e| AppError::io("create the output folder", &dir, e))?;
        let words: Vec<&str> = req.prompt.split_whitespace().take(6).collect();
        let stem = format!("{time}-{}-{seed}", paths::sanitize_file_stem(&words.join(" ")));
        // HDR from a HEIC source forces an Ultra HDR JPEG; otherwise the requested format.
        let (hdr, hdr_note) = hdr_for(img, req, plan, inputs);
        let format = if hdr.is_some() { OutputFormat::Jpeg } else { plan.output_format };
        let file = paths::unique_path(dir.join(format!("{stem}.{}", format.ext())), &[]);

        if let Some(o) = original {
            let path = store.original_path(&id);
            let saved = (|| {
                if let Some(d) = path.parent() {
                    std::fs::create_dir_all(d).map_err(|e| AppError::io("create the originals folder", d, e))?;
                }
                write_atomic(&path, &imaging::encode_png(o, &[], icc, true)?)
            })();
            match (saved, pipeline.as_mut()) {
                (Ok(()), Some(p)) => p.original_path = Some(path.to_string_lossy().into_owned()),
                (Err(e), _) => tracing::warn!("could not keep the pre-upscale image of {id}: {} {:?}", e.message, e.detail),
                _ => {}
            }
        }

        let mode = match plan.mode {
            ResolvedMode::Generate => "generate",
            ResolvedMode::Edit => "edit",
            ResolvedMode::Inpaint => "inpaint",
            ResolvedMode::Outpaint => "outpaint",
            ResolvedMode::MultiReference => "multi_reference",
            ResolvedMode::Compose => "compose",
            ResolvedMode::Upscale => "upscale",
        };
        // The external engine's sample overrides (config externalEngine.sample) change what is
        // actually sent: the metadata records the values that were run, not the planned ones
        // (which describe the quality preset, not the model's recipe) — from the job's own
        // pipeline (task-050), not whatever the picker switched to since.
        let (rec_steps, rec_cfg, rec_sampler) = match &job_pipeline {
            Some(p) => pipeline::effective_sample(plan.steps, plan.cfg, &plan.sampler, &p.sample),
            None => (plan.steps, plan.cfg, plan.sampler.clone()),
        };
        let mut rec = GenerationRecord {
            id: id.clone(),
            created_at: now_rfc3339(),
            mode: mode.into(),
            // An enhanced job records the prompt the image was made from, and the user's.
            // A reviewed prompt (written by Prompt+, then sent by the user) keeps the user's words too.
            original_prompt: enhanced_prompt.is_some().then(|| req.prompt.clone()).or_else(|| req.enhanced_from.clone().filter(|p| !p.trim().is_empty())),
            prompt: enhanced_prompt.unwrap_or_else(|| req.prompt.clone()),
            loras,
            negative_prompt: plan.negative_prompt.clone(),
            seed,
            width: img.width(),
            height: img.height(),
            working_width: plan.working.width,
            working_height: plan.working.height,
            // Kokon's own engine records the profile's model. An external engine records the
            // name its door reported for itself — from the job's own caps (task-050): the
            // gateway, not Kokon, decides what is loaded.
            model: job_pipeline
                .as_ref()
                .and_then(|_| (!caps.model.name.is_empty()).then(|| caps.model.name.clone()))
                .unwrap_or_else(|| cfg.profile().model_name()),
            // ...and, when the engine is external, the tenant it was sent to: the reported
            // name alone cannot distinguish tenants that serve the same file name
            // (2026-11-12 box: klein and qwen-full both report "model-Q8_0.gguf"). The job's
            // own pipeline (task-050), not whatever the picker switched to since.
            external_model: job_pipeline.map(|p| p.model),
            sampler: rec_sampler,
            scheduler: None,
            steps: rec_steps,
            cfg: rec_cfg,
            strength: plan.strength,
            quality: serde_json::to_value(plan.quality).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default(),
            resolution: serde_json::to_value(plan.resolution).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default(),
            references: inputs
                .iter()
                .enumerate()
                .map(|(i, r)| ReferenceRecord { index: i, input_id: r.id.clone(), original_path: r.original_path.clone(), width: r.width, height: r.height })
                .collect(),
            mask_input_id: mask.map(|m| m.id.clone()),
            outpaint: plan.outpaint.map(|o| o.expansion),
            file_path: file.to_string_lossy().into_owned(),
            extra_paths: vec![],
            favorite: false,
            parent_id: req.parent_id.clone(),
            duration_ms,
            notes: plan.notes.clone(),
            app_version: APP_VERSION.into(),
            backend_version: None,
            client: req.client.clone(),
            user: req.user.clone(),
            request: serde_json::to_value(req).unwrap_or_default(),
            pipeline,
            hidden: req.hidden,
        };
        rec.notes.extend(hdr_note);
        let bytes = match &hdr {
            Some(gm) => crate::hdr::encode_ultra_hdr(img, icc, gm, 95).map_err(|e| AppError::new(ErrorCode::Internal, "Failed to encode the HDR JPEG.").detail(e))?,
            None => encode_output(img, format, &rec, icc)?,
        };
        write_atomic(&file, &bytes)?;

        // Optional copy to a caller-chosen path (MCP / API), validated and never overwriting.
        if let Some(out) = &req.output_path {
            let mut roots = vec![cfg.output_dir.clone()];
            if let Some(w) = workspace {
                roots.push(w.to_path_buf());
            }
            let input_paths: Vec<PathBuf> = inputs.iter().filter_map(|r| r.original_path.as_ref().map(PathBuf::from)).collect();
            let raw = if index == 0 { out.clone() } else { numbered(out, index) };
            let target = paths::resolve_output_path(&raw, workspace, &roots, &input_paths)?;
            if let Some(d) = target.parent() {
                std::fs::create_dir_all(d).map_err(|e| AppError::io("create the output folder", d, e))?;
            }
            let ext = target.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            let fmt = match ext.as_str() {
                "jpg" | "jpeg" => OutputFormat::Jpeg,
                "webp" => OutputFormat::Webp,
                _ => OutputFormat::Png,
            };
            let data = if fmt == format { bytes.clone() } else { encode_output(img, fmt, &rec, icc)? };
            write_atomic(&target, &data)?;
            rec.extra_paths.push(target.to_string_lossy().into_owned());
        }
        drop(bytes);
        let thumb = imaging::thumbnail(img, 512);
        if let Ok(j) = imaging::encode_jpeg(&thumb, 85) {
            let _ = std::fs::write(store.thumb_path(&id), j);
        }
        store.insert_generation(&rec)?;
        Ok(rec)
    }
}

/// The gain map to attach when the source is an HDR HEIC and the user kept HDR on
/// (`advanced.hdr`, default on), plus a note saying what happened. Only for results that
/// keep the source's framing (edit, inpaint, upscale); every failure falls back to SDR.
fn hdr_for(img: &image::RgbaImage, req: &GenerationRequest, plan: &Plan, inputs: &[InputRecord]) -> (Option<crate::hdr::GainMap>, Option<String>) {
    let Some(src) = inputs.first().filter(|r| r.format == "heic" && r.hdr) else { return (None, None) };
    if req.advanced.hdr == Some(false) {
        return (None, None);
    }
    if !matches!(plan.mode, ResolvedMode::Edit | ResolvedMode::Inpaint | ResolvedMode::Upscale) {
        return (None, Some("HDR not kept: only edits, inpainting and upscales keep the source's framing.".into()));
    }
    if !crate::hdr::same_framing((src.width, src.height), img.dimensions()) {
        return (None, Some("HDR not kept: the result's framing differs from the HEIC source.".into()));
    }
    let Some(ffmpeg) = crate::hdr::find_ffmpeg() else {
        return (None, Some("HDR not kept: ffmpeg was not found on PATH (needed to read the HEIC gain map).".into()));
    };
    let attempt = || -> Result<(crate::hdr::GainMap, f32), String> {
        let path = Path::new(&src.path);
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let info = crate::heif::gain_map(&bytes).ok_or("no ISO 21496-1 gain map")?;
        let gm = crate::hdr::read_heic_gain_map(&ffmpeg, path, &info)?;
        let base = imaging::decode_image(&bytes).map_err(|e| e.message)?.pixels;
        if !crate::hdr::same_framing(base.dimensions(), gm.image.dimensions()) {
            return Err("gain map and image disagree on orientation".into());
        }
        Ok(crate::hdr::adapt_gain_map(&gm, &base, img))
    };
    match attempt() {
        Ok((gm, kept)) => {
            let note = format!("HDR kept from the HEIC source (Ultra HDR JPEG); the HDR boost was kept on {:.0}% of the image and faded where the edit changed brightness.", kept * 100.0);
            (Some(gm), Some(note))
        }
        Err(e) => {
            tracing::warn!("HDR gain map failed: {e}");
            (None, Some(format!("HDR not kept: {e}.")))
        }
    }
}

/// The folder of a result that is not private and the time its file name starts with: one folder
/// per day (`2026-11-11/143005-...`), or with `project_folders` one per project, where the name
/// carries the date too (`Holiday photos/2026-11-11-143005-...`). A result with no project, or a
/// title that leaves no folder name, goes to the day's folder. In multi-user mode a named
/// account's results live under its own folder first (D-MU5): `<output>/<name>/…`; a project
/// folder nests inside it (D-030-3: `<output>/<name>/<project title>/`), while single-user and
/// MCP/API results keep the stock layout exactly.
fn output_place(cfg: &AppConfig, project: Option<&str>, user: Option<&str>, now: &chrono::DateTime<chrono::Local>) -> (PathBuf, String) {
    let base = user
        .map(|u| cfg.output_dir.join(u))
        .unwrap_or_else(|| cfg.output_dir.clone());
    match project.filter(|_| cfg.project_folders).and_then(paths::folder_name) {
        Some(folder) => (base.join(folder), now.format("%Y-%m-%d-%H%M%S").to_string()),
        None => (base.join(now.format("%Y-%m-%d").to_string()), now.format("%H%M%S").to_string()),
    }
}

fn numbered(path: &str, i: usize) -> String {
    let p = Path::new(path);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "image".into());
    let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    p.with_file_name(format!("{stem}-{}{ext}", i + 1)).to_string_lossy().into_owned()
}

pub fn encode_output(img: &image::RgbaImage, format: OutputFormat, rec: &GenerationRecord, icc: Option<&[u8]>) -> AppResult<Vec<u8>> {
    match format {
        OutputFormat::Png => {
            let text = rec.png_text();
            let pairs: Vec<(&str, &str)> = text.iter().map(|(k, v)| (*k, v.as_str())).collect();
            imaging::encode_png(img, &pairs, icc, false)
        }
        OutputFormat::Jpeg => Ok(imaging::encode_jpeg(img, 95)?),
        OutputFormat::Webp => Ok(imaging::encode_webp_lossless(img)?),
    }
}

/// Milliseconds since 1970, as the UI's `Date.now()`.
pub fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> AppResult<()> {
    let tmp = path.with_extension(format!("{}.part", path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()));
    std::fs::write(&tmp, bytes).map_err(|e| AppError::io("write the image", &tmp, e))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        AppError::io("save the image", path, e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The UI's activeModel is the row the service plans with: the model's own
    /// `recommendedSettings` row from the config data (D-044-12 — data, not code),
    /// else the profile's row. Never a stale profile for the wrong model.
    #[test]
    fn active_model_info_reads_the_model_row_from_config() {
        let dir = tempfile::tempdir().unwrap();
        let h3dir = dir.path().join("pup-h3");
        std::fs::create_dir_all(&h3dir).unwrap();
        std::fs::write(h3dir.join("manifest.json"), r#"{"family":"minimax-h3"}"#).unwrap();
        let qdir = dir.path().join("pup-q");
        std::fs::create_dir_all(&qdir).unwrap();
        std::fs::write(qdir.join("manifest.json"), r#"{"family":"qwen"}"#).unwrap();

        // The H3 row exactly as this box carries it in the config data (D-044-12):
        // the makers' card — presets 4/8/16 MP, 32-px alignment, 4096 max side
        // (the 52491bd build's cap), 16-reference max, the measured 24 GB peak.
        let h3_row = crate::config::RecommendedSettings {
            sampler: "euler".into(),
            area_fast: 4 * 1024 * 1024,
            area_balanced: 8 * 1024 * 1024,
            area_quality: 16 * 1024 * 1024,
            align: 32,
            max_side: 4096,
            max_references: 16,
            buckets: false,
            measured_peak_mib: Some(23_552),
            ..Default::default()
        };

        let mut cfg = AppConfig { sdcpp_dir: dir.path().join("sdcpp"), ..AppConfig::default() };
        // The model row carries its own size row: the service plans with it.
        cfg.external_engine = Some(crate::config::ExternalEngine {
            model: "x-h3-image".into(),
            model_name: "model-Q4_K_M.gguf".into(),
            prompt_bundle: h3dir.to_str().unwrap().into(),
            ..Default::default()
        });
        cfg.models = vec![crate::config::ExternalModel {
            model: "x-h3-image".into(),
            prompt_bundle: h3dir.to_str().unwrap().into(),
            recommended_settings: Some(h3_row),
            ..Default::default()
        }];
        let e = Engine::new(cfg.clone(), dir.path()).unwrap();
        let am = e.active_model_info(&cfg);
        assert_eq!(am.model, "x-h3-image");
        assert_eq!(am.max_references, 16);
        assert_eq!(am.preset_areas, crate::config::PresetAreas { fast: 4_194_304, balanced: 8_388_608, quality: 16_777_216 });

        // A model row without its own row: the profile row, not the H3 row.
        cfg.external_engine = Some(crate::config::ExternalEngine {
            model: "x-q-image".into(),
            model_name: "model-Q4_K_M.gguf".into(),
            prompt_bundle: qdir.to_str().unwrap().into(),
            ..Default::default()
        });
        cfg.models = vec![crate::config::ExternalModel {
            model: "x-q-image".into(),
            prompt_bundle: qdir.to_str().unwrap().into(),
            ..Default::default()
        }];
        let e2 = Engine::new(cfg.clone(), dir.path()).unwrap();
        let am2 = e2.active_model_info(&cfg);
        let prof = cfg.profile().recommended_settings.clone();
        assert_eq!(am2.model, "x-q-image");
        assert_eq!(am2.max_references, prof.max_references);
        assert_eq!(am2.preset_areas.quality, prof.area_quality);

        // The bundled engine: the profile's own file names the row.
        cfg.external_engine = None;
        let e3 = Engine::new(cfg.clone(), dir.path()).unwrap();
        let am3 = e3.active_model_info(&cfg);
        assert_eq!(am3.model, cfg.profile().diffusion_model.file_name().unwrap().to_string_lossy().into_owned());
        assert_eq!(am3.max_references, prof.max_references);
    }

    /// A job keeps the pipeline it was submitted with (task-050): `submit` takes a snapshot
    /// of the active external engine, and a model switched in the picker afterwards does not
    /// move the queued job.
    #[test]
    fn a_job_carries_the_pipeline_it_was_submitted_with() {
        let dir = tempfile::tempdir().unwrap();
        let _cfgdir = use_config_dir(&dir.path().join("cfg"));
        let mut cfg = AppConfig { sdcpp_dir: dir.path().join("sdcpp"), ..AppConfig::default() };
        cfg.external_engine = Some(ExternalEngine {
            gateway: "http://127.0.0.1:8080".into(),
            model: "ten-a".into(),
            model_name: "model-a.gguf".into(),
            ..Default::default()
        });
        let e = Engine::new(cfg, dir.path()).unwrap();

        let job = e.submit(GenerationRequest { prompt: "a quiet room".into(), ..Default::default() }, None).unwrap();
        assert_eq!(job.model.as_deref(), Some("ten-a"), "the job names the pipeline it was submitted with");
        let snap = e.jobs.lock().unwrap().get(&job.id).unwrap().pipeline.clone();
        assert_eq!(snap.as_ref().map(|p| p.model.as_str()), Some("ten-a"));

        // The picker switches to another model (the two moves /models/switch makes).
        let mut switched = e.config();
        switched.external_engine = Some(ExternalEngine {
            gateway: "http://127.0.0.1:8080".into(),
            model: "ten-b".into(),
            model_name: "model-b.gguf".into(),
            ..Default::default()
        });
        e.set_config(switched).unwrap();
        e.server.switch_external_caps("ten-b");

        // The active model moved on; the queued job did not.
        assert_eq!(e.active_model_id(&e.config()), "ten-b");
        let snap = e.jobs.lock().unwrap().get(&job.id).unwrap().pipeline.clone();
        assert_eq!(snap.as_ref().map(|p| p.model.as_str()), Some("ten-a"), "a switch does not move a queued job");
        assert_eq!(e.job(&job.id).unwrap().model.as_deref(), Some("ten-a"));
    }

    /// A one-listener stand-in for the gateway's two image doors (task-050): requests to
    /// `/<tenant>/sdcpp/v1/*` answer as that tenant's door — capabilities (the tenant's own
    /// model name), an img_gen accept, one completed job with a 1×1 image, no DGL scripts.
    /// Every request line is recorded, so a test can assert which door a job ran on.
    async fn two_door_gateway(a_name: &str, b_name: &str) -> (u16, Arc<Mutex<Vec<String>>>) {
        use base64::Engine as _;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let png = {
            let img = image::RgbaImage::new(1, 1);
            base64::engine::general_purpose::STANDARD.encode(imaging::encode_png(&img, &[], None, true).unwrap())
        };
        let seen = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (a, b) = (a_name.to_string(), b_name.to_string());
        let seen_gate = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let seen = seen_gate.clone();
                let a = a.clone();
                let b = b.clone();
                let png = png.clone();
                tokio::spawn(async move {
                    let mut req = Vec::new();
                    let mut buf = [0u8; 8192];
                    loop {
                        let Ok(n) = sock.read(&mut buf).await else { return };
                        if n == 0 {
                            break;
                        }
                        req.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&req).to_string();
                        if let Some(end) = text.find("\r\n\r\n") {
                            let len = text
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap())
                                })
                                .unwrap_or(0);
                            if req.len() >= end + 4 + len {
                                break;
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&req).to_string();
                    let line = text.lines().next().unwrap_or("").to_string();
                    seen.lock().unwrap().push(line.clone());
                    let mut parts = line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
                    let is_sdcpp = seg.len() >= 3 && seg[1] == "sdcpp" && seg[2] == "v1";
                    let (status, body) = if is_sdcpp && method == "GET" {
                        let name = if seg[0] == "ten-a" { a } else { b };
                        match seg.get(3).copied().unwrap_or("") {
                            "capabilities" => (200, serde_json::json!({ "model": { "name": name }, "supported_modes": ["img_gen"] }).to_string()),
                            "scripts" => (404, "Not Found".to_string()),
                            "jobs" => (200, serde_json::json!({
                                "id": seg.get(4).copied().unwrap_or(""),
                                "status": "completed",
                                "result": { "images": [{ "index": 0, "b64_json": png }] }
                            }).to_string()),
                            _ => (404, "Not Found".to_string()),
                        }
                    } else if is_sdcpp && method == "POST" && seg.get(3) == Some(&"img_gen") {
                        (202, r#"{"id":"job-1"}"#.to_string())
                    } else {
                        (404, "Not Found".to_string())
                    };
                    let head = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    if sock.write_all(head.as_bytes()).await.is_err() || sock.write_all(body.as_bytes()).await.is_err() {
                        return;
                    }
                    let _ = sock.flush().await;
                });
            }
        });
        (port, seen)
    }

    /// End to end on two mock doors (task-050, the 2026-11-29 matrix): the job is submitted
    /// under tenant A, the picker then switches to tenant B, and the job still runs A — it
    /// loads A's door, plans A's row and records A; B's door never sees a request.
    #[tokio::test]
    async fn a_queued_job_runs_the_model_it_was_submitted_with() {
        let dir = tempfile::tempdir().unwrap();
        let _cfgdir = use_config_dir(&dir.path().join("cfg"));
        let (port, seen) = two_door_gateway("model-a.gguf", "model-b.gguf").await;

        // Two rows, deliberately different: A plans 4 MP at align 32 on euler, B 1 MP on lms.
        let row_a = crate::config::RecommendedSettings {
            sampler: "euler".into(),
            area_fast: 4 * 1024 * 1024,
            area_balanced: 8 * 1024 * 1024,
            area_quality: 16 * 1024 * 1024,
            align: 32,
            max_side: 4096,
            max_references: 16,
            buckets: false,
            ..Default::default()
        };
        let row_b = crate::config::RecommendedSettings {
            sampler: "lms".into(),
            area_fast: 1024 * 1024,
            area_balanced: 1536 * 1536,
            area_quality: 2048 * 2048,
            align: 16,
            max_side: 2048,
            max_references: 10,
            buckets: false,
            ..Default::default()
        };
        let mut cfg = AppConfig { sdcpp_dir: dir.path().join("sdcpp"), ..AppConfig::default() };
        cfg.external_engine = Some(ExternalEngine {
            gateway: format!("http://127.0.0.1:{port}"),
            model: "ten-a".into(),
            model_name: "model-a.gguf".into(),
            ..Default::default()
        });
        cfg.models = vec![
            crate::config::ExternalModel { model: "ten-a".into(), recommended_settings: Some(row_a), ..Default::default() },
            crate::config::ExternalModel { model: "ten-b".into(), recommended_settings: Some(row_b), ..Default::default() },
        ];
        let e = Engine::new(cfg, dir.path()).unwrap();

        // Submitted under A …
        let job = e.submit(GenerationRequest { prompt: "a quiet room".into(), ..Default::default() }, None).unwrap();
        assert_eq!(job.model.as_deref(), Some("ten-a"));
        // … then the picker switches to B (the same moves /models/switch makes).
        let mut switched = e.config();
        switched.external_engine = Some(ExternalEngine {
            gateway: format!("http://127.0.0.1:{port}"),
            model: "ten-b".into(),
            model_name: "model-b.gguf".into(),
            ..Default::default()
        });
        e.set_config(switched).unwrap();
        e.server.switch_external_caps("ten-b");

        // The job runs A, not B.
        e.clone().run_job(&job.id).await.unwrap();
        let done = e.job(&job.id).unwrap();
        assert_eq!(done.status, JobStatus::Done);
        assert_eq!(done.model.as_deref(), Some("ten-a"));
        let rec = &done.results[0];
        assert_eq!(rec.external_model.as_deref(), Some("ten-a"), "the record names the door it ran on");
        assert_eq!(rec.model, "model-a.gguf", "A's door reported itself");
        assert_eq!(rec.sampler, "euler", "A's recipe, not B's");
        // The plan took A's row: its fast tier is 4 MP, B's would be 1 MP.
        let area = done.plan.as_ref().unwrap().output.area();
        assert!((3 * 1024 * 1024..=5 * 1024 * 1024).contains(&area), "planned on A's 4 MP row, not B's 1 MP: {area}");
        // Only A's door ever saw a request.
        let seen = seen.lock().unwrap().join("\n");
        assert!(seen.contains("/ten-a/sdcpp/v1/img_gen"), "A's door received the job:\n{seen}");
        assert!(!seen.contains("ten-b"), "B's door was never asked for:\n{seen}");
    }

    /// End to end on a real iPhone HEIC (QLS_TEST_HEIC, ffmpeg on PATH): import, simulated
    /// edit (left half 2 stops darker), HDR decision and Ultra HDR file. QLS_TEST_OUT keeps it.
    #[test]
    fn heic_edit_keeps_hdr() {
        let Ok(p) = std::env::var("QLS_TEST_HEIC") else { return };
        if crate::hdr::find_ffmpeg().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(dir.path()).unwrap();
        let bytes = std::fs::read(&p).unwrap();
        let input = store.put_input(&bytes, Some("IMG.HEIC"), Some(&p)).unwrap();
        assert_eq!(input.format, "heic");
        assert!(input.hdr);
        assert!(store.input_display_path(&input.id).is_file());

        let mut edited = imaging::decode_image(&bytes).unwrap().pixels;
        let w = edited.width();
        for (x, _, px) in edited.enumerate_pixels_mut() {
            if x < w / 2 {
                for c in 0..3 {
                    px.0[c] /= 3;
                }
            }
        }
        let mut req = GenerationRequest { prompt: "darker".into(), images: vec![format!("input:{}", input.id)], preserve_dimensions: true, ..Default::default() };
        let pi = crate::planner::PlanInputs { image_sizes: vec![Size::new(input.width, input.height)], vram_total_mib: Some(16303), ..Default::default() };
        let plan = crate::planner::plan(&req, &pi, &crate::config::RecommendedSettings::default()).unwrap();
        assert_eq!(plan.mode, ResolvedMode::Edit);

        let (gm, note) = hdr_for(&edited, &req, &plan, std::slice::from_ref(&input));
        let gm = gm.expect("HDR kept");
        let note = note.unwrap();
        assert!(note.contains("HDR kept"), "{note}");
        // Roughly the right half keeps its boost.
        let share: f64 = note.split("kept on ").nth(1).unwrap().split('%').next().unwrap().parse().unwrap();
        assert!((35.0..65.0).contains(&share), "{note}");
        let icc = crate::heif::primary_icc(&bytes);
        let out = crate::hdr::encode_ultra_hdr(&edited, icc.as_deref(), &gm, 95).unwrap();
        if let Ok(d) = std::env::var("QLS_TEST_OUT") {
            std::fs::write(Path::new(&d).join("edit_ultrahdr.jpg"), &out).unwrap();
        }

        req.advanced.hdr = Some(false);
        assert!(hdr_for(&edited, &req, &plan, std::slice::from_ref(&input)).0.is_none(), "toggle off");
        let cropped = image::imageops::crop_imm(&edited, 0, 0, w, w).to_image();
        let (none, why) = hdr_for(&cropped, &GenerationRequest { advanced: Default::default(), ..req.clone() }, &plan, std::slice::from_ref(&input));
        assert!(none.is_none() && why.unwrap().contains("framing"));
    }

    #[test]
    fn numbered_paths() {
        assert_eq!(numbered(r"C:\a\hero.png", 1), r"C:\a\hero-2.png");
        assert_eq!(numbered("x", 2), "x-3");
    }

    /// Points the config at a test's own folder and holds it there until the guard drops: the folder is a
    /// process-wide environment variable, so tests that use it run one at a time.
    fn use_config_dir(path: &Path) -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: test-only env override; every test that reads or sets it holds LOCK.
        unsafe { std::env::set_var("QLS_CONFIG_DIR", path) };
        guard
    }

    #[test]
    fn lora_library_survives_settings_saves() {
        let dir = tempfile::tempdir().unwrap();
        let _cfg = use_config_dir(&dir.path().join("cfg"));
        let mut cfg = AppConfig { sdcpp_dir: dir.path().join("sdcpp"), ..AppConfig::default() };
        cfg.normalize();
        let model = cfg.profile().diffusion_model.clone();
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        crate::modelfile::tests::write_gguf(&model, &[], &[], &[("transformer_blocks.0.attn.to_q.weight", 1, &[8, 8])]);
        // A LoRA for that layer (header only: the copy is byte for byte).
        let src = dir.path().join("My Style.safetensors");
        crate::modelfile::tests::write_st(&src, &[("transformer_blocks.0.attn.to_q.lora_A.weight", "BF16", &[4, 8]), ("transformer_blocks.0.attn.to_q.lora_B.weight", "BF16", &[8, 4])]);
        let e = Engine::new(cfg, dir.path()).unwrap();

        let added = e.add_lora(&src).unwrap();
        assert_eq!((added.id.as_str(), added.name.as_str(), added.weight), ("my-style", "My Style", 1.0));
        let copy = e.config().lora_dir().join("my-style.safetensors");
        assert_eq!(std::fs::read(&copy).unwrap(), std::fs::read(&src).unwrap());
        e.update_lora("my-style", LoraPatch { weight: Some(0.75), trigger_words: Some(" grainscape ".into()), on_by_default: Some(true), ..Default::default() }).unwrap();
        assert!(e.update_lora("my-style", LoraPatch { weight: Some(3.0), ..Default::default() }).is_err());
        // Loading the same file again keeps its settings.
        assert_eq!(e.add_lora(&src).unwrap().weight, 0.75);

        // Settings saved from an older copy of the config keep the list.
        let mut stale = e.config();
        stale.loras.clear();
        e.set_config(stale).unwrap();
        let l = &e.loras()[0];
        assert!(l.available);
        assert_eq!((l.entry.trigger_words.as_str(), l.entry.on_by_default), ("grainscape", true));
        assert_eq!(AppConfig::load().loras.len(), 1);

        e.remove_lora("my-style").unwrap();
        assert!(e.loras().is_empty() && !copy.exists() && src.exists());
    }

    #[tokio::test]
    async fn submit_validate_and_cancel_queued() {
        let dir = tempfile::tempdir().unwrap();
        let _cfg = use_config_dir(&dir.path().join("cfg"));
        let mut cfg = AppConfig::default();
        cfg.sdcpp_dir = dir.path().join("sdcpp");
        cfg.normalize();
        cfg.external_engine = Some(crate::config::ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:1".into(),
            api_key: String::new(),
            model: "model-a".into(),
            model_name: "a-model.gguf".into(),
            sample: serde_json::json!({}),
            vlm: None,
            vlm_vision: None,
            prompt_bundle: String::new(),
        });
        let e = Engine::new(cfg, dir.path()).unwrap();
        // An empty prompt is refused before queueing.
        assert!(e.submit(GenerationRequest { prompt: " ".into(), ..Default::default() }, None).is_err());
        // More references than the profile's cap are refused before queueing (the card's max).
        let too_many = GenerationRequest {
            prompt: "combine them".into(),
            images: (0..11).map(|i| format!("gen:{i}")).collect(),
            ..Default::default()
        };
        let err = e.submit(too_many, None).unwrap_err();
        assert_eq!(err.message, "Use at most 10 reference images.");
        // Remove needs no prompt; other inpaint actions do.
        let remove = GenerationRequest { images: vec!["gen:x".into()], mask: Some("input:m".into()), inpaint_action: planner::InpaintAction::Remove, ..Default::default() };
        assert!(e.submit(GenerationRequest { inpaint_action: planner::InpaintAction::Replace, ..remove.clone() }, None).is_err());
        let r = e.submit(remove, None).unwrap();
        e.cancel(&r.id).unwrap();
        let j = e.submit(GenerationRequest { prompt: "a fox".into(), seed: Some(-1), ..Default::default() }, None).unwrap();
        assert_eq!(j.status, JobStatus::Queued);
        assert_eq!(j.seed, None, "negative seed means random");
        let j2 = e.submit(GenerationRequest { prompt: "a cat".into(), ..Default::default() }, None).unwrap();
        assert_eq!(e.job(&j2.id).unwrap().queue_position, 2);
        let c = e.cancel(&j.id).unwrap();
        assert_eq!(c.status, JobStatus::Cancelled);
        assert_eq!(e.job(&j2.id).unwrap().queue_position, 1);
        assert_eq!(e.next_queued().as_deref(), Some(j2.id.as_str()));
        assert!(e.cancel("nope").is_err());
        // Upscales need an image but no prompt; the job gets a readable label.
        let up = GenerationRequest { mode: Mode::Upscale, ..Default::default() };
        assert!(e.submit(up.clone(), None).is_err());
        let j3 = e.submit(GenerationRequest { images: vec!["gen:x".into()], ..up }, None).unwrap();
        assert_eq!(j3.prompt, "Upscale");
        // Closing a client cancels only its own jobs.
        let ui = e.submit(GenerationRequest { prompt: "ui job".into(), client: Some("ui".into()), ..Default::default() }, None).unwrap();
        let mcp = e.submit(GenerationRequest { prompt: "mcp job".into(), client: Some("mcp".into()), ..Default::default() }, None).unwrap();
        assert_eq!(e.cancel_client_jobs("ui"), 1);
        assert_eq!(e.job(&ui.id).unwrap().status, JobStatus::Cancelled);
        assert_eq!(e.job(&mcp.id).unwrap().status, JobStatus::Queued);
    }

    /// An upscale endpoint that answers every request with its tile enlarged x2 (nearest).
    async fn fake_upscaler() -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut req = Vec::new();
                let mut buf = [0u8; 65536];
                let body = loop {
                    let n = sock.read(&mut buf).await.unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if req.len() >= end + 4 + len {
                            break req[end + 4..end + 4 + len].to_vec();
                        }
                    }
                };
                let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let tile = image::load_from_memory(&crate::sdcpp::b64_decode(v["image"].as_str().unwrap()).unwrap()).unwrap();
                let up = tile.resize_exact(tile.width() * 2, tile.height() * 2, image::imageops::FilterType::Nearest);
                let mut png = std::io::Cursor::new(Vec::new());
                up.write_to(&mut png, image::ImageFormat::Png).unwrap();
                let out = serde_json::json!({ "images": [{ "index": 0, "b64_json": crate::sdcpp::b64(png.get_ref()) }] }).to_string();
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", out.len());
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(out.as_bytes()).await;
            }
        });
        port
    }

    /// The current builds' upscale path (task-047): a DGL jobs API. The submit hands back a
    /// job id; the first poll says generating, the next hands the tile's raw-pixel literal
    /// enlarged x2 (nearest) as encoded media. It records the first submitted source and
    /// the poll count for the assertions.
    async fn fake_dgl_upscaler() -> (u16, Arc<std::sync::Mutex<(String, Option<String>, u32)>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(std::sync::Mutex::new((String::new(), None, 0u32)));
        let seen_in = Arc::clone(&seen);
        tokio::spawn(async move {
            let mut polls = 0u32;
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut req = Vec::new();
                let mut buf = [0u8; 65536];
                let (line, body) = loop {
                    let n = sock.read(&mut buf).await.unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if req.len() >= end + 4 + len {
                            break (text.lines().next().unwrap().to_string(), req[end + 4..end + 4 + len].to_vec());
                        }
                    }
                };
                let (status, out) = if line.starts_with("POST") {
                    let v: serde_json::Value = if body.is_empty() { serde_json::json!({}) } else { serde_json::from_slice(&body).unwrap() };
                    let src = v.get("source").and_then(|s| s.as_str()).unwrap_or_default().to_string();
                    // The graph's inputs: the tile's shape and its raw-RGB literal.
                    let s = src.find("shape = [").map(|i| i + "shape = [".len()).unwrap();
                    let e = src[s..].find(']').unwrap();
                    let n: Vec<u32> = src[s..s + e].split(',').map(|x| x.trim().parse().unwrap()).collect();
                    let (w, h) = (n[1], n[2]);
                    let s = src.find("data = \"").map(|i| i + "data = \"" .len()).unwrap();
                    let e = src[s..].find('"').unwrap();
                    let raw = crate::sdcpp::b64_decode(&src[s..s + e]).unwrap();
                    let mut img = image::RgbaImage::new(w, h);
                    for (i, px) in img.pixels_mut().enumerate() {
                        let b = &raw[i * 3..i * 3 + 3];
                        *px = image::Rgba([b[0], b[1], b[2], 255]);
                    }
                    let up = image::DynamicImage::ImageRgba8(img).resize_exact(w * 2, h * 2, image::imageops::FilterType::Nearest).to_rgba8();
                    let mut png = std::io::Cursor::new(Vec::new());
                    up.write_to(&mut png, image::ImageFormat::Png).unwrap();
                    let png = crate::sdcpp::b64(png.get_ref());
                    {
                        let mut m = seen_in.lock().unwrap();
                        if m.0.is_empty() {
                            m.0 = src;
                        }
                        m.1 = Some(png);
                    }
                    ("202 Accepted".to_string(), serde_json::json!({ "id": "dj-1" }).to_string())
                } else {
                    polls += 1;
                    let media = {
                        let mut m = seen_in.lock().unwrap();
                        m.2 = polls;
                        m.1.clone().unwrap_or_default()
                    };
                    if polls > 1 {
                        let out = serde_json::json!({
                            "id": "dj-1",
                            "status": "completed",
                            "result": { "type": "dict", "outputs": [], "media": [{ "name": "image", "mime_type": "image/png", "b64_json": media }] }
                        })
                        .to_string();
                        ("200 OK".to_string(), out)
                    } else {
                        ("200 OK".to_string(), serde_json::json!({ "id": "dj-1", "status": "generating" }).to_string())
                    }
                };
                let head = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", out.len());
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(out.as_bytes()).await;
            }
        });
        (port, seen)
    }

    #[tokio::test]
    async fn dgl_upscale_rides_the_graph_and_stitches() {
        let dir = tempfile::tempdir().unwrap();
        let _cfg = use_config_dir(&dir.path().join("cfg"));
        let mut cfg = AppConfig::default();
        cfg.sdcpp_dir = dir.path().join("sdcpp");
        cfg.normalize();
        let e = Engine::new(cfg, dir.path()).unwrap();
        let id = e.submit(GenerationRequest { prompt: "a long strip".into(), ..Default::default() }, None).unwrap().id;
        let (port, seen) = fake_dgl_upscaler().await;
        let client = SdcppClient::new(port);
        // The current builds' route: the model file on the engine box, one DGL job per tile.
        let how = EnlargeOptions { tile: 0, blend: 1.0, prescale: false };
        let (img, with) = e.enlarge(&id, &client, image::RgbaImage::from_pixel(4200, 40, image::Rgba([90, 120, 200, 255])), Some(Size::new(16800, 160)), Some(&UpscalerRun { name: "4x".into(), dgl_path: Some("/home/p/ml/models/sd-cpp/upscalers/4xNomos2_hq_mosr.pth".into()) }), how, (2, 3)).await.unwrap();
        assert_eq!((img.width(), with.as_deref()), (8400, Some("4x")), "stitched from the DGL answers");
        let (src, _media, polls) = seen.lock().unwrap().clone();
        assert!(src.starts_with("# version: 0.0.0\nfn main() {"), "{}", &src[..80.min(src.len())]);
        assert!(src.contains("shape = [3, 1422, 40]"), "the first tile's raw-pixel literal (the axis balances into three equal tiles)");
        assert!(src.contains(r#"load_upscaler("/home/p/ml/models/sd-cpp/upscalers/4xNomos2_hq_mosr.pth", tile_size = 128)"#), "the door's own upscaler file");
        assert_eq!(polls, 4, "the first poll of each tile is generating; one extra only for the first tile");
    }

    #[tokio::test]
    async fn upscaling_reports_its_tiles_as_steps() {
        let dir = tempfile::tempdir().unwrap();
        let _cfg = use_config_dir(&dir.path().join("cfg"));
        let mut cfg = AppConfig::default();
        cfg.sdcpp_dir = dir.path().join("sdcpp");
        cfg.normalize();
        let e = Engine::new(cfg, dir.path()).unwrap();
        let id = e.submit(GenerationRequest { prompt: "a long strip".into(), ..Default::default() }, None).unwrap().id;
        let mut events = e.events.subscribe();
        // 4200 px wide: three tiles of at most 2048 px for an x4 model.
        let content = image::RgbaImage::from_pixel(4200, 40, image::Rgba([90, 120, 200, 255]));
        let how = EnlargeOptions { tile: 0, blend: 1.0, prescale: false };
        let client = SdcppClient::new(fake_upscaler().await);
        let (img, with) = e.enlarge(&id, &client, content, Some(Size::new(16800, 160)), Some(&UpscalerRun { name: "4x".into(), dgl_path: None }), how, (2, 3)).await.unwrap();
        assert_eq!((img.width(), with.as_deref()), (8400, Some("4x")), "stitched from the x2 answers");
        let mut steps = Vec::new();
        while let Ok(ev) = events.try_recv() {
            if let Event::Job { job } = ev {
                if job.stage == Some(BackendStage::Upscaling) {
                    assert_eq!((job.status, job.image), (JobStatus::Running, Some((2, 3))));
                    if steps.last() != Some(&(job.step, job.seconds_per_step.is_some())) {
                        steps.push((job.step, job.seconds_per_step.is_some()));
                    }
                }
            }
        }
        assert_eq!(steps.first(), Some(&(None, false)));
        let tiles: Vec<_> = steps.iter().filter_map(|(s, timed)| s.map(|s| (s, *timed))).collect();
        assert_eq!(tiles, vec![((0, 3), false), ((1, 3), true), ((2, 3), true), ((3, 3), true)], "{steps:?}");
    }

    #[tokio::test]
    async fn prompt_enhancer_streams_falls_back_and_is_kept_for_retries() {
        use crate::sdcpp::{fake_server, sse_answer};
        let dir = tempfile::tempdir().unwrap();
        let _cfg = use_config_dir(&dir.path().join("cfg"));
        let mut cfg = AppConfig::default();
        cfg.sdcpp_dir = dir.path().join("sdcpp");
        cfg.normalize();
        let e = Engine::new(cfg.clone(), dir.path()).unwrap();
        let caps = Capabilities { text_generation: true, ..Default::default() };
        let submit = || e.submit(GenerationRequest { prompt: "rendi il gatto nero".into(), enhance: true, ..Default::default() }, None).unwrap().id;
        let images = vec!["PNG1".to_string()];

        // Streams into the job (~10 updates a second) and keeps the finished text.
        let id = submit();
        let mut events = e.events.subscribe();
        let (port, body) = fake_server(200, "text/event-stream", sse_answer(&["Change the cat's", " fur to black."], "stop"), Duration::from_millis(150)).await;
        let out = e.enhance_prompt(&id, &SdcppClient::new(port), &caps, &cfg, "kokon-turbo", ResolvedMode::Edit, "rendi il gatto nero", &images, &[], None, None, 42, None, false).await.unwrap();
        assert_eq!(out.as_deref(), Some("Change the cat's fur to black."));
        let mut partial = false;
        while let Ok(ev) = events.try_recv() {
            if let Event::Job { job } = ev {
                partial |= job.status == JobStatus::EnhancingPrompt && job.enhanced_prompt.as_deref() == Some("Change the cat's");
            }
        }
        assert!(partial, "the job shows the text while it is written");
        let v = e.job(&id).unwrap();
        assert_eq!((v.enhanced_prompt.as_deref(), v.prompt.as_str()), (Some("Change the cat's fur to black."), "rendi il gatto nero"));
        let sent: serde_json::Value = serde_json::from_str(&body.await.unwrap()).unwrap();
        assert_eq!((sent["images"][0].as_str(), sent["sampling"]["seed"].as_i64()), (Some("PNG1"), Some(42)), "the references and the job's seed");
        assert_eq!(sent["system_prompt"], enhancer::EDIT_SYSTEM_PROMPT);
        // A retry (out of memory) keeps that prompt without asking the server again.
        let again = e.enhance_prompt(&id, &SdcppClient::new(1), &caps, &cfg, "kokon-turbo", ResolvedMode::Edit, "rendi il gatto nero", &images, &[], None, None, 43, None, false).await.unwrap();
        assert_eq!(again, out);

        // A failure keeps the user's prompt, with a note.
        let id = submit();
        let chunks = vec!["event: delta\ndata: {\"text\":\"Chan\"}\n\n".into(), "event: error\ndata: {\"error\":\"out of memory\"}\n\n".into()];
        let (port, _) = fake_server(200, "text/event-stream", chunks, Duration::from_millis(1)).await;
        assert_eq!(e.enhance_prompt(&id, &SdcppClient::new(port), &caps, &cfg, "kokon-turbo", ResolvedMode::Generate, "un gatto", &[], &[], None, None, 1, None, false).await.unwrap(), None);
        let v = e.job(&id).unwrap();
        assert_eq!(v.enhanced_prompt, None);
        assert!(v.notes.last().is_some_and(|n| n.contains("prompt enhancer failed") && n.contains("out of memory") && n.ends_with("used as written.")), "{:?}", v.notes);
        // An empty answer too.
        let id = submit();
        let (port, _) = fake_server(200, "text/event-stream", sse_answer(&["  "], "stop"), Duration::ZERO).await;
        assert_eq!(e.enhance_prompt(&id, &SdcppClient::new(port), &caps, &cfg, "kokon-turbo", ResolvedMode::Generate, "un gatto", &[], &[], None, None, 1, None, false).await.unwrap(), None);
        assert!(e.job(&id).unwrap().notes.last().unwrap().contains("wrote nothing"));
        // A cut-off answer is used, with a note.
        let id = submit();
        let (port, _) = fake_server(200, "text/event-stream", sse_answer(&["A cat on a"], "length"), Duration::ZERO).await;
        assert_eq!(e.enhance_prompt(&id, &SdcppClient::new(port), &caps, &cfg, "kokon-turbo", ResolvedMode::Generate, "un gatto", &[], &[], None, None, 1, None, false).await.unwrap().as_deref(), Some("A cat on a"));
        assert!(e.job(&id).unwrap().notes.last().unwrap().contains("length limit"));

        // An engine without text generation (official builds): note, no request.
        let id = submit();
        assert_eq!(e.enhance_prompt(&id, &SdcppClient::new(1), &Capabilities::default(), &cfg, "kokon-turbo", ResolvedMode::Generate, "un gatto", &[], &[], None, None, 1, None, false).await.unwrap(), None);
        assert!(e.job(&id).unwrap().notes.last().unwrap().contains("no prompt enhancer"));
        assert_eq!(e.job(&id).unwrap().status, JobStatus::Queued, "status untouched");

        // Cancel while the enhancer is writing: the job stops.
        let id = submit();
        let (port, _) = fake_server(200, "text/event-stream", sse_answer(&["slow"], "stop"), Duration::from_secs(30)).await;
        let (e2, id2) = (e.clone(), id.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            e2.cancel(&id2).unwrap();
        });
        let err = e.enhance_prompt(&id, &SdcppClient::new(port), &caps, &cfg, "kokon-turbo", ResolvedMode::Generate, "un gatto", &[], &[], None, None, 1, None, false).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Cancelled);
    }

    /// A text_gen endpoint that answers each request in turn with the next of `answers` (SSE),
    /// and reports the bodies it got.
    async fn fake_text_server(answers: Vec<&'static str>) -> (u16, Arc<Mutex<Vec<serde_json::Value>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            for answer in answers {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let mut req = Vec::new();
                let mut buf = [0u8; 65536];
                let body = loop {
                    let n = sock.read(&mut buf).await.unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if req.len() >= end + 4 + len {
                            break req[end + 4..end + 4 + len].to_vec();
                        }
                    }
                };
                log.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await;
                for c in crate::sdcpp::sse_answer(&[answer], "stop") {
                    let _ = sock.write_all(c.as_bytes()).await;
                }
            }
        });
        (port, seen)
    }

    #[tokio::test]
    async fn compose_labels_each_reference_then_writes_the_scene_without_images() {
        let dir = tempfile::tempdir().unwrap();
        let _cfg = use_config_dir(&dir.path().join("cfg"));
        let mut cfg = AppConfig::default();
        cfg.sdcpp_dir = dir.path().join("sdcpp");
        cfg.normalize();
        let e = Engine::new(cfg.clone(), dir.path()).unwrap();
        let caps = Capabilities { text_generation: true, ..Default::default() };
        let id = e.submit(GenerationRequest { prompt: "lei sul divano con il gatto".into(), enhance: true, ..Default::default() }, None).unwrap().id;
        let (port, seen) = fake_text_server(vec!["person, female, long brown hair.\n", "cat, orange tabby", "A photograph of the woman from <image1> on a sofa."]).await;
        let images = vec!["PNG1".to_string(), "PNG2".to_string()];
        let out = e.enhance_prompt(&id, &SdcppClient::new(port), &caps, &cfg, "kokon-turbo", ResolvedMode::Compose, "lei sul divano con il gatto", &images, &[], None, None, 9, None, false).await.unwrap();
        assert_eq!(out.as_deref(), Some("A photograph of the woman from <image1> on a sofa."));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        for (i, img) in ["PNG1", "PNG2"].iter().enumerate() {
            assert_eq!((seen[i]["images"][0].as_str(), seen[i]["system_prompt"].as_str()), (Some(*img), Some(enhancer::COMPOSE_LABEL_PROMPT)), "one reference per label");
        }
        assert!(seen[2].get("images").is_none(), "the scene is written without the images");
        assert_eq!(seen[2]["system_prompt"], enhancer::COMPOSE_SYSTEM_PROMPT);
        assert_eq!(seen[2]["prompt"], "References:\n<image1>: person, female, long brown hair\n<image2>: cat, orange tabby\n\nRequest: lei sul divano con il gatto");
    }

    #[tokio::test]
    async fn scene_reading_parses_the_answer_or_notes_why_not() {
        let dir = tempfile::tempdir().unwrap();
        let _cfg = use_config_dir(&dir.path().join("cfg"));
        let mut cfg = AppConfig { sdcpp_dir: dir.path().join("sdcpp"), ..AppConfig::default() };
        cfg.normalize();
        let e = Engine::new(cfg, dir.path()).unwrap();
        let caps = Capabilities { text_generation: true, ..Default::default() };
        let submit = || e.submit(GenerationRequest { read_scene: Some("Woman".into()), ..Default::default() }, None).unwrap().id;
        let images = vec!["PNG1".to_string()];
        let id = submit();
        assert_eq!(e.job(&id).unwrap().prompt, "Reading the scene around the woman");
        let (port, seen) = fake_text_server(vec![
            r#"{"surface": "wet ground", "light": "overcast daylight", "hard_shadows": false, "light_from": "above", "shadows_fall": "under the objects", "colour": "cool", "object_in": "shade"}"#,
            "It is a street.",
        ])
        .await;
        let r = e.read_scene(&id, &SdcppClient::new(port), &caps, "Woman", &images, 5).await.unwrap().unwrap();
        assert_eq!((r.surface.as_str(), r.light.as_str(), r.complete), ("wet", "overcast", true));
        {
            let seen = seen.lock().unwrap();
            assert_eq!((seen[0]["images"][0].as_str(), seen[0]["system_prompt"].as_str()), (Some("PNG1"), Some(crate::scene::SYSTEM_PROMPT)));
        }
        // An answer without JSON: none, with a note.
        let id = submit();
        assert_eq!(e.read_scene(&id, &SdcppClient::new(port), &caps, "Woman", &images, 5).await.unwrap(), None);
        assert!(e.job(&id).unwrap().notes.last().unwrap().contains("could not be read"));
        // An engine without text generation: none, with a note, no request.
        let id = submit();
        assert_eq!(e.read_scene(&id, &SdcppClient::new(1), &Capabilities::default(), "Woman", &images, 5).await.unwrap(), None);
        assert!(e.job(&id).unwrap().notes.last().unwrap().contains("cannot read the scene"));
    }

    #[tokio::test]
    async fn degenerate_first_answer_is_retried_once_and_the_second_wins() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: test-only env override, single-threaded setup.
        unsafe { std::env::set_var("QLS_CONFIG_DIR", dir.path().join("cfg")) };
        let mut cfg = AppConfig::default();
        cfg.sdcpp_dir = dir.path().join("sdcpp");
        cfg.normalize();
        // BFL model: its prompts come from the committed bundle, named by a fake external
        // pipeline (the gateway in the cfg is unused by this call).
        cfg.external_engine = Some(crate::config::ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:9".into(),
            api_key: String::new(),
            model: "kokon-klein".into(),
            model_name: "flux3-image-klein-Q8_0.gguf".into(),
            sample: serde_json::json!({}),
            vlm: None,
            vlm_vision: None,
            prompt_bundle: format!("{}/assets/pup", env!("CARGO_MANIFEST_DIR")),
        });
        let e = Engine::new(cfg.clone(), dir.path()).unwrap();
        let caps = Capabilities {
            text_generation: true,
            ..Default::default()
        };
        // The cold first call echoes the request back (the 11:29 T4 shape); the warm retry
        // writes a real caption citing the removal.
        const ECHO: &str = "remove the lamp from the shelf [{\"id\":\"lamp\",\"from\":\"ref_image_0\",\"src_bbox\":[10,20,30,40],\"tgt_bbox\":null,\"desc\":\"a brass lamp\"}]";
        const GOOD: &str = "The shelf stays lit; remove the brass lamp <lamp>. The books keep their places. [{\"id\":\"lamp\",\"from\":\"ref_image_0\",\"src_bbox\":[10,20,30,40],\"tgt_bbox\":null,\"desc\":\"a brass lamp\"}]";
        let (port, seen) = fake_text_server(vec![ECHO, GOOD]).await;
        let id = e
            .submit(
                GenerationRequest {
                    prompt: "x".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        let out = e
            .enhance_prompt(
                &id,
                &SdcppClient::new(port),
                &caps,
                &cfg,
                "kokon-klein",
                ResolvedMode::Edit,
                ECHO,
                &["PNG1".to_string()],
                &[],
                None,
                None,
                9,
                None,
                false,
            )
            .await
            .unwrap();
        let (cap, rows) = bbox::split(out.as_deref().unwrap());
        assert_eq!(
            cap,
            "The shelf stays lit; remove the brass lamp <lamp>. The books keep their places."
        );
        assert_eq!(rows.as_ref().unwrap()[0]["id"].as_str(), Some("lamp"));
        // Two upsampler calls: the cold echo, then the warm retry (with a nudged seed -
        // greedy sampling would repeat the echo otherwise).
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        // The first call carries the i2i bbox prompt of the loaded bundle; compared by
        // hash so the prompt text never reaches a failure message.
        let bundle =
            crate::pup::load(&std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/pup"))
                .unwrap();
        let bfl = bundle.bfl().unwrap();
        let sha = |s: &str| -> String {
            use sha2::{Digest, Sha256};
            let mut h = Sha256::new();
            h.update(s.as_bytes());
            hex::encode(h.finalize())
        };
        assert_eq!(
            sha(seen[0]["system_prompt"].as_str().unwrap()),
            sha(&bfl.i2i_bbox),
            "the first call carries the i2i bbox prompt"
        );
        assert_eq!(
            seen[1]["sampling"]["seed"].as_i64(),
            seen[0]["sampling"]["seed"].as_i64().map(|s| s + 1)
        );
    }

    #[test]
    fn project_folders_are_opt_in() {
        use chrono::TimeZone;
        let now = chrono::Local.with_ymd_and_hms(2026, 11, 11, 15, 45, 6).unwrap();
        let mut cfg = AppConfig { output_dir: PathBuf::from("out"), ..AppConfig::default() };
        let day = (PathBuf::from("out").join("2026-11-11"), "154506".to_string());
        assert_eq!(output_place(&cfg, Some("Holiday: Rome"), None, &now), day, "off by default");
        cfg.project_folders = true;
        // Single user, toggle on: exactly the stock 0.12.1 layout (D-030-3).
        assert_eq!(output_place(&cfg, Some("Holiday: Rome"), None, &now), (PathBuf::from("out").join("Holiday Rome"), "2026-11-11-154506".to_string()));
        assert_eq!(output_place(&cfg, None, None, &now), day, "MCP and API jobs have no project");
        assert_eq!(output_place(&cfg, Some("???"), None, &now), day);
        // Multi-user: the account's folder first, the project folder inside it (D-030-3).
        assert_eq!(output_place(&cfg, Some("Holiday: Rome"), Some("ana"), &now), (PathBuf::from("out/ana/Holiday Rome"), "2026-11-11-154506".to_string()));
        assert_eq!(output_place(&cfg, None, Some("ana"), &now), (PathBuf::from("out/ana/2026-11-11"), "154506".to_string()), "no project: the account's day folder");
    }

    #[test]
    fn reviewed_prompts_keep_the_users_words() {
        let dir = tempfile::tempdir().unwrap();
        let _cfg = use_config_dir(&dir.path().join("cfg"));
        let cfg = AppConfig { output_dir: dir.path().join("out"), ..AppConfig::default() };
        let e = Engine::new(cfg, dir.path()).unwrap();
        let img = image::RgbaImage::from_pixel(64, 64, image::Rgba([40, 90, 160, 255]));
        let inputs = crate::planner::PlanInputs { vram_total_mib: Some(16303), ..Default::default() };
        let save = |req: &GenerationRequest, enhanced: Option<String>| {
            let plan = crate::planner::plan(req, &inputs, &crate::config::RecommendedSettings::default()).unwrap();
            e.save_result(&img, req, &plan, 1, &[], None, None, 10, None, 0, None, None, enhanced, Vec::new(), None, &Capabilities::default()).unwrap()
        };
        // Prompt+ review: the user sends the text Prompt+ wrote (maybe changed), with their words.
        let long = "A ginger cat asleep on a sunlit windowsill, soft morning light from the left.";
        let reviewed = GenerationRequest { prompt: long.into(), enhanced_from: Some("un gatto rosso".into()), ..Default::default() };
        let rec = save(&reviewed, None);
        assert_eq!((rec.prompt.as_str(), rec.original_prompt.as_deref()), (long, Some("un gatto rosso")));
        // Written in the same job: as before.
        let rec = save(&GenerationRequest { prompt: "un gatto rosso".into(), enhance: true, ..Default::default() }, Some(long.into()));
        assert_eq!((rec.prompt.as_str(), rec.original_prompt.as_deref()), (long, Some("un gatto rosso")));
        // The user's own prompt.
        let rec = save(&GenerationRequest { prompt: "un gatto".into(), enhanced_from: Some(" ".into()), ..Default::default() }, None);
        assert_eq!((rec.prompt.as_str(), rec.original_prompt), ("un gatto", None));
    }

    #[test]
    fn private_results_stay_out_of_the_gallery() {
        let dir = tempfile::tempdir().unwrap();
        let e = Engine::new(AppConfig::default(), dir.path()).unwrap();
        // A tiny PNG imported in private mode lives in the private store only.
        let png = imaging::encode_png(&image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 10, 10, 255])), &[], None, false).unwrap();
        let input = e.private_store.put_input(&png, Some("secret.png"), None).unwrap();
        assert!(e.store.get_input(&input.id).is_err());
        assert!(Arc::ptr_eq(e.input_store(&input.id), &e.private_store));
        assert!(Path::new(&input.path).starts_with(dir.path().join("private")));
        let (_, rec) = e.resolve_source(&format!("input:{}", input.id), None, true).unwrap();
        assert_eq!(rec.id, input.id);
        assert!(e.store.get_input(&input.id).is_err(), "a private job does not copy its input into the gallery");
        // Ending private mode deletes records and files.
        assert_eq!(e.clear_private().unwrap(), 0);
        assert!(e.private_store.get_input(&input.id).is_err());
        assert!(!Path::new(&input.path).exists());
        // A new engine wipes leftovers of a previous run.
        std::fs::write(dir.path().join("private").join("out").join("left.png"), b"x").unwrap();
        drop(e);
        let _e = Engine::new(AppConfig::default(), dir.path()).unwrap();
        assert!(!dir.path().join("private").join("out").join("left.png").exists());
        let req: GenerationRequest = serde_json::from_str(r#"{"prompt":"x"}"#).unwrap();
        assert!(!req.private, "off unless asked");
    }

    #[test]
    fn lut_results_are_new_versions_of_their_source() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = AppConfig { output_dir: dir.path().join("out"), ..Default::default() };
        let e = Engine::new(cfg, dir.path()).unwrap();
        let cube = dir.path().join("Invert.cube");
        let mut text = String::from("LUT_3D_SIZE 2
");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    text.push_str(&format!("{} {} {}
", 1 - r, 1 - g, 1 - b));
                }
            }
        }
        std::fs::write(&cube, text).unwrap();
        let lut = e.luts().import(&cube).unwrap();
        let png = imaging::encode_png(&image::RgbaImage::from_pixel(16, 8, image::Rgba([200, 10, 40, 255])), &[], None, false).unwrap();
        let input = e.store.put_input(&png, Some("photo.png"), None).unwrap();
        let src = format!("input:{}", input.id);
        let preview = e.lut_preview(&src, &lut.name, 1024).unwrap();
        assert_eq!(preview.1, "image/jpeg");

        let rec = e.apply_lut(&src, &lut.name, 0.5, false, None, None).unwrap();
        assert_eq!((rec.mode.as_str(), rec.width, rec.height), ("lut", 16, 8));
        assert_eq!(rec.request["images"][0], src.as_str(), "made from the source (timeline link)");
        assert_eq!(rec.request["lut"]["intensity"], 0.5);
        assert!(Path::new(&rec.file_path).starts_with(dir.path().join("out")) && rec.file_path.ends_with(".png"));
        let px = *imaging::load_image(Path::new(&rec.file_path)).unwrap().pixels.get_pixel(0, 0);
        assert!(px[0].abs_diff(128) <= 1 && px[1].abs_diff(128) <= 1, "half way to the inverse: {px:?}");
        assert!(imaging::read_png_text(&std::fs::read(&rec.file_path).unwrap()).iter().any(|(k, v)| k == "parameters" && v.starts_with("Colour LUT: Invert")));
        assert!(e.store.get_generation(&rec.id).is_ok());

        // A result of a result keeps its format and parent; private sources stay private.
        let again = e
            .apply_lut(&format!("gen:{}", rec.id), &lut.name, 1.0, false, None, None)
            .unwrap();
        assert_eq!(again.parent_id.as_deref(), Some(rec.id.as_str()));
        let other = imaging::encode_png(
            &image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255])),
            &[],
            None,
            false,
        )
        .unwrap();
        let secret = e
            .private_store
            .put_input(&other, Some("secret.png"), None)
            .unwrap();
        let p = e
            .apply_lut(&format!("input:{}", secret.id), &lut.name, 1.0, false, None, None)
            .unwrap();
        assert!(
            e.store.get_generation(&p.id).is_err() && e.private_store.get_generation(&p.id).is_ok()
        );
        assert!(Path::new(&p.file_path).starts_with(dir.path().join("private")));
        assert!(e.apply_lut("C:/x.png", &lut.name, 1.0, false, None, None).is_err());
        assert!(e.apply_lut(&src, "missing", 1.0, false, None, None).is_err());
    }

    #[test]
    fn plan_inputs_follow_config() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = AppConfig::default();
        cfg.gpu_backend = crate::config::GpuBackend::Cuda; // SageAttention is CUDA only
        cfg.sdcpp_dir = dir.path().to_path_buf();
        cfg.upscaler_model = crate::config::UPSCALER_CHOICES[0].0.into(); // the PC default (Macs: Lanczos)
        let i = plan_inputs(&cfg, vec![], None, Some(16303));
        assert_eq!(i.upscaler, None, "no model file -> Lanczos");
        assert!(i.server_vae_tiling && i.sage_attention && !i.metal);
        assert_eq!(i.upscale_tile, 128, "the ESRGAN default's tile");
        std::fs::create_dir_all(cfg.upscalers_dir()).unwrap();
        std::fs::File::create(crate::catalog::UPSCALER.path(dir.path())).unwrap().set_len(crate::catalog::UPSCALER.size).unwrap();
        cfg.vae_tile_size = 0;
        cfg.gpu_backend = crate::config::GpuBackend::Metal;
        let i = plan_inputs(&cfg, vec![], None, Some(12_000));
        assert_eq!(i.upscaler.as_deref(), Some("4xNomos2_hq_mosr"));
        assert_eq!(i.upscale_tile, 256, "smaller tiles under 14 GB");
        assert!(!i.server_vae_tiling && i.metal);
    }

    #[test]
    fn plan_inputs_external_engine_plans_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = AppConfig::default();
        cfg.sdcpp_dir = dir.path().to_path_buf();
        cfg.upscaler_model = "4x_NMKD-Superscale-SP_178000_G".into();
        cfg.external_engine = Some(crate::config::ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:8081/upstream".into(),
            api_key: String::new(),
            model: "m".into(),
            model_name: "model.gguf".into(),
            sample: serde_json::json!({}),
            vlm: None,
            vlm_vision: None,
            prompt_bundle: "pup".into(),
        });
        // No local file anywhere: on the split box the name still plans (the engine box
        // holds the file), and the job's fresh capabilities fetch is the arbiter.
        let i = plan_inputs(&cfg, vec![], None, Some(16303));
        assert_eq!(i.upscaler.as_deref(), Some("4x_NMKD-Superscale-SP_178000_G"), "planned by name, no local file");
        assert_eq!(i.upscale_tile, 128, "the ESRGAN default's tile");
        cfg.upscaler_model = crate::config::LANCZOS.into();
        let i = plan_inputs(&cfg, vec![], None, Some(16303));
        assert_eq!(i.upscaler, None, "a plain resize stays a plain resize");
    }

    #[test]
    fn enlargement_notes_name_the_right_box() {
        // The engine can run it: no note.
        assert_eq!(enlargement_note(Some("4x_NMKD-Superscale-SP_178000_G"), true, true, true, true, false).as_deref(), None);
        // Bundled box, engine too old for the model: an update note.
        assert_eq!(
            enlargement_note(Some("4xNomos2_hq_mosr"), true, false, true, true, false).as_deref(),
            Some("The inference engine cannot run the upscaler (update it in Setup); enlarged with Lanczos.")
        );
        // Split box on a current build, the upscaler folder not named in the config
        // (task-047: the build runs it as a DGL job and the door's file policy only
        // reaches its model directories, so the folder must be named).
        assert_eq!(
            enlargement_note(Some("4xNomos2_hq_mosr"), true, false, true, true, true).as_deref(),
            Some("The engine box has that upscaler, but this build of its engine can't run it (name its upscaler folder in the config, see the fresh-box doc); enlarged with Lanczos.")
        );
        // Split box, the engine box lacks the model: a pin-it-there note (task-038, the
        // 2026-11-23 job that fell back to Lanczos on this very box).
        assert_eq!(
            enlargement_note(Some("4x-UltraSharp"), false, false, true, true, true).as_deref(),
            Some("The engine box doesn't have that upscaler (pin it there, see the fresh-box doc); enlarged with Lanczos.")
        );
        // Bundled box, file not installed: an install note.
        assert_eq!(
            enlargement_note(None, false, false, true, true, false).as_deref(),
            Some("The upscaler model is missing (install it in Setup); enlarged with Lanczos.")
        );
        // The user chose a plain resize: no note, and no enlargement at all.
        assert_eq!(enlargement_note(None, false, false, true, false, false).as_deref(), None);
        assert_eq!(enlargement_note(Some("x"), false, false, false, true, false).as_deref(), None);
    }

    #[test]
    fn pick_upscaler_routes_by_the_build() {
        let mut caps = crate::sdcpp::Capabilities::default();
        caps.upscalers = vec![crate::sdcpp::CapUpscaler { name: "4x".into(), model: true, image_upscale: false }];
        // A current build (DGL jobs, no one-shot) with the folder named: a DGL job.
        assert_eq!(
            pick_upscaler(&caps, true, Some("/home/p/ml/models/sd-cpp/upscalers"), Some("4x")),
            Some(UpscalerRun { name: "4x".into(), dgl_path: Some("/home/p/ml/models/sd-cpp/upscalers/4x.pth".into()) })
        );
        // The trailing slash of a hand-written folder is normalized away.
        assert_eq!(
            pick_upscaler(&caps, true, Some("/u/"), Some("4x")),
            Some(UpscalerRun { name: "4x".into(), dgl_path: Some("/u/4x.pth".into()) })
        );
        // A current build without the folder named: the door can't reach the file; nothing runs.
        assert_eq!(pick_upscaler(&caps, true, None, Some("4x")), None);
        // An older build (no DGL jobs, one-shot endpoint present): the endpoint.
        let mut old = caps.clone();
        old.upscale = true;
        assert_eq!(
            pick_upscaler(&old, false, None, Some("4x")),
            Some(UpscalerRun { name: "4x".into(), dgl_path: None })
        );
        // A model the door doesn't carry, and no model at all.
        assert_eq!(pick_upscaler(&caps, true, Some("/u"), Some("9x")), None);
        assert_eq!(pick_upscaler(&caps, true, Some("/u"), None), None);
    }

    fn test_record(id: &str, seed: i64, file_path: &str) -> GenerationRecord {
        serde_json::from_value(serde_json::json!({
            "id":id,"created_at":"t","mode":"generate","prompt":"p","negative_prompt":"","seed":seed,"width":8,"height":8,
            "working_width":32,"working_height":32,"model":"m","sampler":"euler","scheduler":null,"steps":1,"cfg":6.0,"strength":null,
            "quality":"fast","resolution":"auto","references":[],"mask_input_id":null,"outpaint":null,"file_path":file_path,"favorite":false,
            "parent_id":null,"duration_ms":1,"notes":[],"app_version":"1","backend_version":null,"client":null
        }))
        .unwrap()
    }

    #[test]
    fn edit_seed_never_repeats_a_reference_seed() {
        // The seed that made the source is replaced, the same way every time.
        let (matched, used) = avoid_reference_seeds(4001, 1, &[4001]).unwrap();
        assert_eq!(matched, 4001);
        assert_ne!(used, 4001);
        assert!((0..=MAX_SEED).contains(&used));
        assert_eq!(avoid_reference_seeds(4001, 1, &[4001]), Some((4001, used)), "deterministic");
        // Any other seed is kept.
        assert_eq!(avoid_reference_seeds(4002, 1, &[4001]), None);
        assert_eq!(avoid_reference_seeds(4001, 1, &[]), None, "no known reference seed");
        // Several references: one matching is enough; the new seed hits none of them.
        let refs = [7, 4001, 1482093317];
        let (matched, used) = avoid_reference_seeds(1482093317, 1, &refs).unwrap();
        assert_eq!(matched, 1482093317);
        assert!(!refs.contains(&used));
        // Image i of a batch uses seed + i: the whole batch is checked and kept in range.
        let (matched, used) = avoid_reference_seeds(4000, 4, &[4003]).unwrap();
        assert_eq!(matched, 4003);
        assert!(!(used..used + 4).contains(&4003) && used + 3 <= MAX_SEED);
        assert_eq!(avoid_reference_seeds(4004, 4, &[4003]), None);
        assert!(avoid_reference_seeds(MAX_SEED, 1, &[MAX_SEED]).is_some_and(|(_, s)| s != MAX_SEED && (0..=MAX_SEED).contains(&s)));
        assert_eq!(reused_seed_note(4001, 1234567, 1), "Seed 4001 made the source image; reusing it breaks edits, used 1234567 instead.");
        assert!(reused_seed_note(4001, 5, 2).contains("made a reference image"));
    }

    #[test]
    fn project_records_come_in_one_answer() {
        let dir = tempfile::tempdir().unwrap();
        let _cfg = use_config_dir(&dir.path().join("cfg"));
        let mut cfg = AppConfig::default();
        cfg.sdcpp_dir = dir.path().join("sdcpp");
        cfg.normalize();
        let e = Engine::new(cfg, dir.path()).unwrap();
        let png = imaging::encode_png(&image::RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255])), &[], None, true).unwrap();
        let input = e.store.put_input(&png, Some("a.png"), None).unwrap();
        e.store.insert_generation(&test_record("g1", 1, "g1.png")).unwrap();
        // Made in private mode: in the other store.
        e.private_store.insert_generation(&test_record("p1", 2, "p1.png")).unwrap();
        let item = |key: &str, kind: &str, gen_id: Option<&str>, input_id: Option<&str>| crate::projects::Item {
            key: key.into(),
            kind: kind.into(),
            gen_id: gen_id.map(Into::into),
            input_id: input_id.map(Into::into),
            job_id: None,
            extra: Default::default(),
        };
        let items = vec![
            item("i", "input", None, Some(&input.id)),
            item("a", "gen", Some("g1"), None),
            item("b", "gen", Some("p1"), None),
            item("gone", "gen", Some("deleted"), None),
            item("j", "job", None, None),
        ];
        let meta = crate::projects::Meta {
            id: "p".into(),
            title: "t".into(),
            named: None,
            updated_at: 1.0,
            cover: None,
            count: 0,
        };
        let project = crate::projects::Project {
            meta,
            items,
            selected: None,
            loras: None,
            rev: 0,
            extra: Default::default(),
        };
        e.projects.put("p", project, &Default::default(), None).unwrap();
        let r = e.project_records("p", None).unwrap();
        let mut gens: Vec<_> = r.generations.keys().cloned().collect();
        gens.sort();
        assert_eq!(gens, ["g1", "p1"], "a deleted version is left out");
        assert_eq!(r.generations["p1"].seed, 2);
        assert_eq!(r.inputs.len(), 1);
        assert_eq!(r.inputs[&input.id].original_name.as_deref(), Some("a.png"));
        assert!(e.project_records("nope", None).is_none());
        // Multi-user (D-MU13): a named caller sees only its own project and only the rows
        // it owns — a reference to another's generation in its items surfaces nothing.
        let mut rec = test_record("g2", 3, "g2.png");
        rec.user = Some("alice".into());
        e.store.insert_generation(&rec).unwrap();
        let items = vec![item("a", "gen", Some("g1"), None), item("b", "gen", Some("g2"), None)];
        let alice = crate::projects::Project {
            meta: crate::projects::Meta {
                id: "ap".into(),
                title: "t".into(),
                named: None,
                updated_at: 1.0,
                cover: None,
                count: 0,
            },
            items,
            selected: None,
            loras: None,
            rev: 0,
            extra: Default::default(),
        };
        e.projects.put("ap", alice, &Default::default(), Some("alice")).unwrap();
        let r = e.project_records("ap", Some("alice")).unwrap();
        let gens: Vec<_> = r.generations.keys().cloned().collect();
        assert_eq!(gens, ["g2"], "the shared reference is not its row");
        assert!(e.project_records("ap", Some("bob")).is_none(), "not bob's project");
        assert!(
            e.project_records("p", Some("alice")).is_none(),
            "the shared list is not its list"
        );
        assert_eq!(e.project_records("p", None).unwrap().generations.len(), 2);
    }

    #[test]
    fn reference_seeds_come_from_metadata_and_gallery() {
        let dir = tempfile::tempdir().unwrap();
        let _cfg = use_config_dir(&dir.path().join("cfg"));
        let mut cfg = AppConfig::default();
        cfg.sdcpp_dir = dir.path().join("sdcpp");
        cfg.normalize();
        let e = Engine::new(cfg, dir.path()).unwrap();
        let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255]));
        let seeds = |src: &str| {
            let (loaded, input) = e.resolve_source(src, None, false).unwrap();
            e.reference_seeds(src, &loaded, &input)
        };
        // A PNG with Kokon metadata, opened by path (MCP).
        let png = dir.path().join("made.png");
        std::fs::write(&png, encode_output(&img, OutputFormat::Png, &test_record("a", 4001, "elsewhere.png"), None).unwrap()).unwrap();
        assert_eq!(seeds(png.to_str().unwrap()), vec![4001]);
        // A JPEG result has no metadata: its gallery record has the seed, by id or by path.
        let jpg = dir.path().join("made.jpg");
        std::fs::write(&jpg, imaging::encode_jpeg(&img, 95).unwrap()).unwrap();
        e.store.insert_generation(&test_record("g1", 3001, jpg.to_str().unwrap())).unwrap();
        assert_eq!(seeds("gen:g1"), vec![3001]);
        assert_eq!(seeds(jpg.to_str().unwrap()), vec![3001]);
        // An image from elsewhere: nothing known, the seed is left alone.
        let plain = dir.path().join("photo.png");
        std::fs::write(&plain, imaging::encode_png(&img, &[], None, true).unwrap()).unwrap();
        assert!(seeds(plain.to_str().unwrap()).is_empty());
        // Broken metadata is ignored.
        let broken = dir.path().join("broken.png");
        std::fs::write(&broken, imaging::encode_png(&img, &[("qls:generation", "{not json")], None, true).unwrap()).unwrap();
        assert!(seeds(broken.to_str().unwrap()).is_empty());
    }

    #[test]
    fn output_encoding_formats() {
        let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255]));
        let rec = test_record("x", 1, "f");
        let png = encode_output(&img, OutputFormat::Png, &rec, None).unwrap();
        assert!(imaging::read_png_text(&png).iter().any(|(k, _)| k == "qls:generation"));
        let jpg = encode_output(&img, OutputFormat::Jpeg, &rec, None).unwrap();
        assert_eq!(&jpg[..2], &[0xFF, 0xD8]);
        let webp = encode_output(&img, OutputFormat::Webp, &rec, None).unwrap();
        assert_eq!(&webp[..4], b"RIFF");
    }

    /// The shared harness of the VLM tests: a real `Engine` on a throwaway config dir.
    async fn vlm_test_engine() -> (std::sync::Arc<Engine>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: test-only env override, single-threaded setup.
        unsafe { std::env::set_var("QLS_CONFIG_DIR", dir.path().join("cfg")) };
        let cfg = {
            let mut cfg = AppConfig::default();
            cfg.sdcpp_dir = dir.path().join("sdcpp");
            cfg.normalize();
            cfg
        };
        let e = Engine::new(cfg.clone(), dir.path()).unwrap();
        (e, dir)
    }

    fn vlm_cfg(cfg: AppConfig, entrypoint: &str) -> AppConfig {
        use crate::config::{ExternalEngine, VlmEndpoint};
        let mut cfg = cfg;
        cfg.external_engine = Some(ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:8081/upstream".into(),
            api_key: String::new(),
            model: "kokon-klein".into(),
            model_name: "flux3-image-klein-Q8_0.gguf".into(),
            sample: serde_json::json!({}),
            vlm: Some(VlmEndpoint {
                entrypoint: entrypoint.into(),
                model: "q35".into(),
                api_key: String::new(),
            }),
            vlm_vision: None,
            // The committed BFL bundle: an absolute path, so the test needs no deployment
            // data dir. (BFL contract text never appears in this file or its output.)
            prompt_bundle: format!("{}/assets/pup", env!("CARGO_MANIFEST_DIR")),
        });
        cfg
    }

    #[tokio::test]
    async fn a_configured_vlm_replaces_the_engine_llm() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities {
            text_generation: true,
            ..Default::default()
        };
        let id = e
            .submit(
                GenerationRequest {
                    prompt: "rendi il gatto nero".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        let body = r#"{"choices":[{"message":{"content":"a black cat, studio light"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":8}}"#;
        let (port, seen) = crate::vlm::mock_chat(200, body).await;
        let cfg = vlm_cfg(AppConfig::default(), &format!("http://127.0.0.1:{port}/upstream/kokon-pup-flux-image-3-klein"));
        let images = vec!["PNG1".to_string()];
        let out = e
            .enhance_prompt(
                &id,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-klein",
                ResolvedMode::Edit,
                "rendi il gatto nero",
                &images,
                &[],
                None,
                None,
                42,
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(out.as_deref(), Some("a black cat, studio light"));
        // The upsampler turn went to the sidecar, not to the engine.
        let raw = seen.await.unwrap();
        assert!(raw.contains("POST /upstream/kokon-pup-flux-image-3-klein/v1/chat/completions"), "{raw}");
        let sent: serde_json::Value = raw[raw.find('{').unwrap()..].parse().unwrap();
        assert_eq!(sent["model"], "q35");
        assert_eq!(sent["max_tokens"], 3584, "the BFL output budget");
        assert_eq!(sent["seed"], 42);
        assert_eq!(sent["messages"][0]["role"], "system");
        assert_eq!(
            sent["messages"][1]["content"][0]["type"],
            "image_url",
            "the reference goes with the turn"
        );
    }

    #[tokio::test]
    async fn a_down_vlm_hard_fails_the_job() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities {
            text_generation: true,
            ..Default::default()
        };
        let id = e
            .submit(
                GenerationRequest {
                    prompt: "a red ceramic mug".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        // Port 9 never listens.
        let cfg = vlm_cfg(AppConfig::default(), "http://127.0.0.1:9/upstream/kokon-pup-flux-image-3-klein");
        let err = e
            .enhance_prompt(
                &id,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-klein",
                ResolvedMode::Generate,
                "a red ceramic mug",
                &[],
                &[],
                None,
                None,
                7,
                None,
                false,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Upsampler);
        assert!(err.message.contains("127.0.0.1:9"), "{}", err.message);
        assert!(err.suggestion.is_some(), "{}", err.message);
        let v = e.job(&id).unwrap();
        assert!(
            v.enhanced_prompt.is_none(),
            "no silent raw-prompt fallback (D-FB)"
        );
    }

    #[tokio::test]
    async fn a_vlm_endpoint_only_serves_bfl_pipelines() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities {
            text_generation: true,
            ..Default::default()
        };
        let id = e
            .submit(
                GenerationRequest {
                    prompt: "rendi il gatto nero".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        // A Qwen pipeline (not BFL): the engine's own LLM answers the turn even though
        // the config declares a VLM endpoint.
        const QWEN_CAPTION: &str = "a cat, black, studio light";
        let (port, _seen) = fake_text_server(vec![QWEN_CAPTION]).await;
        let (vport, mut vseen) =
            crate::vlm::mock_chat(200, r#"{"choices":[{"message":{"content":"SHOULD-NOT-APPEAR"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#).await;
        let cfg = vlm_cfg(AppConfig::default(), &format!("http://127.0.0.1:{vport}/upstream/kokon-pup-flux-image-3-klein"));
        let out = e
            .enhance_prompt(
                &id,
                &SdcppClient::new(port),
                &caps,
                &cfg,
                "kokon-full",
                ResolvedMode::Edit,
                "rendi il gatto nero",
                &["PNG1".to_string()],
                &[],
                None,
                None,
                42,
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(out.as_deref(), Some(QWEN_CAPTION));
        // The VLM endpoint never saw the turn.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            vseen.try_recv().is_err(),
            "the VLM endpoint must not be called for a non-BFL pipeline"
        );
    }

    #[tokio::test]
    async fn a_pipeline_vlm_serves_a_non_bfl_pipeline() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities {
            text_generation: true,
            ..Default::default()
        };
        let id = e
            .submit(
                GenerationRequest {
                    prompt: "rendi il gatto nero".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        // The shared BFL endpoint (must stay idle) and the pipeline's own sidecar.
        let (vport, mut vseen) =
            crate::vlm::mock_chat(200, r#"{"choices":[{"message":{"content":"SHOULD-NOT-APPEAR"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#).await;
        const PER_PIPELINE: &str = "a black cat, studio light";
        let (pport, pseen) = crate::vlm::mock_chat(
            200,
            &format!(
                r#"{{"choices":[{{"message":{{"content":"{PER_PIPELINE}"}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":10,"completion_tokens":8}}}}"#
            ),
        )
        .await;
        let mut cfg =
            vlm_cfg(AppConfig::default(), &format!("http://127.0.0.1:{vport}/upstream/kokon-pup"));
        cfg.models.push(crate::config::ExternalModel {
            label: "Full".into(),
            sub: None,
            model: "kokon-full".into(),
            model_name: "model-Q8_0.gguf".into(),
            sample: serde_json::json!({}),
            gateway: None,
            vlm: Some(crate::config::VlmEndpoint {
                entrypoint: format!("http://127.0.0.1:{pport}/upstream/kokon-pup-qwen"),
                model: "qwen3vl".into(),
                api_key: String::new(),
            }),
            vlm_vision: None,
            prompt_bundle: String::new(),
            ..Default::default()
        });
        let out = e
            .enhance_prompt(
                &id,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-full",
                ResolvedMode::Edit,
                "rendi il gatto nero",
                &["PNG1".to_string()],
                &[],
                None,
                None,
                42,
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(out.as_deref(), Some(PER_PIPELINE));
        // The turn went to the pipeline's own sidecar: the qwen3vl model, the Qwen
        // output budget, the built-in Qwen editing prompt (no BFL bundle), the
        // reference image.
        let raw = pseen.await.unwrap();
        assert!(
            raw.contains("POST /upstream/kokon-pup-qwen/v1/chat/completions"),
            "{raw}"
        );
        let sent: serde_json::Value = raw[raw.find('{').unwrap()..].parse().unwrap();
        assert_eq!(sent["model"], "qwen3vl");
        assert_eq!(
            sent["max_tokens"],
            crate::enhancer::MAX_TOKENS,
            "the Qwen output budget"
        );
        assert_eq!(sent["seed"], 42);
        assert_eq!(sent["messages"][0]["role"], "system");
        assert!(
            sent["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("editing model"),
            "the built-in Qwen system prompt, not a bundle"
        );
        assert_eq!(
            sent["messages"][1]["content"][0]["type"],
            "image_url",
            "the reference goes with the turn"
        );
        // The shared BFL endpoint never saw the turn.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            vseen.try_recv().is_err(),
            "the shared endpoint must not be called when the pipeline has its own"
        );
    }

    // --- The native PE doors (schema 14) ------------------------------------

    // The model's reasoning-block tags, in escape form (the file's convention).
    const TH_OPEN: &str = "\u{003c}think\u{003e}";
    const TH_CLOSE: &str = "\u{003c}/think\u{003e}";

    /// The fine-tune's answer shape: a reasoning block, then the JSON envelope.
    /// The test stand-ins here are not the contract text.
    fn native_body(prompt: &str, wh: Option<&str>, follow: Option<&str>) -> String {
        let mut obj = serde_json::json!({ "rewritten_prompt": prompt });
        match (wh, follow) {
            (Some(w), _) => {
                obj["wh_ratio"] = serde_json::json!(w);
                if let Some(f) = follow {
                    obj["ratio_follow"] = serde_json::json!(f);
                }
            }
            (None, Some(f)) => {
                obj["wh_ratio"] = serde_json::json!("");
                obj["ratio_follow"] = serde_json::json!(f);
            }
            _ => {}
        }
        let content = format!("{TH_OPEN} some reasoning {TH_CLOSE} {obj}");
        serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": content,
                    "reasoning_content": "some reasoning"
                },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 40 }
        })
        .to_string()
    }

    fn write_native_bundle(dir: &std::path::Path, one_shot: bool) {
        let manifest = serde_json::json!({
            "family": "qwen-native",
            "systemPrompts": { "t2i": "t2i/system_prompt.txt", "i2i": "i2i/system_prompt.txt" },
            "sampling": {
                "t2i": { "temperature": 1.0, "topP": 0.95, "topK": 20, "maxTokens": 16256 },
                "i2i": { "temperature": 1.0, "topP": 0.95, "topK": 20, "maxTokens": 24000 }
            },
            "composeOneShot": one_shot
        });
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        std::fs::create_dir_all(dir.join("t2i")).unwrap();
        std::fs::create_dir_all(dir.join("i2i")).unwrap();
        std::fs::write(dir.join("t2i").join("system_prompt.txt"), "FAKE-NATIVE-T2I-SP").unwrap();
        std::fs::write(dir.join("i2i").join("system_prompt.txt"), "FAKE-NATIVE-I2I-SP").unwrap();
        std::fs::write(dir.join("LICENSE"), "(test) license").unwrap();
    }

    fn qwen_native_cfg(
        cfg: AppConfig,
        t2i_ep: &str,
        i2i_ep: Option<&str>,
        bundle: &std::path::Path,
        one_shot: bool,
    ) -> AppConfig {
        let mut cfg = cfg;
        let mut m = crate::config::ExternalModel {
            label: "Qwen".into(),
            sub: None,
            model: "kokon-qwen".into(),
            model_name: "qwen-image.gguf".into(),
            sample: serde_json::json!({}),
            gateway: None,
            vlm: Some(crate::config::VlmEndpoint {
                entrypoint: t2i_ep.into(),
                model: "pup-t2i".into(),
                api_key: String::new(),
            }),
            vlm_vision: None,
            prompt_bundle: bundle.to_str().unwrap().into(),
            ..Default::default()
        };
        if let Some(i) = i2i_ep {
            m.vlm_vision = Some(crate::config::VlmEndpoint {
                entrypoint: i.into(),
                model: "pup-i2i".into(),
                api_key: String::new(),
            });
        }
        let _ = one_shot;
        cfg.models.push(m);
        cfg
    }

    #[tokio::test]
    async fn a_native_pipeline_routes_t2i_and_vision_to_their_doors() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities {
            text_generation: true,
            ..Default::default()
        };
        let bdir = tempfile::tempdir().unwrap();
        write_native_bundle(bdir.path(), false);
        let (tport, tseen) = crate::vlm::mock_chat(
            200,
            &native_body("a decoded red mug prompt", Some("3:2"), None),
        )
        .await;
        let (iport, iseen) = crate::vlm::mock_chat(
            200,
            &native_body("a decoded cat edit prompt", None, Some("image1")),
        )
        .await;
        let cfg = qwen_native_cfg(
            vlm_cfg(AppConfig::default(), "http://127.0.0.1:1/upstream/never"),
            &format!("http://127.0.0.1:{tport}/upstream/kokon-pup-qwen-image-2.1-t2i"),
            Some(&format!("http://127.0.0.1:{iport}/upstream/kokon-pup-qwen-image-2.1-i2i")),
            bdir.path(),
            false,
        );

        // Generation goes to the plain (text-only) door and decodes its envelope.
        let id1 = e
            .submit(
                GenerationRequest {
                    prompt: "a red mug".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        let out1 = e
            .enhance_prompt(
                &id1,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-qwen",
                ResolvedMode::Generate,
                "a red mug",
                &[],
                &[],
                None,
                None,
                11,
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(out1.as_deref(), Some("a decoded red mug prompt"));
        let v1 = e.job(&id1).unwrap();
        assert_eq!(v1.suggested_ratio.as_deref(), Some("3:2"), "wh_ratio recorded, not enforced");
        let raw1 = tseen.await.unwrap();
        assert!(raw1.contains("POST /upstream/kokon-pup-qwen-image-2.1-t2i/v1/chat/completions"));
        assert!(!raw1.contains("image_url"), "the t2i door gets no image part");
        let sent1: serde_json::Value = raw1[raw1.find('{').unwrap()..].parse().unwrap();
        assert_eq!(sent1["model"], "pup-t2i");
        assert_eq!(sent1["messages"][0]["content"], "FAKE-NATIVE-T2I-SP");
        assert_eq!(sent1["max_tokens"], 16256, "the manifest's t2i output budget");
        assert_eq!(sent1["temperature"], 1.0, "the fine-tune's own sampling");
        assert_eq!(sent1["seed"], 11);

        // An image-grounded mode goes to the vision door instead.
        let id2 = e
            .submit(
                GenerationRequest {
                    prompt: "add a hat".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        let out2 = e
            .enhance_prompt(
                &id2,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-qwen",
                ResolvedMode::Edit,
                "add a hat",
                &["PNG1".to_string()],
                &[],
                None,
                None,
                22,
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(out2.as_deref(), Some("a decoded cat edit prompt"));
        let v2 = e.job(&id2).unwrap();
        assert_eq!(
            v2.suggested_ratio.as_deref(),
            Some("follows image1"),
            "ratio_follow recorded as the suggestion"
        );
        let raw2 = iseen.await.unwrap();
        assert!(raw2.contains("POST /upstream/kokon-pup-qwen-image-2.1-i2i/v1/chat/completions"));
        let sent2: serde_json::Value = raw2[raw2.find('{').unwrap()..].parse().unwrap();
        assert_eq!(sent2["model"], "pup-i2i");
        assert_eq!(sent2["messages"][0]["content"], "FAKE-NATIVE-I2I-SP");
        assert_eq!(sent2["max_tokens"], 24000, "the manifest's i2i output budget");
        assert_eq!(sent2["messages"][1]["content"][0]["type"], "image_url");
        // The plain door never saw the image-grounded job.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }

    #[tokio::test]
    async fn a_native_pipeline_with_one_door_serves_both_modes_on_it() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities {
            text_generation: true,
            ..Default::default()
        };
        let bdir = tempfile::tempdir().unwrap();
        write_native_bundle(bdir.path(), false);
        let body_a = native_body("t2i answer", Some("1:1"), None);
        let body_b = native_body("i2i answer", None, Some("image1"));
        let (port, mut seen) = crate::vlm::mock_chat_several(200, &[&body_a, &body_b]).await;
        let cfg = qwen_native_cfg(
            vlm_cfg(AppConfig::default(), "http://127.0.0.1:1/upstream/never"),
            &format!("http://127.0.0.1:{port}/upstream/kokon-pup"),
            None,
            bdir.path(),
            false,
        );
        let id1 = e
            .submit(
                GenerationRequest {
                    prompt: "a red mug".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        let out1 = e
            .enhance_prompt(
                &id1,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-qwen",
                ResolvedMode::Generate,
                "a red mug",
                &[],
                &[],
                None,
                None,
                1,
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(out1.as_deref(), Some("t2i answer"));
        let id2 = e
            .submit(
                GenerationRequest {
                    prompt: "add a hat".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        let out2 = e
            .enhance_prompt(
                &id2,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-qwen",
                ResolvedMode::Edit,
                "add a hat",
                &["PNG1".to_string()],
                &[],
                None,
                None,
                2,
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(out2.as_deref(), Some("i2i answer"));
        let mut n = 0;
        while seen.try_recv().is_ok() {
            n += 1;
        }
        assert_eq!(n, 2, "both modes landed on the one door");
    }

    #[tokio::test]
    async fn an_out_of_contract_native_answer_is_retried_once_then_kept_raw_with_a_note() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities {
            text_generation: true,
            ..Default::default()
        };
        let bdir = tempfile::tempdir().unwrap();
        write_native_bundle(bdir.path(), false);
        // The no-system-prompt shape: a rich plain answer in the content field, twice.
        let prose_a = serde_json::json!({"choices":[{"message":{"content":"A vivid red mug, well lit, on a wooden table","reasoning_content":"thinking"}}],"usage":{"prompt_tokens":10,"completion_tokens":20}}).to_string();
        let prose_b = serde_json::json!({"choices":[{"message":{"content":"An even more vivid red mug, better lit","reasoning_content":"thinking"}}],"usage":{"prompt_tokens":10,"completion_tokens":20}}).to_string();
        let (port, mut seen) = crate::vlm::mock_chat_several(200, &[&prose_a, &prose_b]).await;
        let cfg = qwen_native_cfg(
            vlm_cfg(AppConfig::default(), "http://127.0.0.1:1/upstream/never"),
            &format!("http://127.0.0.1:{port}/upstream/kokon-pup"),
            None,
            bdir.path(),
            false,
        );
        let id = e
            .submit(
                GenerationRequest {
                    prompt: "add a hat".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        let out = e
            .enhance_prompt(
                &id,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-qwen",
                ResolvedMode::Edit,
                "add a hat",
                &["PNG1".to_string()],
                &[],
                None,
                None,
                3,
                None,
                false,
            )
            .await
            .unwrap();
        // D-PE9: the door ran and answered, just out of contract twice - the
        // (second) raw answer is kept, with a note; the job does not fail.
        assert_eq!(out.as_deref(), Some("An even more vivid red mug, better lit"));
        let v = e.job(&id).unwrap();
        assert_eq!(v.enhanced_prompt.as_deref(), Some("An even more vivid red mug, better lit"));
        assert!(
            v.notes.iter().any(|n| n.contains("expected JSON form")),
            "the out-of-contract answer is noted: {:?}",
            v.notes
        );
        let mut n = 0;
        while seen.try_recv().is_ok() {
            n += 1;
        }
        assert_eq!(n, 2, "one answer plus one warm retry, no more");
    }

    #[tokio::test]
    async fn a_native_one_shot_compose_calls_the_i2i_door_once_with_the_references() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities {
            text_generation: true,
            ..Default::default()
        };
        let bdir = tempfile::tempdir().unwrap();
        write_native_bundle(bdir.path(), true);
        let (iport, iseen) = crate::vlm::mock_chat(
            200,
            &native_body("a decoded scene from the two references", None, Some("image1")),
        )
        .await;
        let cfg = qwen_native_cfg(
            vlm_cfg(AppConfig::default(), "http://127.0.0.1:1/upstream/never"),
            "http://127.0.0.1:1/upstream/never-t2i",
            Some(&format!("http://127.0.0.1:{iport}/upstream/kokon-pup-qwen-image-2.1-i2i")),
            bdir.path(),
            true,
        );
        let id = e
            .submit(
                GenerationRequest {
                    prompt: "put them together in a studio".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        let out = e
            .enhance_prompt(
                &id,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-qwen",
                ResolvedMode::Compose,
                "put them together in a studio",
                &["PNGA".to_string(), "PNGB".to_string()],
                &[],
                None,
                None,
                4,
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(out.as_deref(), Some("a decoded scene from the two references"));
        let raw = iseen.await.unwrap();
        let sent: serde_json::Value = raw[raw.find('{').unwrap()..].parse().unwrap();
        // One call (no per-reference label dance), with both references in it.
        let parts = sent["messages"][1]["content"].as_array().unwrap();
        let n_images = parts.iter().filter(|p| p["type"] == "image_url").count();
        assert_eq!(n_images, 2, "the references ride with the one-shot call");
        assert_eq!(sent["messages"][0]["content"], "FAKE-NATIVE-I2I-SP");
    }

    #[tokio::test]
    async fn a_native_two_step_compose_keeps_the_label_dance_when_one_shot_is_off() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities {
            text_generation: true,
            ..Default::default()
        };
        let bdir = tempfile::tempdir().unwrap();
        write_native_bundle(bdir.path(), false);
        let label_a = serde_json::json!({"choices":[{"message":{"content":"a ceramic mug with a handle"}}],"usage":{"prompt_tokens":10,"completion_tokens":5}}).to_string();
        let label_b = serde_json::json!({"choices":[{"message":{"content":"a folded paper cup"}}],"usage":{"prompt_tokens":10,"completion_tokens":5}}).to_string();
        let scene = native_body("a studio scene with both objects", Some("1:1"), None);
        let (port, mut seen) =
            crate::vlm::mock_chat_several(200, &[&label_a, &label_b, &scene]).await;
        let cfg = qwen_native_cfg(
            vlm_cfg(AppConfig::default(), "http://127.0.0.1:1/upstream/never"),
            "http://127.0.0.1:1/upstream/never-t2i",
            Some(&format!("http://127.0.0.1:{port}/upstream/kokon-pup-qwen-image-2.1-i2i")),
            bdir.path(),
            false,
        );
        let id = e
            .submit(
                GenerationRequest {
                    prompt: "put them together in a studio".into(),
                    enhance: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap()
            .id;
        let out = e
            .enhance_prompt(
                &id,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-qwen",
                ResolvedMode::Compose,
                "put them together in a studio",
                &["PNGA".to_string(), "PNGB".to_string()],
                &[],
                None,
                None,
                5,
                None,
                false,
            )
            .await
            .unwrap();
        // The scene step's in-contract answer is decoded like any other.
        assert_eq!(out.as_deref(), Some("a studio scene with both objects"));
        // Two label calls (each one reference) plus the scene call: three.
        let mut n = 0;
        while seen.try_recv().is_ok() {
            n += 1;
        }
        assert_eq!(n, 3, "the label dance ran: two labels, one scene");
    }

    // --- the H3 makers'-PE path (task-041) -----------------------------------------

    /// The makers' bundle, test stand-ins for the contract files (the real text
    /// lives in the deployment's bundle, never here): one `{}` in the t2i task
    /// template, the card's sampling rows, a licence.
    fn write_h3_bundle(dir: &std::path::Path) {
        let manifest = serde_json::json!({
            "family": "minimax-h3",
            "prompts": {
                "t2iSystem": "t2i/system_prompt.txt",
                "t2iTask": "t2i/task_prompt.txt",
                "editTask": "edit/task_prompt.txt"
            },
            "sha256": {},
            "sampling": {
                "t2i": { "temperature": 1.0, "topP": 0.95, "topK": 20, "maxTokens": 4096 },
                "edit": { "temperature": 1.0, "topP": 0.95, "topK": 20, "maxTokens": 16384 }
            }
        });
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        std::fs::create_dir_all(dir.join("t2i")).unwrap();
        std::fs::create_dir_all(dir.join("edit")).unwrap();
        std::fs::write(dir.join("t2i").join("system_prompt.txt"), "FAKE-H3-T2I-SYS").unwrap();
        std::fs::write(dir.join("t2i").join("task_prompt.txt"), "TASK START input_text: {} output_text: TASK END").unwrap();
        std::fs::write(dir.join("edit").join("task_prompt.txt"), "FAKE-H3-EDIT-TASK").unwrap();
        std::fs::write(dir.join("LICENSE"), "(test) licence").unwrap();
    }

    fn h3_cfg(cfg: AppConfig, ep: &str, bundle: &std::path::Path) -> AppConfig {
        let mut cfg = cfg;
        cfg.models.push(crate::config::ExternalModel {
            label: "MiniMax H3".into(),
            sub: None,
            model: "kokon-h3-image".into(),
            model_name: "MiniMax-H3-Image".into(),
            sample: serde_json::json!({}),
            gateway: None,
            // One door serves both modes (the makers' PE is a native VLM): the
            // plain door is the vision door's fallback, so image parts land here.
            vlm: Some(crate::config::VlmEndpoint {
                entrypoint: ep.into(),
                model: "kokon-pup-h3-image".into(),
                api_key: String::new(),
            }),
            vlm_vision: None,
            prompt_bundle: bundle.to_str().unwrap().into(),
            ..Default::default()
        });
        cfg
    }

    /// The makers' answer shape for the tests (stand-in text, not the contract):
    /// a reasoning block, then exactly one JSON object.
    fn h3_body(caption: &str, key: &str, ratio: &str) -> String {
        let obj = serde_json::json!({ "expanded_caption": caption, key: ratio });
        let content = format!("{TH_OPEN} pondering the scene {TH_CLOSE} {obj}");
        serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": content,
                    "reasoning_content": "pondering the scene"
                },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 12, "completion_tokens": 300 }
        })
        .to_string()
    }

    #[tokio::test]
    async fn h3_t2i_assembles_the_makers_turn_and_decodes_the_envelope() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities { text_generation: true, ..Default::default() };
        let bdir = tempfile::tempdir().unwrap();
        write_h3_bundle(bdir.path());
        let (port, seen) = crate::vlm::mock_chat(200, &h3_body("a decoded tower caption", "aspect_ratio", "9:16")).await;
        let cfg = h3_cfg(
            vlm_cfg(AppConfig::default(), "http://127.0.0.1:1/upstream/never"),
            &format!("http://127.0.0.1:{port}/upstream/kokon-pup-h3-image"),
            bdir.path(),
        );
        let id = e
            .submit(GenerationRequest { prompt: "a tall tower".into(), enhance: true, ..Default::default() }, None)
            .unwrap()
            .id;
        let out = e
            .enhance_prompt(
                &id,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-h3-image",
                ResolvedMode::Generate,
                "a tall tower",
                &[],
                &[],
                None,
                None,
                11,
                None,
                false,
            )
            .await
            .unwrap();
        // The DiT gets the expanded caption whole.
        assert_eq!(out.as_deref(), Some("a decoded tower caption"));
        // The t2i ratio lands on the view's suggestion (the size re-resolution reads it).
        let v = e.job(&id).unwrap();
        assert_eq!(v.suggested_ratio.as_deref(), Some("9:16"));
        // The turn went to the pipeline's own PE door, with the makers' shape.
        let raw = seen.await.unwrap();
        assert!(raw.contains("POST /upstream/kokon-pup-h3-image/v1/chat/completions"));
        let sent: serde_json::Value = raw[raw.find('{').unwrap()..].parse().unwrap();
        assert_eq!(sent["model"], "kokon-pup-h3-image");
        assert_eq!(sent["max_tokens"], crate::pup::H3_MAX_TOKENS_T2I);
        assert_eq!(sent["messages"][0]["role"], "system");
        assert_eq!(sent["messages"][0]["content"], "FAKE-H3-T2I-SYS");
        let parts = sent["messages"][1]["content"].as_array().expect("a multipart t2i turn");
        assert_eq!(parts.len(), 1, "the t2i turn carries no image parts");
        assert_eq!(parts[0]["type"], "text");
        assert!(parts[0]["text"].as_str().unwrap().contains("input_text: a tall tower"), "the instruction is spliced into the makers' template");
    }

    #[tokio::test]
    async fn h3_edit_sends_the_reference_parts_and_the_adaptive_selection() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities { text_generation: true, ..Default::default() };
        let bdir = tempfile::tempdir().unwrap();
        write_h3_bundle(bdir.path());
        let (port, seen) = crate::vlm::mock_chat(200, &h3_body("an edited cat caption", "target_aspect_ratio", "4:3")).await;
        let cfg = h3_cfg(
            vlm_cfg(AppConfig::default(), "http://127.0.0.1:1/upstream/never"),
            &format!("http://127.0.0.1:{port}/upstream/kokon-pup-h3-image"),
            bdir.path(),
        );
        let id = e
            .submit(GenerationRequest { prompt: "a hat".into(), enhance: true, ..Default::default() }, None)
            .unwrap()
            .id;
        let out = e
            .enhance_prompt(
                &id,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-h3-image",
                ResolvedMode::Edit,
                "a hat",
                &["PNG1".to_string()],
                &[crate::geometry::Size { width: 800, height: 600 }],
                None,
                // The user left the aspect automatic: the selection is "adaptive".
                None,
                22,
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(out.as_deref(), Some("an edited cat caption"));
        let v = e.job(&id).unwrap();
        assert_eq!(v.suggested_ratio.as_deref(), Some("4:3"), "the edit ratio is recorded, never enforced");
        let raw = seen.await.unwrap();
        let sent: serde_json::Value = raw[raw.find('{').unwrap()..].parse().unwrap();
        assert_eq!(sent["max_tokens"], crate::pup::H3_MAX_TOKENS_EDIT);
        let parts = sent["messages"][0]["content"].as_array().expect("a multipart edit turn");
        // The parts are: the edit task, the count line, the reference label,
        // the image, the final instruction part.
        let texts: Vec<&str> = parts
            .iter()
            .filter(|p| p["type"] == "text")
            .map(|p| p["text"].as_str().unwrap())
            .collect();
        assert_eq!(parts.len(), 5, "task, count, label, image, instruction");
        assert_eq!(texts[0], "FAKE-H3-EDIT-TASK");
        assert!(texts[1].contains("Reference Image Count:"));
        assert!(texts[1].contains("1"));
        assert!(texts[2].contains("Reference Media:"));
        assert!(texts[2].contains("4:3"), "the reference row carries its reduced source ratio");
        assert_eq!(parts[3]["type"], "image_url", "the image part follows its label");
        assert!(texts[3].contains("User Editing Instruction"));
        assert!(texts[3].contains("\"a hat\""), "the instruction travels as a JSON string");
        assert!(texts[3].contains("adaptive"), "no user aspect: the makers' adaptive keyword");
    }

    #[tokio::test]
    async fn h3_without_its_pe_door_fails_the_job_instead_of_running_raw() {
        let (e, _dir) = vlm_test_engine().await;
        let caps = Capabilities { text_generation: true, ..Default::default() };
        let bdir = tempfile::tempdir().unwrap();
        write_h3_bundle(bdir.path());
        let mut cfg = h3_cfg(
            vlm_cfg(AppConfig::default(), "http://127.0.0.1:1/upstream/never"),
            "http://127.0.0.1:1/upstream/never",
            bdir.path(),
        );
        cfg.models.iter_mut().for_each(|m| m.vlm = None);
        let id = e
            .submit(GenerationRequest { prompt: "a tall tower".into(), enhance: true, ..Default::default() }, None)
            .unwrap()
            .id;
        let err = e
            .enhance_prompt(
                &id,
                &SdcppClient::new(9),
                &caps,
                &cfg,
                "kokon-h3-image",
                ResolvedMode::Generate,
                "a tall tower",
                &[],
                &[],
                None,
                None,
                11,
                None,
                false,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::InvalidConfig);
        assert!(err.message.contains("prompt-upsampler door"), "the failure names what to set: {err}");
    }
}
